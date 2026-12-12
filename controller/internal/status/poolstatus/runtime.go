package poolstatus

import "errors"

// RuntimeInput contains authoritative Falcone state. PoolRef must be resolved from
// the authenticated tenant's binding, never from a report or request parameter.
// A nil report represents a missing, stale or otherwise unusable observation.
// The receiver must fence reports for freshness before projecting them.
type RuntimeInput struct {
	PoolRef
	RuntimeMode       string
	DesiredGeneration int64
	Disabled          bool
	Deleting          bool
	// FailureReason comes from admission, not Kubernetes diagnostic text.
	FailureReason string
}

// RuntimeStatus is the backend-neutral tenant contract. Deliberately do not embed
// Report: even revision names and condition text can carry foreign identifiers.
type RuntimeStatus struct {
	ContractRevision string `json:"contractRevision"`
	RuntimeMode      string `json:"runtimeMode"`
	State            string `json:"state"`
	Reason           string `json:"reason,omitempty"`
}

// ProjectRuntime projects only an allow-list of literals. It never echoes names,
// images, arbitrary reasons or ownership evidence from the source report.
func ProjectRuntime(in RuntimeInput, report *Report) (RuntimeStatus, error) {
	s := RuntimeStatus{ContractRevision: "1", RuntimeMode: in.RuntimeMode}
	if in.Namespace == "" || in.Name == "" || (in.RuntimeMode != "wasm" && in.RuntimeMode != "oci") {
		return RuntimeStatus{}, errors.New("authoritative runtime scope is required")
	}
	switch in.FailureReason {
	case "", "base_disabled", "base_mismatch":
	case "oci_not_authorized":
		if in.RuntimeMode != "oci" {
			return RuntimeStatus{}, errors.New("OCI reason requires OCI mode")
		}
	default:
		return RuntimeStatus{}, errors.New("unknown runtime failure reason")
	}
	if in.Deleting {
		s.State = "deletion_pending"
		return s, nil
	}
	if in.Disabled {
		s.State = "disabled"
		return s, nil
	}
	if in.FailureReason != "" {
		s.State, s.Reason = "unavailable", in.FailureReason
		return s, nil
	}
	s.State, s.Reason = "unavailable", "runtime_unavailable"
	if report == nil || report.PoolRef != in.PoolRef || report.RuntimeMode != in.RuntimeMode || Validate(*report) != nil {
		return s, nil
	}
	if in.RuntimeMode == "oci" {
		// Fixed priority makes the result independent of condition ordering.
		for _, failure := range []struct{ typ, reason string }{{"ImagePullFailed", "image_unavailable"}, {"ContainerStartFailed", "container_start_failed"}, {"ContractProbeFailed", "contract_probe_failed"}} {
			for _, c := range report.Conditions {
				if c.Type == failure.typ {
					s.Reason = failure.reason
					return s, nil
				}
			}
		}
	}
	if report.ObservedGeneration < in.DesiredGeneration {
		s.State, s.Reason = "deploying", ""
		return s, nil
	}
	if report.DesiredReplicas > 0 && (report.ReadyCapacity == 0 || report.ReadyReplicas == 0) {
		return s, nil
	}
	if report.ReadyReplicas < report.DesiredReplicas {
		s.State, s.Reason = "deploying", ""
		return s, nil
	}
	if report.ObservedGeneration != in.DesiredGeneration || report.ReadyReplicas != report.DesiredReplicas {
		return s, nil
	}
	s.State, s.Reason = "active", ""
	if in.RuntimeMode == "oci" && report.DesiredReplicas == 0 {
		for _, c := range report.Conditions {
			if c.Type == "Dematerialized" {
				s.Reason = "scaled_to_zero"
			}
		}
	}
	return s, nil
}

// OperatorRuntimeStatus is a separate contract; it must never be serialized by a
// tenant endpoint. Authorization for the operator scope belongs to the caller.
type OperatorRuntimeStatus struct {
	Status RuntimeStatus `json:"status"`
	Pool   Report        `json:"pool"`
}

// ProjectOperatorRuntime requires the same authoritative pool binding, plus
// operator authorization at the call site. It rejects foreign or invalid data.
func ProjectOperatorRuntime(in RuntimeInput, report Report) (OperatorRuntimeStatus, error) {
	if report.PoolRef != in.PoolRef || report.RuntimeMode != in.RuntimeMode {
		return OperatorRuntimeStatus{}, errors.New("report outside operator pool scope")
	}
	if err := Validate(report); err != nil {
		return OperatorRuntimeStatus{}, err
	}
	s, err := ProjectRuntime(in, &report)
	return OperatorRuntimeStatus{Status: s, Pool: report}, err
}
