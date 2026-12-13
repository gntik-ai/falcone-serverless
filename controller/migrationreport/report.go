// Package migrationreport summarizes revision-scoped migration evidence.
// It neither changes backends nor deletes retirement resources.
package migrationreport

import "github.com/gntik-ai/falcone-serverless/controller/migrationguard"

// Workload contains authoritative classification, authorization and completed
// cutover evidence for the pinned revision. ActiveMode is empty or "knative"
// until cutover completes; a planned target alone is not a completed migration.
type Workload struct {
	migrationguard.Request
	ActiveMode string `json:"active_mode"`
}

type Blocker struct {
	FunctionID string   `json:"function-id"`
	Revision   string   `json:"function-revision"`
	Reasons    []string `json:"reasons"`
}

type Report struct {
	WasmMigrated      int       `json:"wasm_migrated"`
	OCIMigrated       int       `json:"oci_migrated"`
	Blockers          []Blocker `json:"blockers"`
	RetirementAllowed bool      `json:"retirement_allowed"`
}

// Evaluate preserves inventory order and returns every blocked workload. The
// inventory must be complete, including retained workflow references. An allowed
// result satisfies only this classification/cutover gate; operators must also
// verify draining, rollback policy and resource ownership before retirement.
func Evaluate(workloads []Workload) Report {
	r := Report{Blockers: []Blocker{}}
	for _, w := range workloads {
		d := migrationguard.Evaluate(w.Request)
		c := w.Classification
		if c != nil {
			if c.WasmVerdict != "candidate" && c.OCIVerdict != "candidate" {
				d.Reasons = append(d.Reasons, "no-candidate-verdict")
			}
			if w.ActiveMode != c.TargetMode || (w.ActiveMode != "wasm" && w.ActiveMode != "oci") {
				d.Reasons = append(d.Reasons, "target-not-cut-over")
			}
		}
		if len(d.Reasons) != 0 {
			r.Blockers = append(r.Blockers, Blocker{w.FunctionID, w.PinnedRevision, d.Reasons})
			continue
		}
		if c.TargetMode == "wasm" {
			r.WasmMigrated++
		} else {
			r.OCIMigrated++
		}
	}
	r.RetirementAllowed = len(r.Blockers) == 0
	return r
}
