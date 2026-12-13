package scaler

import (
	"testing"
	"time"
)

func TestDecideScaleDown(t *testing.T) {
	now := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)
	policy := Policy{true, time.Minute, time.Minute, 2, time.Minute, time.Second}
	old := StabilizationState{now.Add(-time.Minute)}
	for _, tc := range []struct {
		name   string
		mutate func(*Policy, **DemandSignal, *CheckpointState, *time.Duration, *int, *StabilizationState)
		reason HoldReason
		want   int
	}{
		{"idle", nil, HoldNone, 3},
		{"disabled", func(p *Policy, _ **DemandSignal, _ *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			*p = Policy{}
		}, HoldDisabled, 5},
		{"invalid-policy", func(p *Policy, _ **DemandSignal, _ *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			p.MaxStep = 0
		}, HoldInvalidInput, 5},
		{"missing", func(_ *Policy, s **DemandSignal, _ *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			*s = nil
		}, HoldStaleSignal, 5},
		{"stale", func(_ *Policy, s **DemandSignal, _ *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			(*s).ObservedAt = now.Add(-time.Minute - time.Nanosecond)
		}, HoldStaleSignal, 5},
		{"untimestamped", func(_ *Policy, s **DemandSignal, _ *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			(*s).ObservedAt = time.Time{}
		}, HoldStaleSignal, 5},
		{"future", func(_ *Policy, s **DemandSignal, _ *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			(*s).ObservedAt = now.Add(time.Nanosecond)
		}, HoldStaleSignal, 5},
		{"jobs", func(_ *Policy, s **DemandSignal, _ *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			(*s).RunningLongJobs = 1
		}, HoldRunningJobs, 5},
		{"draining", func(_ *Policy, s **DemandSignal, _ *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			(*s).DrainingReplicas = 1
		}, HoldDraining, 5},
		{"commit", func(_ *Policy, _ **DemandSignal, c *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			*c = CheckpointCommitting
		}, HoldCheckpoint, 5},
		{"unknown", func(_ *Policy, _ **DemandSignal, c *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			*c = CheckpointUnknown
		}, HoldCheckpoint, 5},
		{"unrecognized", func(_ *Policy, _ **DemandSignal, c *CheckpointState, _ *time.Duration, _ *int, _ *StabilizationState) {
			*c = "other"
		}, HoldCheckpoint, 5},
		{"grace", func(_ *Policy, _ **DemandSignal, _ *CheckpointState, g *time.Duration, _ *int, _ *StabilizationState) {
			*g -= time.Nanosecond
		}, HoldInsufficientGrace, 5},
		{"above", func(_ *Policy, _ **DemandSignal, _ *CheckpointState, _ *time.Duration, target *int, _ *StabilizationState) {
			*target = 8
		}, HoldNone, 5},
		{"equal", func(_ *Policy, _ **DemandSignal, _ *CheckpointState, _ *time.Duration, target *int, _ *StabilizationState) {
			*target = 5
		}, HoldNone, 5},
		{"target-floor", func(_ *Policy, _ **DemandSignal, _ *CheckpointState, _ *time.Duration, target *int, _ *StabilizationState) {
			*target = 4
		}, HoldNone, 4},
		{"start", func(_ *Policy, _ **DemandSignal, _ *CheckpointState, _ *time.Duration, _ *int, s *StabilizationState) {
			*s = StabilizationState{}
		}, HoldStabilizing, 5},
	} {
		t.Run(tc.name, func(t *testing.T) {
			p, s, c, g, target, state := policy, &DemandSignal{ObservedAt: now}, CheckpointIdle, time.Minute+time.Second, 1, old
			if tc.mutate != nil {
				tc.mutate(&p, &s, &c, &g, &target, &state)
			}
			got := DecideScaleDown(p, 5, target, s, c, g, now, state)
			if got.AllowedReplicas != tc.want || got.HoldReason != tc.reason {
				t.Fatalf("got %+v", got)
			}
			if got.AllowedReplicas > 5 || got.AllowedReplicas < min(5, target) {
				t.Fatal("replica bounds")
			}
			if tc.reason != HoldNone && tc.reason != HoldStabilizing || target >= 5 {
				if !got.State.BelowSince.IsZero() {
					t.Fatal("hold did not reset window")
				}
			}
			if again := DecideScaleDown(p, 5, target, s, c, g, now, state); again != got {
				t.Fatal("impure decision")
			}
		})
	}
}

