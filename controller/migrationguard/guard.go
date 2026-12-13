// Package migrationguard implements the MIG-02 target-mode eligibility gate.
// It makes no backend changes and does not replace deployment or admission policy.
package migrationguard

type Classification struct {
	FunctionID  string `json:"function-id"`
	Revision    string `json:"function-revision"`
	WasmVerdict string `json:"wasm_verdict"`
	OCIVerdict  string `json:"oci_verdict"`
	TargetMode  string `json:"target_mode"`
}

// Request must be assembled from authoritative, revision-scoped platform state.
// OCIAuthorized is the current superadmin authorization for this function's project.
type Request struct {
	FunctionID     string          `json:"function-id"`
	PinnedRevision string          `json:"pinned_revision"`
	OCIAuthorized  bool            `json:"oci_authorized"`
	Classification *Classification `json:"classification"`
}

type Decision struct {
	Outcome string   `json:"outcome"`
	Reasons []string `json:"reasons"`
}

// Evaluate returns all applicable blockers in contract order. A candidate result
// permits only the explicitly selected mode; it is not permission to execute.
func Evaluate(r Request) Decision {
	d := Decision{Outcome: "blocker", Reasons: []string{}}
	add := func(reason string) { d.Reasons = append(d.Reasons, reason) }
	if r.FunctionID == "" || r.PinnedRevision == "" {
		add("invalid-request")
	}
	c := r.Classification
	if c == nil {
		add("no-classification")
		return d
	}
	if c.FunctionID == "" || c.FunctionID != r.FunctionID {
		add("function-mismatch")
	}
	if c.Revision == "" || c.Revision != r.PinnedRevision {
		add("revision-mismatch")
	}
	if !validVerdict(c.WasmVerdict) || !validVerdict(c.OCIVerdict) {
		add("invalid-classification")
	}
	switch c.TargetMode {
	case "wasm":
		if c.WasmVerdict != "candidate" {
			add("verdict-not-candidate")
		}
	case "oci":
		if c.OCIVerdict != "candidate" {
			add("verdict-not-candidate")
		}
		if !r.OCIAuthorized {
			add("oci-not-authorized")
		}
	default:
		add("invalid-target-mode")
	}
	if len(d.Reasons) == 0 {
		d.Outcome = "candidate"
	}
	return d
}

func validVerdict(v string) bool {
	switch v {
	case "candidate", "needs-port", "unsupported", "unclassified":
		return true
	default:
		return false
	}
}
