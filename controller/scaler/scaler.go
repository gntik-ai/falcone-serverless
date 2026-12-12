// Package scaler computes replica decisions without performing I/O. Callers must
// serialize calls and use a stable, unique key for each pool or OCI revision.
package scaler

import (
	"fmt"
	"time"
)

// Config describes replica capacity and the scale-down observation policy.
// Window and MaxSignalAge must both be positive.
type Config struct {
	Capacity     int
	Min          int
	Max          int
	Window       time.Duration
	MaxSignalAge time.Duration
}

// Demand contains execution demand, never transport activity. A zero ObservedAt
// is untimestamped. QuotaSlots is the pool's allocated execution-slot budget.
type Demand struct {
	Running         int
	Waiting         int
	RunningLongJobs int
	ObservedAt      time.Time
	Current         int
	QuotaSlots      int
}

// OCIEntry is an independent single-revision pool. Min is always zero.
type OCIEntry struct {
	Revision       string
	Demand         Demand
	WarmReplicaCap int
}

type sample struct {
	at  time.Time
	rec int
}
type history struct {
	config  Config
	samples []sample
}

// Scaler retains recommendation history. Its zero value is ready to use.
// A restart or config change starts a new full stabilization window.
type Scaler struct{ pools map[string]history }

func (c Config) validate() error {
	if c.Capacity < 1 || c.Min < 0 || c.Max < c.Min || c.Window <= 0 || c.MaxSignalAge <= 0 {
		return fmt.Errorf("invalid scaler config: require capacity >= 1, 0 <= min <= max, and positive window and max signal age")
	}
	return nil
}

func validateDemand(d Demand) error {
	if d.Running < 0 || d.Waiting < 0 || d.RunningLongJobs < 0 || d.Current < 0 || d.QuotaSlots < 0 {
		return fmt.Errorf("execution demand, replicas and quota must be nonnegative")
	}
	return nil
}

// ceilSlots avoids overflow even when running plus waiting exceeds int's range.
func ceilSlots(running, waiting, capacity int) uint64 {
	n := uint64(running) + uint64(waiting)
	c := uint64(capacity)
	return n/c + boolUint(n%c != 0)
}
func boolUint(b bool) uint64 {
	if b {
		return 1
	}
	return 0
}

// Recommend applies immediate increases, safety holds, stabilization, then the
// running-work floor, in that order. Errors return no usable desired value and
// leave history unchanged. Calls for a key must have nondecreasing now values.
func (s *Scaler) Recommend(key string, c Config, d Demand, now time.Time) (int, error) {
	if err := c.validate(); err != nil {
		return 0, err
	}
	if err := validateDemand(d); err != nil {
		return 0, err
	}
	h := s.pools[key]
	if len(h.samples) > 0 && now.Before(h.samples[len(h.samples)-1].at) {
		return 0, fmt.Errorf("now moved backwards for pool %q", key)
	}
	if h.config != c {
		h = history{config: c}
	}
	cap := min(uint64(c.Max), ceilSlots(d.QuotaSlots, 0, c.Capacity))
	rec := int(min(cap, max(uint64(c.Min), ceilSlots(d.Running, d.Waiting, c.Capacity))))
	h.samples = append(h.samples, sample{now, rec})
	cutoff := now.Add(-c.Window)
	// Keep the sample at/before the boundary: its recommendation remained in
	// effect until the next sample. It also proves full-window coverage.
	first := 0
	for first+1 < len(h.samples) && !h.samples[first+1].at.After(cutoff) {
		first++
	}
	h.samples = append([]sample(nil), h.samples[first:]...)
	if s.pools == nil {
		s.pools = make(map[string]history)
	}
	s.pools[key] = h
	if rec >= d.Current {
		return rec, nil
	}
	if d.ObservedAt.IsZero() || d.ObservedAt.After(now) || now.Sub(d.ObservedAt) > c.MaxSignalAge || d.RunningLongJobs > 0 {
		return d.Current, nil
	}
	if h.samples[0].at.After(cutoff) {
		return d.Current, nil
	}
	desired := rec
	for _, p := range h.samples {
		desired = max(desired, p.rec)
	}
	floor := int(min(uint64(d.Current), ceilSlots(d.Running, 0, c.Capacity)))
	return max(floor, min(d.Current, desired)), nil
}

// RecommendOCI computes a revision independently using min zero and its warm
// replica cap. Use a separate Scaler from ordinary pools to separate key spaces.
func (s *Scaler) RecommendOCI(c Config, entry OCIEntry, now time.Time) (int, error) {
	if err := c.validate(); err != nil {
		return 0, err
	}
	if entry.WarmReplicaCap < 0 {
		return 0, fmt.Errorf("warm replica cap must be nonnegative")
	}
	c.Min = 0
	c.Max = min(c.Max, entry.WarmReplicaCap)
	return s.Recommend(entry.Revision, c, entry.Demand, now)
}
