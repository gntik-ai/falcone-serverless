// Package metrics exports bounded controller observations. Configuration is trusted;
// status records and their diagnostic fields never supply label identities.
package metrics

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"regexp"
	"slices"
	"sync"
	"time"

	"github.com/gntik-ai/falcone-serverless/controller/internal/status/poolstatus"
)

type Descriptor struct {
	Name, Type string
	Labels     []string
}

var catalogue = []Descriptor{
	{"pool_capacity", "gauge", []string{"runtime_mode", "profile", "pool"}},
	{"pool_replicas", "gauge", []string{"runtime_mode", "profile", "pool"}},
	{"activation_seconds", "histogram", []string{"runtime_mode", "profile", "pool"}},
	{"last_reconcile_timestamp_seconds", "gauge", []string{"runtime_mode"}},
	{"oci_cold_start_phase_seconds", "histogram", []string{"runtime_mode", "phase"}},
	{"pool_runtime_unavailable", "gauge", []string{"runtime_mode", "profile", "pool"}},
	{"pool_cleanup_failures_total", "counter", []string{"runtime_mode", "profile", "pool"}},
	{"pool_observation_failures_total", "counter", []string{"runtime_mode", "profile", "pool"}},
	{"pool_last_successful_observation_timestamp_seconds", "gauge", []string{"runtime_mode", "profile", "pool"}},
	{"controller_refused_records_total", "counter", []string{"runtime_mode", "reason"}},
}

// Registered returns defensive copies of the permitted catalogue entries. Families
// outside this task (histograms and reconcile time) remain unpopulated.
func Registered() []Descriptor {
	out := slices.Clone(catalogue)
	for i := range out {
		out[i].Labels = slices.Clone(out[i].Labels)
	}
	return out
}
func Register(d Descriptor) error {
	for _, allowed := range catalogue {
		if d.Name == allowed.Name && d.Type == allowed.Type && slices.Equal(d.Labels, allowed.Labels) {
			return nil
		}
	}
	return errors.New("unregistered metric or label keys")
}

type PoolConfig struct {
	ID, RuntimeMode, Profile string
	Ref                      poolstatus.PoolRef
}
type poolKey struct{ id, mode, profile string }
type state struct {
	key                                  poolKey
	capacity, replicas                   int64
	unavailable, cleanup, failures, last float64
}

// Source is configured for one validated runtime mode by Observe's caller.
// A failed attempt must retain its authoritative pool reference in the report.
type Source interface {
	Observe(context.Context) (poolstatus.Report, error)
}
type Exporter struct {
	mu      sync.Mutex
	pools   map[poolstatus.PoolRef]*state
	order   []poolstatus.PoolRef
	refused map[string]map[string]uint64
	now     func() time.Time
}

var idPattern = regexp.MustCompile(`^[a-z0-9-]{1,63}$`)
var reasons = []string{"unknown_metric", "unknown_key", "unknown_value", "function_supplied"}

func New(config []PoolConfig, maximum int, now func() time.Time) (*Exporter, error) {
	if maximum < 1 || maximum > 200 || len(config) > maximum {
		return nil, errors.New("pool bound exceeded")
	}
	if now == nil {
		now = time.Now
	}
	e := &Exporter{pools: make(map[poolstatus.PoolRef]*state), refused: make(map[string]map[string]uint64), now: now}
	ids := map[string]bool{}
	for _, mode := range []string{"wasm", "oci"} {
		e.refused[mode] = map[string]uint64{}
	}
	for _, p := range config {
		if !idPattern.MatchString(p.ID) || ids[p.ID] || e.pools[p.Ref] != nil || p.Ref.Namespace == "" || p.Ref.Name == "" || (p.RuntimeMode != "wasm" && p.RuntimeMode != "oci") || (p.Profile != "interactive" && p.Profile != "analysis") {
			return nil, errors.New("invalid or duplicate pool binding")
		}
		ids[p.ID] = true
		e.order = append(e.order, p.Ref)
		e.pools[p.Ref] = &state{key: poolKey{p.ID, p.RuntimeMode, p.Profile}, unavailable: 1}
	}
	return e, nil
}

