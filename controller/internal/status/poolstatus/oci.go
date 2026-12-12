package poolstatus

// OCIStatus is an operator-facing prerequisite result for the authenticated
// tenant. It contains names and stable codes only, never Kubernetes diagnostics.
type OCIStatus struct {
	TenantID       string   `json:"tenantID"`
	Mode           string   `json:"mode"`
	Reasons        []string `json:"reasons"`
	PullSecretName string   `json:"pullSecretName,omitempty"`
}

const OCIContractRevision = "1.3"

func validOCI(s OCIStatus) bool {
	if s.TenantID == "" {
		return false
	}
	switch s.Mode {
	case "disabled":
		return len(s.Reasons) == 0 && s.PullSecretName == ""
	case "enabled":
		if len(s.Reasons) != 0 {
			return false
		}
	case "blocked":
		if len(s.Reasons) == 0 {
			return false
		}
	default:
		return false
	}
	seen := map[string]bool{}
	for _, r := range s.Reasons {
		switch r {
		case "oci_namespace_missing", "pull_secret_reference_missing", "pull_secret_absent", "pull_secret_unverified", "network_policy_enforcement_unconfirmed":
		default:
			return false
		}
		if seen[r] {
			return false
		}
		seen[r] = true
	}
	return true
}