func TestWindowAndResets(t *testing.T) {
	p := Policy{true, time.Minute, time.Minute, 2, time.Minute, time.Second}
	start := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)
	for _, reset := range []string{"none", "target", "checkpoint", "jobs", "draining", "stale", "disabled", "grace"} {
		t.Run(reset, func(t *testing.T) {
			state := StabilizationState{}
			call := func(at time.Time, target int, checkpoint CheckpointState) Decision {
				d := DecideScaleDown(p, 5, target, &DemandSignal{ObservedAt: at}, checkpoint, time.Minute+time.Second, at, state)
				state = d.State
				return d
			}
			if d := call(start, 1, CheckpointIdle); d.AllowedReplicas != 5 || d.State.BelowSince != start {
				t.Fatal(d)
			}
			base := start
			if reset != "none" {
				at := start.Add(time.Second)
				signal := &DemandSignal{ObservedAt: at}
				pp, cp, grace, target := p, CheckpointIdle, time.Minute+time.Second, 1
				switch reset {
				case "target":
					target = 5
				case "checkpoint":
					cp = CheckpointCommitting
				case "jobs":
					signal.RunningLongJobs = 1
				case "draining":
					signal.DrainingReplicas = 1
				case "stale":
					signal = nil
				case "disabled":
					pp.Enabled = false
				case "grace":
					grace = 0
				}
				d := DecideScaleDown(pp, 5, target, signal, cp, grace, at, state)
				if !d.State.BelowSince.IsZero() || d.AllowedReplicas != 5 {
					t.Fatal(d)
				}
				state = d.State
				base = at.Add(time.Second)
				if d = call(base, 1, CheckpointIdle); d.AllowedReplicas != 5 || d.State.BelowSince != base {
					t.Fatal(d)
				}
			}
			if d := call(base.Add(time.Minute-time.Nanosecond), 1, CheckpointIdle); d.AllowedReplicas != 5 || d.State.BelowSince != base {
				t.Fatal(d)
			}
			if d := call(base.Add(time.Minute), 1, CheckpointIdle); d.AllowedReplicas != 3 {
				t.Fatal(d)
			}
		})
	}
}

func TestBusyPoolAndFreshnessBoundary(t *testing.T) {
	now := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)
	p := Policy{true, time.Minute, time.Minute, 2, time.Minute, time.Second}
	state := StabilizationState{now.Add(-2 * time.Minute)}
	signal := &DemandSignal{ObservedAt: now.Add(-time.Minute), RunningLongJobs: 1}
	got := DecideScaleDown(p, 3, 1, signal, CheckpointIdle, time.Minute+time.Second, now, state)
	if got.AllowedReplicas != 3 || got.HoldReason != HoldRunningJobs || !got.State.BelowSince.IsZero() {
		t.Fatal(got)
	}
	signal.RunningLongJobs = 0
	got = DecideScaleDown(p, 3, 1, signal, CheckpointIdle, time.Minute+time.Second, now, state)
	if got.AllowedReplicas != 1 || got.HoldReason != HoldNone {
		t.Fatal(got)
	}
	// Missing evidence still holds and resets even when no reduction is requested.
	got = DecideScaleDown(p, 3, 8, nil, CheckpointIdle, time.Minute+time.Second, now, state)
	if got.AllowedReplicas != 3 || got.HoldReason != HoldStaleSignal || !got.State.BelowSince.IsZero() {
		t.Fatal(got)
	}
}
