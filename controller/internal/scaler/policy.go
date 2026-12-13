// Package scaler provides a pure, conservative scale-down gate. The caller owns
// stabilization state per pool and must apply this gate before reducing replicas.
package scaler

import (
	"errors"
	"time"
)

// Policy requires explicit positive budgets when enabled. Its zero value holds all
// reductions. Changing policy should discard the caller's stabilization state.
type Policy struct {
	Enabled                bool
	MaxSignalAge           time.Duration
	StabilizationWindow    time.Duration
	MaxStep                int
	MaxDrainPeriod         time.Duration
	CheckpointCommitBudget time.Duration
}

// Validate rejects incomplete enabled policies, including an overflowing grace
// budget. Disabled policies need no configuration.
func (p Policy) Validate() error {
	if !p.Enabled {
		return nil
	}
	if p.MaxSignalAge <= 0 || p.StabilizationWindow <= 0 || p.MaxStep <= 0 || p.MaxDrainPeriod <= 0 || p.CheckpointCommitBudget <= 0 {
		return errors.New("enabled scale-down policy requires positive freshness, window, step, drain and commit budgets")
	}
	if p.MaxDrainPeriod > time.Duration(1<<63-1)-p.CheckpointCommitBudget {
		return errors.New("scale-down grace budget overflows")
	}
	return nil
}
