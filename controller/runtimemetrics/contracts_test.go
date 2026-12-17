// Package runtimemetrics qualifies backend-neutral observability contracts.
// No controller execution path loads these artifacts.
package runtimemetrics

import (
	"encoding/json"
	"fmt"
	"os"
	"reflect"
	"slices"
	"testing"
)

type metric struct {
	Name, Type, Component string
	Labels                []string
}
type catalogue struct {
	Version         int
	MaxPools        int                 `json:"max_pools"`
	Buckets         []float64           `json:"histogram_buckets"`
	Budgets         map[string]int      `json:"series_budgets"`
	Domains         map[string][]string `json:"label_domains"`
	OperatorDomains []string            `json:"operator_domains"`
	Metrics         []metric
}
type rule struct {
	LabelProvenance             string `json:"label_provenance"`
	Condition, Metric, Operator string
	OtherMetric                 string `json:"other_metric"`
	Labels                      []string
	Threshold                   float64
	ForSeconds                  int `json:"for_seconds"`
	Provisional                 bool
}
type panel struct {
	LabelProvenance                 string `json:"label_provenance"`
	Condition, Metric, Group, Phase string
	Labels                          []string
	SplitBy                         []string `json:"split_by"`
	RuntimeModes                    []string `json:"runtime_modes"`
	Filters                         map[string]string
}
type alerts struct {
	Version int
	Rules   []rule
}
type dashboard struct {
	Version int
	Panels  []panel
}

var conditions = []string{"unavailable_runtime", "saturation", "scaling_failure", "stale_queue", "security_denials", "failed_cleanup", "broker_lag", "stale_metrics"}

func readJSON(t *testing.T, name string, into any) {
	t.Helper()
	b, err := os.ReadFile("../../docs/contracts/runtime-metrics/v1/" + name)
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(b, into); err != nil {
		t.Fatal(err)
	}
}
func load(t *testing.T) (catalogue, alerts, dashboard) {
	t.Helper()
	var c catalogue
	var a alerts
	var d dashboard
	readJSON(t, "catalogue.json", &c)
	readJSON(t, "alerts.json", &a)
	readJSON(t, "dashboards.json", &d)
	return c, a, d
}

// v1 README declares all allowed label sources trusted, and forbids every
// function-supplied label. A label outside the closed/operator domains is denied.
func reference(c catalogue, name string, labels []string, provenance string) error {
	if provenance != "trusted" {
		return fmt.Errorf("function-supplied labels forbidden")
	}
	for _, m := range c.Metrics {
		if m.Name != name {
			continue
		}
		for _, label := range labels {
			if !slices.Contains(m.Labels, label) {
				return fmt.Errorf("unknown label %s on %s", label, name)
			}
			if len(c.Domains[label]) == 0 && !slices.Contains(c.OperatorDomains, label) {
				return fmt.Errorf("untrusted label %s", label)
			}
		}
		return nil
	}
	return fmt.Errorf("unknown metric %s", name)
}
func budget(c catalogue) error {
	totals := map[string]int{}
	for _, m := range c.Metrics {
		n := 1
		if slices.Contains(m.Labels, "pool") {
			if c.MaxPools <= 0 {
				return fmt.Errorf("invalid pool bound")
			}
			n = c.MaxPools
		}
		for _, l := range m.Labels {
			if slices.Contains(m.Labels, "pool") && slices.Contains([]string{"pool", "runtime_mode", "profile"}, l) {
				continue
			}
			if len(c.Domains[l]) == 0 {
				return fmt.Errorf("unbounded label %s", l)
			}
			n *= len(c.Domains[l])
		}
		if m.Type == "histogram" {
			n *= len(c.Buckets) + 3
		}
		totals[m.Component] += n
	}
	for component, n := range totals {
		if n > c.Budgets[component] {
			return fmt.Errorf("%s: %d exceeds %d", component, n, c.Budgets[component])
		}
	}
	return nil
}
func validate(c catalogue, a alerts, d dashboard) error {
	if c.Version != 1 || a.Version != 1 || d.Version != 1 {
		return fmt.Errorf("unsupported version")
	}
	if err := budget(c); err != nil {
		return err
	}
	seen := map[string]bool{}
	for _, r := range a.Rules {
		if seen[r.Condition] || !slices.Contains(conditions, r.Condition) {
			return fmt.Errorf("invalid/duplicate condition")
		}
		seen[r.Condition] = true
		if r.ForSeconds <= 0 || !r.Provisional {
			return fmt.Errorf("duration/provisional required")
		}
		if !slices.Contains([]string{"above", "below", "ratio", "age", "age_or_absent", "increase"}, r.Operator) {
			return fmt.Errorf("unknown operator")
		}
		if !slices.Contains(r.Labels, "runtime_mode") {
			return fmt.Errorf("runtime mode required")
		}
		if err := reference(c, r.Metric, r.Labels, r.LabelProvenance); err != nil {
			return err
		}
		if r.Operator == "ratio" || r.OtherMetric != "" {
			if err := reference(c, r.OtherMetric, r.Labels, r.LabelProvenance); err != nil {
				return err
			}
		}
	}
	for _, condition := range conditions {
		if !seen[condition] {
			return fmt.Errorf("missing alert %s", condition)
		}
	}
	seen = map[string]bool{}
	phases := map[string]bool{}
	for _, p := range d.Panels {
		if err := reference(c, p.Metric, append(append([]string{}, p.Labels...), p.SplitBy...), p.LabelProvenance); err != nil {
			return err
		}
		if !slices.Contains(p.SplitBy, "runtime_mode") || !reflect.DeepEqual(p.RuntimeModes, c.Domains["runtime_mode"]) {
			return fmt.Errorf("runtime mode split required")
		}
		for label, value := range p.Filters {
			if err := reference(c, p.Metric, []string{label}, p.LabelProvenance); err != nil {
				return err
			}
			if !slices.Contains(c.Domains[label], value) {
				return fmt.Errorf("unknown filter value")
			}
		}
		seen[p.Condition] = true
		if p.Group == "oci_cold_start" {
			if p.Metric != "oci_cold_start_phase_seconds" || p.Filters["runtime_mode"] != "oci" || p.Filters["phase"] != p.Phase || !slices.Contains(c.Domains["phase"], p.Phase) {
				return fmt.Errorf("invalid OCI phase")
			}
			phases[p.Phase] = true
		}
	}
	for _, condition := range conditions {
		if !seen[condition] {
			return fmt.Errorf("missing panel %s", condition)
		}
	}
	for _, phase := range c.Domains["phase"] {
		if !phases[phase] {
			return fmt.Errorf("missing phase %s", phase)
		}
	}
	return nil
}

