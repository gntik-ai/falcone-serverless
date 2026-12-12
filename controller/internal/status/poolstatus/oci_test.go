package poolstatus_test

import (
	"encoding/json"
	"os"
	"testing"

	"github.com/gntik-ai/falcone-serverless/controller/internal/status/poolstatus"
)

func TestOCIContract(t *testing.T) {
	data, err := os.ReadFile(contractDir + "v1.3/oci.json")
	if err != nil {
		t.Fatal(err)
	}
	var report poolstatus.Report
	if err := json.Unmarshal(data, &report); err != nil {
		t.Fatal(err)
	}
	if err := poolstatus.ValidateJSON(data); err != nil {
		t.Fatal(err)
	}
	if report.OCI.Mode != "blocked" || !*report.Revisions[0].Materialized || !report.Revisions[0].Ready {
		t.Fatal(report)
	}
	schema := readJSON(t, "v1.3/pool-status.schema.json")
	doc := readJSON(t, "v1.3/oci.json")
	if err := schemaError(schema, schema, doc); err != nil {
		t.Fatal(err)
	}
	for _, target := range []map[string]any{doc, doc["oci"].(map[string]any), doc["revisions"].([]any)[0].(map[string]any)} {
		target["unknown"] = true
		if poolstatus.ValidateJSON(encoded(t, doc)) == nil {
			t.Fatal("unknown field accepted")
		}
		if schemaError(schema, schema, doc) == nil {
			t.Fatal("schema accepted unknown field")
		}
		delete(target, "unknown")
	}
	for _, version := range []string{"v1", "v1.1", "v1.2"} {
		for _, raw := range readJSON(t, version+"/conformance.json")["valid"].([]any) {
			r := raw.(map[string]any)["report"]
			if err := poolstatus.ValidateJSON(encoded(t, r)); err != nil {
				t.Fatal(err)
			}
			if err := schemaError(schema, schema, r); err != nil {
				t.Fatalf("%s: %v", version, err)
			}
		}
	}
}

func TestOCIEncodingAndRollback(t *testing.T) {
	data, err := os.ReadFile(contractDir + "v1.3/oci.json")
	if err != nil {
		t.Fatal(err)
	}
	var report poolstatus.Report
	if err := json.Unmarshal(data, &report); err != nil {
		t.Fatal(err)
	}
	scope := poolstatus.Scope{PoolRef: report.PoolRef, OwnerAnnotation: "trusted-owner"}
	for _, rollback := range []bool{false, true} {
		got, err := poolstatus.Encode(report, scope, nil, poolstatus.Options{DisableExtensions: rollback})
		if err != nil {
			t.Fatal(err)
		}
		var decoded poolstatus.Report
		if err := json.Unmarshal(got, &decoded); err != nil {
			t.Fatal(err)
		}
		if rollback {
			if decoded.OCI != nil || decoded.Revisions[0].Materialized != nil || decoded.ContractRevision != "" {
				t.Fatalf("rollback: %s", got)
			}
		} else {
			if decoded.OCI == nil || decoded.ContractRevision != poolstatus.OCIContractRevision || decoded.Revisions[0].Materialized == nil {
				t.Fatalf("extension lost: %s", got)
			}
		}
	}
	if report.OCI == nil || report.Revisions[0].Materialized == nil {
		t.Fatal("encoder mutated input")
	}
}

func TestOCIStatusValidation(t *testing.T) {
	for _, mutate := range []func(map[string]any){
		func(s map[string]any) { s["mode"] = "degraded" },
		func(s map[string]any) { s["mode"] = "enabled" },
		func(s map[string]any) { s["mode"] = "disabled"; s["reasons"] = []any{} },
		func(s map[string]any) { s["reasons"] = []any{} },
		func(s map[string]any) { s["reasons"] = []any{"unrecognized"} },
		func(s map[string]any) { s["tenantID"] = "" },
	} {
		doc := readJSON(t, "v1.3/oci.json")
		mutate(doc["oci"].(map[string]any))
		if poolstatus.ValidateJSON(encoded(t, doc)) == nil {
			t.Fatalf("invalid OCI status accepted: %v", doc)
		}
		schema := readJSON(t, "v1.3/pool-status.schema.json")
		if schemaError(schema, schema, doc) == nil {
			t.Fatalf("schema accepted invalid OCI status: %v", doc)
		}
	}
}
