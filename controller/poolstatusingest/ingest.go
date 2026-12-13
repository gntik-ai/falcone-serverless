// Package poolstatusingest provides a reference receiver for ctr-pool-status.
package poolstatusingest

import (
	"errors"
	"sync"
	"time"

	"github.com/gntik-ai/falcone-serverless/controller/internal/status/poolstatus"
)

// Envelope must be authenticated as a whole, including ObservedAt and Payload.
// Verify must validate the service credential and derive its identity from it,
// never from report fields. Authorize consults operator namespace bindings.
type Envelope struct {
	Payload    []byte
	ObservedAt time.Time
	Credential any
}
type Verify func(Envelope) (identity string, err error)
type Authorize func(identity, namespace string) bool

type key struct{ namespace, pool string }
type state struct {
	generation, epoch, seq int64
	lineage                string
	expires                time.Time
	capacity               int64
	draining               bool
}

// Receiver serializes comparisons and updates. It is an in-memory reference;
// production adapters must durably transact the same state and retain fencing
// keys even after capacity expires. Use one receiver per authority/binding set.
type Receiver struct {
	mu        sync.Mutex
	verify    Verify
	authorize Authorize
	maxAge    time.Duration
	states    map[key]state
}

func New(verify Verify, authorize Authorize, maxAge time.Duration) (*Receiver, error) {
	if verify == nil || authorize == nil || maxAge <= 0 {
		return nil, errors.New("verification, authorization and positive freshness bound required")
	}
	return &Receiver{verify: verify, authorize: authorize, maxAge: maxAge, states: make(map[key]state)}, nil
}

// Ingest returns nil only for a newer accepted observation. Equal keys, including
// identical retries, leave state and expiry unchanged. desiredGeneration comes
// from Falcone's authoritative configuration, not the reporter.
func (r *Receiver) Ingest(e Envelope, desiredGeneration int64, now time.Time) error {
	identity, err := r.verify(e)
	if err != nil || identity == "" {
		return errors.New("unverified_identity")
	}
	report, err := poolstatus.DecodeJSON(e.Payload)
	if err != nil {
		return err
	}

	if !r.authorize(identity, report.PoolRef.Namespace) {
		return errors.New("unbound_namespace")
	}
	if e.ObservedAt.IsZero() || e.ObservedAt.After(now) || !now.Before(e.ObservedAt.Add(r.maxAge)) {
		return errors.New("expired_observation")
	}
	if report.ObservedGeneration > desiredGeneration {
		return errors.New("future_generation")
	}
	// Require lineage fencing; legacy reports cannot safely identify recreated Leases.
	if report.ReporterLineage == "" {
		return errors.New("missing_lineage")
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	k := key{report.PoolRef.Namespace, report.PoolRef.Name}
	old, exists := r.states[k]
	if exists {
		if report.ReporterLineage != old.lineage || report.ReporterEpoch < old.epoch || report.ObservedGeneration < old.generation || (report.ReporterEpoch == old.epoch && report.ObservationSeq <= old.seq) {
			return errors.New("superseded_observation")
		}
	}
	r.states[k] = state{generation: report.ObservedGeneration, epoch: report.ReporterEpoch, seq: report.ObservationSeq, lineage: report.ReporterLineage, expires: e.ObservedAt.Add(r.maxAge), capacity: report.ReadyCapacity, draining: report.Draining}
	return nil
}

// Capacity is the only capacity projection: both routing and warm-idle consumers
// must use it at decision time. Expiry never erases the ordering watermark.
// A desired-generation change invalidates capacity until that generation reports.
func (r *Receiver) Capacity(namespace, pool string, desiredGeneration int64, now time.Time) int64 {
	r.mu.Lock()
	defer r.mu.Unlock()
	s, ok := r.states[key{namespace, pool}]
	if !ok || !now.Before(s.expires) || s.generation != desiredGeneration || s.draining {
		return 0
	}
	return s.capacity
}