// Each key identifies one exact label tuple. Ratio operands must use the same
// tuple. Absence is evaluated for the externally expected runtime_mode domain,
// never inferred from the series that happen to remain present.
type seriesKey struct{ Metric, Mode, Profile, Pool, DenialKind string }
type snapshot map[seriesKey]float64

func active(r rule, now float64, mode string, current, previous snapshot) bool {
	found := false
	for k, v := range current {
		if k.Metric != r.Metric || k.Mode != mode {
			continue
		}
		found = true
		switch r.Operator {
		case "above":
			if v > r.Threshold {
				return true
			}
		case "below":
			if v < r.Threshold {
				return true
			}
		case "age", "age_or_absent":
			if now-v > r.Threshold {
				return true
			}
		case "increase":
			if old, ok := previous[k]; ok {
				delta := v - old
				if delta < 0 {
					delta = v
				}
				if delta > r.Threshold {
					return true
				}
			}
		case "ratio":
			other := k
			other.Metric = r.OtherMetric
			if capacity, ok := current[other]; ok && capacity > 0 && v/capacity > r.Threshold {
				return true
			}
		}
	}
	return r.Operator == "age_or_absent" && !found
}
func baseline(now float64) snapshot {
	s := snapshot{}
	for _, mode := range []string{"wasm", "oci"} {
		for name, value := range map[string]float64{"pool_replicas": 2, "pool_capacity": 10, "oldest_queued_age_seconds": 0, "broker_lag_messages": 0, "security_denials_total": 5, "cleanup_failures_total": 5, "last_update_timestamp_seconds": now, "last_reconcile_timestamp_seconds": now} {
			k := seriesKey{Metric: name, Mode: mode}
			if name == "pool_replicas" || name == "pool_capacity" {
				k.Pool = "pool-1"
			}
			if slices.Contains([]string{"pool_replicas", "pool_capacity", "oldest_queued_age_seconds", "security_denials_total", "cleanup_failures_total"}, name) {
				k.Profile = "interactive"
			}
			if name == "security_denials_total" {
				k.DenialKind = "capability"
			}
			s[k] = value
		}
	}
	return s
}
func TestContracts(t *testing.T) {
	c, a, d := load(t)
	if err := validate(c, a, d); err != nil {
		t.Fatal(err)
	}
}
func TestEvaluation(t *testing.T) {
	_, a, _ := load(t)
	for _, mode := range []string{"wasm", "oci"} {
		for _, fixture := range append([]string{"healthy", "disappeared_expected_series", "frozen_freshness"}, conditions...) {
			t.Run(mode+"/"+fixture, func(t *testing.T) {
				since := map[string]float64{}
				fired := map[string]bool{}
				var previous snapshot
				for step := 0; step <= 40; step++ {
					now := float64(10000 + step*30)
					current := baseline(now)
					for k := range current {
						if k.Mode != mode {
							continue
						}
						switch fixture {
						case "broker_lag":
							if k.Metric == "broker_lag_messages" {
								current[k] = 2000
							}
						case "frozen_freshness", "stale_metrics":
							if k.Metric == "last_update_timestamp_seconds" {
								current[k] = 9000
							}
						case "disappeared_expected_series":
							if k.Metric == "last_update_timestamp_seconds" {
								delete(current, k)
							}
						case "unavailable_runtime":
							if k.Metric == "pool_replicas" {
								current[k] = 0
							}
						case "failed_cleanup":
							if k.Metric == "cleanup_failures_total" {
								current[k] = float64(5 + step)
							}
						case "security_denials":
							if k.Metric == "security_denials_total" {
								current[k] = float64(5 + step)
							}
						case "saturation":
							if k.Metric == "pool_replicas" {
								current[k] = 10
							}
						case "scaling_failure":
							if k.Metric == "last_reconcile_timestamp_seconds" {
								current[k] = 9000
							}
						case "stale_queue":
							if k.Metric == "oldest_queued_age_seconds" {
								current[k] = 120
							}
						}
					}
					for _, r := range a.Rules {
						for _, evaluatedMode := range []string{"wasm", "oci"} {
							key := r.Condition + "/" + evaluatedMode
							if held(since, key, now, r.ForSeconds, active(r, now, evaluatedMode, current, previous)) {
								fired[key] = true
							}
						}
					}
					previous = current
				}
				want := map[string]bool{}
				expected := fixture
				if fixture == "frozen_freshness" || fixture == "disappeared_expected_series" {
					expected = "stale_metrics"
				}
				if fixture != "healthy" {
					want[expected+"/"+mode] = true
				}
				if !reflect.DeepEqual(fired, want) {
					t.Fatalf("fired %v, want %v", fired, want)
				}
			})
		}
	}
}

