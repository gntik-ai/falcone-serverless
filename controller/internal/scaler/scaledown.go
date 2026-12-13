package scaler

import "time"

// DemandSignal is the pool-scoped subset of ctr-pool-demand-signal used here.
// A nil signal or zero observation time is missing evidence, not an idle pool.
type DemandSignal struct {
	ObservedAt       time.Time
	RunningLongJobs  int
	DrainingReplicas int
}

// CheckpointState summarizes ctr-job-checkpoint across the pool. Only an
// explicitly idle state proves that no checkpoint commit is in progress.
type CheckpointState string

const (
	CheckpointUnknown    CheckpointState = ""
	CheckpointIdle       CheckpointState = "idle"
	CheckpointCommitting CheckpointState = "committing"
)

type HoldReason string

const (
	HoldNone              HoldReason = ""
	HoldDisabled          HoldReason = "disabled"
	HoldInvalidInput      HoldReason = "invalid-input"
	HoldStaleSignal       HoldReason = "stale-signal"
	HoldRunningJobs       HoldReason = "running-jobs"
	HoldDraining          HoldReason = "draining"
	HoldCheckpoint        HoldReason = "checkpoint"
	HoldInsufficientGrace HoldReason = "insufficient-grace"
	HoldStabilizing       HoldReason = "stabilizing"
)

// StabilizationState is stored by the caller independently for each pool.
type StabilizationState struct{ BelowSince time.Time }

type Decision struct {
	AllowedReplicas int
	HoldReason      HoldReason
	State           StabilizationState
}

// DecideScaleDown never scales up. Safety holds take precedence even when the
// target is above current, and reset stabilization. Replica counts must be
// nonnegative. Future observations are untrusted; future window starts restart
// the window. No Deployment reduction can safely select an idle victim, so any
// running long job or draining replica holds the entire pool.
func DecideScaleDown(p Policy, current, target int, signal *DemandSignal, checkpoint CheckpointState, grace time.Duration, now time.Time, state StabilizationState) Decision {
	hold := func(reason HoldReason) Decision { return Decision{AllowedReplicas: current, HoldReason: reason} }
	if !p.Enabled {
		return hold(HoldDisabled)
	}
	if p.Validate() != nil || current < 0 || target < 0 || now.IsZero() {
		return hold(HoldInvalidInput)
	}
	if signal == nil || signal.ObservedAt.IsZero() || signal.ObservedAt.After(now) || now.Sub(signal.ObservedAt) > p.MaxSignalAge {
		return hold(HoldStaleSignal)
	}
	if signal.RunningLongJobs < 0 || signal.DrainingReplicas < 0 {
		return hold(HoldInvalidInput)
	}
	if signal.RunningLongJobs > 0 {
		return hold(HoldRunningJobs)
	}
	if signal.DrainingReplicas > 0 {
		return hold(HoldDraining)
	}
	if checkpoint != CheckpointIdle {
		return hold(HoldCheckpoint)
	}
	if grace < p.MaxDrainPeriod+p.CheckpointCommitBudget {
		return hold(HoldInsufficientGrace)
	}
	if target >= current {
		return hold(HoldNone)
	}
	if state.BelowSince.IsZero() || state.BelowSince.After(now) {
		state.BelowSince = now
	}
	if now.Sub(state.BelowSince) < p.StabilizationWindow {
		return Decision{current, HoldStabilizing, state}
	}
	return Decision{max(target, current-min(current, p.MaxStep)), HoldNone, state}
}
