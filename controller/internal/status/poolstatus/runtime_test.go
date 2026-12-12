package poolstatus_test

import (
	"bytes"
	"testing"

	"github.com/gntik-ai/falcone-serverless/controller/internal/status/poolstatus"
)

func TestRuntimeProjectionContract(t *testing.T) {
	schema := readJSON(t, "../runtime-status/v1/runtime-status.schema.json")
	for _, tc := range []struct {
		name, fixture, state, reason string
		disabled, deleting           bool
		generation                   int64
		failure                      string
	}{
		{name: "disabled", fixture: "Dematerialized", state: "disabled", disabled: true, generation: 5},
		{name: "unavailable", fixture: "ImagePullFailed", state: "unavailable", reason: "image_unavailable", generation: 5},
		{name: "deploying", fixture: "Dematerialized", state: "deploying", generation: 6},
		{name: "active", fixture: "Dematerialized", state: "active", reason: "scaled_to_zero", generation: 5},
		{name: "deletion", fixture: "UIDMismatch", state: "deletion_pending", deleting: true, disabled: true, generation: 5},
		{name: "base", fixture: "Dematerialized", state: "unavailable", reason: "base_disabled", failure: "base_disabled", generation: 5},
		{name: "mismatch", fixture: "Dematerialized", state: "unavailable", reason: "base_mismatch", failure: "base_mismatch", generation: 5},
		{name: "authorization", fixture: "Dematerialized", state: "unavailable", reason: "oci_not_authorized", failure: "oci_not_authorized", generation: 5},
		{name: "start", fixture: "ContainerStartFailed", state: "unavailable", reason: "container_start_failed", generation: 5},
		{name: "probe", fixture: "ContractProbeFailed", state: "unavailable", reason: "contract_probe_failed", generation: 5},
	} {
		t.Run(tc.name, func(t *testing.T) {
			r := decodeFixtureReport(t, tc.fixture)
			in := poolstatus.RuntimeInput{PoolRef: r.PoolRef, RuntimeMode: r.RuntimeMode, DesiredGeneration: tc.generation, Disabled: tc.disabled, Deleting: tc.deleting, FailureReason: tc.failure}
			got, err := poolstatus.ProjectRuntime(in, &r)
			if err != nil {
				t.Fatal(err)
			}
			if got.State != tc.state || got.Reason != tc.reason {
				t.Fatalf("got %+v", got)
			}
			doc := clone(t, map[string]any{"contractRevision": got.ContractRevision, "runtimeMode": got.RuntimeMode, "state": got.State})
			if got.Reason != "" {
				doc["reason"] = got.Reason
			}
			if err := schemaError(schema, schema, doc); err != nil {
				t.Fatal(err)
			}
			if _, err := poolstatus.ProjectOperatorRuntime(in, r); err != nil {
				t.Fatal(err)
			}
		})
	}
}

func TestRuntimeRedactionAndMissingReports(t *testing.T) {
	schema := readJSON(t, "../runtime-status/v1/runtime-status.schema.json")
	r := decodeFixtureReport(t, "ImagePullFailed")
	in := poolstatus.RuntimeInput{PoolRef: r.PoolRef, RuntimeMode: r.RuntimeMode, DesiredGeneration: 5}
	for _, foreign := range []bool{false, true} {
		candidate := r
		if foreign {
			candidate.PoolRef.Name = "foreign-tenant-pool"
		}
		candidate.Revision = "foreign-tenant-revision"
		candidate.Revisions = []poolstatus.Revision{{Revision: "foreign-tenant/registry.example/node-secret/pod-secret"}}
		for _, report := range []*poolstatus.Report{&candidate, nil} {
			got, err := poolstatus.ProjectRuntime(in, report)
			if err != nil {
				t.Fatal(err)
			}
			data := encoded(t, got)
			for _, secret := range []string{r.PoolRef.Name, r.PoolRef.Namespace, "foreign-tenant", "objectRef", "ownedObjects", "namespace", "registry.example", "node-secret", "pod-secret"} {
				if bytes.Contains(data, []byte(secret)) {
					t.Fatalf("leaked %q: %s", secret, data)
				}
			}
			doc := clone(t, map[string]any{"contractRevision": got.ContractRevision, "runtimeMode": got.RuntimeMode, "state": got.State, "reason": got.Reason})
			if err := schemaError(schema, schema, doc); err != nil {
				t.Fatal(err)
			}
			doc["namespace"] = "cluster-internal"
			if schemaError(schema, schema, doc) == nil {
				t.Fatal("schema permits cluster internals")
			}
		}
	}
	foreign := r
	foreign.PoolRef.Name = "foreign-tenant"
	if _, err := poolstatus.ProjectOperatorRuntime(in, foreign); err == nil {
		t.Fatal("foreign operator report accepted")
	}
	in.FailureReason = "registry.example/tenant-secret"
	if _, err := poolstatus.ProjectRuntime(in, &r); err == nil {
		t.Fatal("arbitrary admission diagnostic accepted")
	}
}

func TestRuntimeCapacityAndReplicaProgress(t *testing.T) {
	r := decodeFixtureReport(t, "verified-absence-wasm")
	r.AbsenceVerified = false
	r.VerifiedAbsence = nil
	in := poolstatus.RuntimeInput{PoolRef: r.PoolRef, RuntimeMode: r.RuntimeMode, DesiredGeneration: 5}
	for _, tc := range []struct {
		desired, ready, capacity int64
		state                    string
	}{
		{0, 0, 0, "active"}, {2, 0, 0, "unavailable"}, {2, 1, 1, "deploying"}, {2, 2, 2, "active"},
	} {
		r.DesiredReplicas, r.ReadyReplicas, r.ReadyCapacity = tc.desired, tc.ready, tc.capacity
		got, err := poolstatus.ProjectRuntime(in, &r)
		if err != nil || got.State != tc.state {
			t.Fatalf("%+v: %+v %v", tc, got, err)
		}
	}
}

func TestRuntimeSchemaRejectsInvalidCombinations(t *testing.T) {
	schema := readJSON(t, "../runtime-status/v1/runtime-status.schema.json")
	for _, doc := range []map[string]any{
		{"contractRevision": "1", "runtimeMode": "oci", "state": "unavailable"},
		{"contractRevision": "1", "runtimeMode": "wasm", "state": "active", "reason": "scaled_to_zero"},
		{"contractRevision": "1", "runtimeMode": "oci", "state": "disabled", "reason": "image_unavailable"},
		{"contractRevision": "1", "runtimeMode": "oci", "state": "active", "reason": "base_disabled"},
		{"contractRevision": "2", "runtimeMode": "oci", "state": "active"},
		{"contractRevision": "1", "runtimeMode": "oci", "state": "unknown"},
	} {
		if schemaError(schema, schema, doc) == nil {
			t.Fatalf("accepted invalid status: %v", doc)
		}
	}
}