func TestNegativeContracts(t *testing.T) {
	mutations := map[string]func(*catalogue, *alerts, *dashboard){
		"unknown rule metric":  func(c *catalogue, a *alerts, d *dashboard) { a.Rules[0].Metric = "invented" },
		"unknown panel metric": func(c *catalogue, a *alerts, d *dashboard) { d.Panels[0].Metric = "invented" },
		"unknown rule label":   func(c *catalogue, a *alerts, d *dashboard) { a.Rules[0].Labels = append(a.Rules[0].Labels, "invented") },
		"unknown panel label": func(c *catalogue, a *alerts, d *dashboard) {
			d.Panels[0].Labels = append(d.Panels[0].Labels, "invented")
		},
		"function supplied rule label": func(c *catalogue, a *alerts, d *dashboard) {
			a.Rules[0].LabelProvenance = "function_supplied"
		},
		"function supplied panel label": func(c *catalogue, a *alerts, d *dashboard) {
			d.Panels[0].LabelProvenance = "function_supplied"
		},
		"missing split": func(c *catalogue, a *alerts, d *dashboard) { d.Panels[0].SplitBy = nil },
		"over budget":   func(c *catalogue, a *alerts, d *dashboard) { c.MaxPools = 1000 },
	}
	for _, condition := range conditions {
		mutations["missing rule "+condition] = func(c *catalogue, a *alerts, d *dashboard) {
			a.Rules = slices.DeleteFunc(a.Rules, func(r rule) bool { return r.Condition == condition })
		}
		mutations["missing panel "+condition] = func(c *catalogue, a *alerts, d *dashboard) {
			d.Panels = slices.DeleteFunc(d.Panels, func(p panel) bool { return p.Condition == condition })
		}
	}
	for _, phase := range []string{"image_pull", "pod_start", "init", "contract_probe"} {
		mutations["missing phase "+phase] = func(c *catalogue, a *alerts, d *dashboard) {
			d.Panels = slices.DeleteFunc(d.Panels, func(p panel) bool { return p.Phase == phase })
		}
	}
	for name, mutate := range mutations {
		t.Run(name, func(t *testing.T) {
			c, a, d := load(t)
			mutate(&c, &a, &d)
			if validate(c, a, d) == nil {
				t.Fatal("accepted invalid contract")
			}
		})
	}
	// Even catalogue-known labels are refused when supplied by a function.
	c, _, _ := load(t)
	if reference(c, "pool_replicas", []string{"runtime_mode"}, "function_supplied") == nil {
		t.Fatal("accepted function provenance")
	}
}

