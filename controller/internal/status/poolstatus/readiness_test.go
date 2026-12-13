package poolstatus_test

import (
	"encoding/json"
	"testing"

	"github.com/gntik-ai/falcone-serverless/controller/internal/status/poolstatus"
)

func TestProbeTrafficEligibility(t *testing.T) {
	for _, tc := range []struct {
		startup, readiness, observed, condition string
		eligible                                bool
	}{
		{"Passed", "Failed", "sha256:pinned", "ReadinessProbeFailed", false},
		{"Failed", "Passed", "sha256:pinned", "StartupProbeFailed", false},
		{"", "Passed", "sha256:pinned", "StartupProbePending", false},
		{"Passed", "", "sha256:pinned", "ReadinessProbePending", false},
		{"Passed", "Passed", "sha256:old", "ArtifactMismatch", false},
		{"Passed", "Passed", "sha256:pinned", "", true},
	} {
		t.Run(tc.startup+"/"+tc.readiness+"/"+tc.observed, func(t *testing.T) {
			var report poolstatus.Report
			if err := json.Unmarshal(encoded(t, readJSON(t, "v1.3/oci.json")), &report); err != nil {
				t.Fatal(err)
			}
			report.Revisions[0].Ready = true
			scope := poolstatus.Scope{PoolRef: report.PoolRef, OwnerAnnotation: "trusted-owner"}
			observation := poolstatus.RevisionReadiness{Revision: report.Revision, Artifact: "sha256:pinned", ObservedArtifact: tc.observed, StartupProbe: tc.startup, ReadinessProbe: tc.readiness}
			for _, rollback := range []bool{false, true} {
				data, err := poolstatus.Encode(report, scope, nil, poolstatus.Options{DisableExtensions: rollback, Readiness: []poolstatus.RevisionReadiness{observation}})
				if err != nil {
					t.Fatal(err)
				}
				var received poolstatus.Report
				if err := json.Unmarshal(data, &received); err != nil {
					t.Fatal(err)
				}
				revision := received.Revisions[0]
				if revision.Routable == nil || *revision.Routable != tc.eligible || revision.Ready != tc.eligible || revision.ProbeCondition != tc.condition {
					t.Fatalf("unexpected traffic target: %+v", revision)
				}
			}
		})
	}
}

func TestUnverifiedProbeEvidenceCannotGrantTraffic(t *testing.T) {
	var report poolstatus.Report
	if err := json.Unmarshal(encoded(t, readJSON(t, "v1.3/oci.json")), &report); err != nil {
		t.Fatal(err)
	}
	report.Revisions[0].Ready = true
	forged := true
	report.Revisions[0].Routable = &forged
	observation := poolstatus.RevisionReadiness{Revision: report.Revision, Artifact: "sha256:pinned", ObservedArtifact: "sha256:pinned", StartupProbe: "Passed", ReadinessProbe: "Passed"}
	foreign := observation
	foreign.Revision = "other-revision"
	for _, observations := range [][]poolstatus.RevisionReadiness{nil, {observation, observation}, {foreign}} {
		data, err := poolstatus.Encode(report, poolstatus.Scope{PoolRef: report.PoolRef, OwnerAnnotation: "trusted-owner"}, nil, poolstatus.Options{Readiness: observations})
		if err != nil {
			t.Fatal(err)
		}
		var received poolstatus.Report
		if err := json.Unmarshal(data, &received); err != nil {
			t.Fatal(err)
		}
		revision := received.Revisions[0]
		if revision.Ready || revision.Routable == nil || *revision.Routable || revision.ProbeCondition != "StartupProbePending" {
			t.Fatalf("unverified target: %+v", revision)
		}
	}
	if !report.Revisions[0].Ready || !*report.Revisions[0].Routable {
		t.Fatal("encoder mutated source report")
	}
}

func TestWasmRevisionReadinessTransitions(t *testing.T) {
	var report poolstatus.Report
	if err := json.Unmarshal(encoded(t, readJSON(t, "v1.3/oci.json")), &report); err != nil {
		t.Fatal(err)
	}
	report.RuntimeMode, report.Revision = "wasm", ""
	report.Materialized, report.OCI, report.Revisions[0].Materialized = nil, nil, nil
	observation := poolstatus.RevisionReadiness{Revision: report.Revisions[0].Revision, Artifact: "sha256:pinned", ObservedArtifact: "sha256:pinned", StartupProbe: "Passed"}
	for _, readiness := range []string{"", "Failed", "Passed", "Failed"} {
		observation.ReadinessProbe = readiness
		data, err := poolstatus.Encode(report, poolstatus.Scope{PoolRef: report.PoolRef, OwnerAnnotation: "trusted-owner"}, nil, poolstatus.Options{Readiness: []poolstatus.RevisionReadiness{observation}})
		if err != nil {
			t.Fatal(err)
		}
		var received poolstatus.Report
		if err := json.Unmarshal(data, &received); err != nil {
			t.Fatal(err)
		}
		revision := received.Revisions[0]
		if revision.Routable == nil || *revision.Routable != (readiness == "Passed") || revision.Ready != (readiness == "Passed") {
			t.Fatalf("readiness %q: %+v", readiness, revision)
		}
	}
}