// Observe counts one observation attempt. Cleanup failures are separate operation
// events, so repeated observations cannot count the same cleanup again.
func (e *Exporter) Observe(ctx context.Context, mode string, source Source) error {
	if mode != "wasm" && mode != "oci" {
		return errors.New("invalid source mode")
	}
	r, err := source.Observe(ctx)
	return e.Record(mode, r, err)
}
func (e *Exporter) Record(mode string, r poolstatus.Report, observationError error) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.refused[mode] == nil {
		return errors.New("invalid source mode")
	}
	s := e.pools[r.PoolRef]
	if s == nil || s.key.mode != mode || (observationError == nil && r.RuntimeMode != mode) {
		e.refused[mode]["unknown_value"]++
		return errors.New("unconfigured pool binding")
	}
	if observationError != nil {
		s.failures++
		s.unavailable = 1
		return observationError
	}
	if r.ReadyCapacity < 0 || r.ReadyReplicas < 0 {
		e.refused[mode]["unknown_value"]++
		return errors.New("negative pool observation")
	}
	s.capacity = r.ReadyCapacity
	s.replicas = r.ReadyReplicas
	s.unavailable = 1
	if r.ReadyReplicas > 0 && len(r.Conditions) == 0 {
		s.unavailable = 0
	}
	s.last = float64(e.now().UnixNano()) / 1e9
	return nil
}
func (e *Exporter) CleanupFailed(mode string, ref poolstatus.PoolRef) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.refused[mode] == nil {
		return errors.New("invalid source mode")
	}
	s := e.pools[ref]
	if s == nil || s.key.mode != mode {
		e.refused[mode]["unknown_value"]++
		return errors.New("unconfigured pool binding")
	}
	s.cleanup++
	return nil
}
func (e *Exporter) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.URL.Path != "/metrics" {
		http.NotFound(w, r)
		return
	}
	if r.Method != http.MethodGet {
		w.WriteHeader(http.StatusMethodNotAllowed)
		return
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	w.Header().Set("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
	for _, d := range catalogue {
		if d.Name == "controller_refused_records_total" {
			fmt.Fprintf(w, "# TYPE %s %s\n", d.Name, d.Type)
			for _, mode := range []string{"wasm", "oci"} {
				for _, reason := range reasons {
					fmt.Fprintf(w, "%s{runtime_mode=%q,reason=%q} %d\n", d.Name, mode, reason, e.refused[mode][reason])
				}
			}
			continue
		}
		if d.Type == "histogram" || len(d.Labels) != 3 {
			continue
		}
		fmt.Fprintf(w, "# TYPE %s %s\n", d.Name, d.Type)
		for _, ref := range e.order {
			s := e.pools[ref]
			var v float64
			switch d.Name {
			case "pool_capacity":
				v = float64(s.capacity)
			case "pool_replicas":
				v = float64(s.replicas)
			case "pool_runtime_unavailable":
				v = s.unavailable
			case "pool_cleanup_failures_total":
				v = s.cleanup
			case "pool_observation_failures_total":
				v = s.failures
			case "pool_last_successful_observation_timestamp_seconds":
				v = s.last
			}
			fmt.Fprintf(w, "%s{runtime_mode=%q,profile=%q,pool=%q} %g\n", d.Name, s.key.mode, s.key.profile, s.key.id, v)
		}
	}
}

// Listen opens nothing for the default empty address. The caller owns shutdown.
func Listen(address string, handler http.Handler) (*http.Server, net.Listener, error) {
	if address == "" {
		return nil, nil, nil
	}
	l, err := net.Listen("tcp", address)
	if err != nil {
		return nil, nil, err
	}
	s := &http.Server{Handler: handler, ReadHeaderTimeout: 5 * time.Second}
	go func() { _ = s.Serve(l) }()
	return s, l, nil
}