func TestCounterAndRatioSemantics(t *testing.T) {
	_, a, _ := load(t)
	var counter, ratio rule
	for _, r := range a.Rules {
		if r.Condition == "failed_cleanup" {
			counter = r
		}
		if r.Condition == "saturation" {
			ratio = r
		}
	}
	k := seriesKey{Metric: counter.Metric, Mode: "wasm", Profile: "interactive"}
	for _, tc := range []struct {
		name              string
		previous, current float64
		want              bool
	}{
		{"historical count", 20, 20, false}, {"increment", 20, 21, true},
		{"reset to zero", 20, 0, false}, {"reset with increment", 20, 1, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if got := active(counter, 100, "wasm", snapshot{k: tc.current}, snapshot{k: tc.previous}); got != tc.want {
				t.Fatalf("active=%v want %v", got, tc.want)
			}
		})
	}
	if active(counter, 100, "wasm", snapshot{k: 20}, nil) {
		t.Fatal("first sample must establish baseline")
	}
	primary := seriesKey{Metric: ratio.Metric, Mode: "wasm", Profile: "interactive", Pool: "pool-1"}
	denominator := primary
	denominator.Metric = ratio.OtherMetric
	wrongPool := denominator
	wrongPool.Pool = "pool-2"
	for _, s := range []snapshot{{primary: 10}, {primary: 10, denominator: 0}, {primary: 10, wrongPool: 10}, {primary: 9, denominator: 10}} {
		if active(ratio, 100, "wasm", s, nil) {
			t.Fatal("ratio fired without matching positive denominator or above-threshold value")
		}
	}
}

func TestCatalogueSeriesTotals(t *testing.T) {
	c, _, _ := load(t)
	// Independent published totals ensure pool tuples and histogram expansion
	// cannot accidentally be undercounted by the budget gate.
	c.Budgets = map[string]int{"worker": 298, "controller": 3522, "falcone": 110}
	if err := budget(c); err != nil {
		t.Fatal(err)
	}
	for _, component := range []string{"worker", "controller", "falcone"} {
		c.Budgets[component]--
		if budget(c) == nil {
			t.Fatalf("undercounted %s", component)
		}
		c.Budgets[component]++
	}
}

// held resets immediately on a false observation; duration is elapsed time,
// not the number of samples in the evaluation window.
func held(since map[string]float64, key string, now float64, duration int, condition bool) bool {
	if !condition {
		delete(since, key)
		return false
	}
	start, ok := since[key]
	if !ok {
		since[key] = now
		start = now
	}
	return now-start >= float64(duration)
}

func TestForDuration(t *testing.T) {
	_, a, _ := load(t)
	for _, r := range a.Rules {
		t.Run(r.Condition, func(t *testing.T) {
			since := map[string]float64{}
			duration := float64(r.ForSeconds)
			if held(since, "series", 0, r.ForSeconds, true) || held(since, "series", duration-1, r.ForSeconds, true) {
				t.Fatal("fired before hold duration")
			}
			if !held(since, "series", duration, r.ForSeconds, true) {
				t.Fatal("did not fire at hold boundary")
			}
			if held(since, "series", duration+1, r.ForSeconds, false) {
				t.Fatal("did not clear")
			}
			if held(since, "series", duration+2, r.ForSeconds, true) {
				t.Fatal("did not reset hold timer")
			}
		})
	}
}

func TestControllerRevisionPreservesPublishedObservabilityFixtures(t *testing.T) {
	old, a, d := load(t)
	var revised catalogue
	readJSON(t, "../v1.1/catalogue.json", &revised)
	if err := validate(revised, a, d); err != nil {
		t.Fatal(err)
	}
	if len(revised.Metrics) != len(old.Metrics)+5 {
		t.Fatal("expected exactly five additive controller families")
	}
	for _, prior := range old.Metrics {
		if !slices.ContainsFunc(revised.Metrics, func(m metric) bool { return reflect.DeepEqual(m, prior) }) {
			t.Fatalf("changed published family %s", prior.Name)
		}
	}
	revised.Budgets = map[string]int{"worker": 298, "controller": 4330, "falcone": 110}
	if err := budget(revised); err != nil {
		t.Fatal(err)
	}
	revised.Budgets["controller"]--
	if budget(revised) == nil {
		t.Fatal("undercounted controller revision")
	}
}
