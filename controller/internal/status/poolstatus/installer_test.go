package poolstatus_test

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"testing"

	"github.com/gntik-ai/falcone-serverless/controller/internal/preflight"
	"github.com/gntik-ai/falcone-serverless/controller/internal/status"
	"github.com/gntik-ai/falcone-serverless/controller/internal/status/poolstatus"
)

func TestInstallerReportConformance(t *testing.T) {
	schema := readJSON(t, "v1.4/pool-status.schema.json")
	doc := readJSON(t, "v1.4/installer.json")
	var report poolstatus.InstallerReport
	if err := json.Unmarshal(encoded(t, doc), &report); err != nil {
		t.Fatal(err)
	}
	var roundtrip map[string]any
	if err := json.Unmarshal(encoded(t, report), &roundtrip); err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(doc, roundtrip) {
		t.Fatal("Go types lose installer report fields")
	}
	if err := schemaError(schema, schema, roundtrip); err != nil {
		t.Fatal(err)
	}
	// An older strict validator must not interpret the new evidence as verified.
	if err := poolstatus.ValidateJSON(encoded(t, report)); err == nil {
		t.Fatal("old validator accepted new revision")
	}
}

func TestStandaloneInstallerGoldenAndNegativeFixtures(t *testing.T) {
	base := "../../../../docs/contracts/pool-preflight/v2"
	load := func(path string) map[string]any {
		t.Helper()
		data, err := os.ReadFile(filepath.Join(base, path))
		if err != nil {
			t.Fatal(err)
		}
		var doc map[string]any
		if err := json.Unmarshal(data, &doc); err != nil {
			t.Fatal(err)
		}
		return doc
	}
	schema := load("pool-preflight.schema.json")
	for _, dir := range []string{"valid", "invalid"} {
		files, err := os.ReadDir(filepath.Join(base, dir))
		if err != nil {
			t.Fatal(err)
		}
		for _, file := range files {
			t.Run(dir+"/"+file.Name(), func(t *testing.T) {
				doc := load(filepath.Join(dir, file.Name()))
				err := schemaError(schema, schema, doc)
				if (err == nil) != (dir == "valid") {
					t.Fatalf("schema result: %v", err)
				}
				if dir == "valid" {
					var report status.InstallerReport
					if err := json.Unmarshal(encoded(t, doc), &report); err != nil {
						t.Fatal(err)
					}
					var got map[string]any
					if err := json.Unmarshal(encoded(t, report), &got); err != nil {
						t.Fatal(err)
					}
					if !reflect.DeepEqual(doc, got) {
						t.Fatal("Go report differs from golden wire fields")
					}
				}
			})
		}
	}
}

func TestInstallerValuesRoundTrip(t *testing.T) {
	data, err := os.ReadFile("../../../../docs/contracts/serverless-chart-values/v3/valid/installer.json")
	if err != nil {
		t.Fatal(err)
	}
	var doc map[string]any
	if err := json.Unmarshal(data, &doc); err != nil {
		t.Fatal(err)
	}
	var values preflight.InstallerValues
	if err := json.Unmarshal(encoded(t, doc["installer"]), &values); err != nil {
		t.Fatal(err)
	}
	var got any
	if err := json.Unmarshal(encoded(t, values), &got); err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(got, doc["installer"]) {
		t.Fatal("Go values lose installer input fields")
	}
}

// A zero-value report has no outcome yet, but its required arrays must still
// have the wire shape needed by a producer that later records an outcome.
func TestInstallerNilArrays(t *testing.T) {
	data, err := os.ReadFile("../../../../docs/contracts/pool-preflight/v2/pool-preflight.schema.json")
	if err != nil {
		t.Fatal(err)
	}
	var schema map[string]any
	if err := json.Unmarshal(data, &schema); err != nil {
		t.Fatal(err)
	}
	var report status.InstallerReport
	var doc map[string]any
	if err := json.Unmarshal(encoded(t, report), &doc); err != nil {
		t.Fatal(err)
	}
	props := schema["properties"].(map[string]any)
	for _, field := range []string{"checks", "prerequisites"} {
		if err := schemaError(schema, props[field].(map[string]any), doc[field]); err != nil {
			t.Fatalf("%s: %v", field, err)
		}
	}
	auditProps := props["manifestAudit"].(map[string]any)["properties"].(map[string]any)
	if err := schemaError(schema, auditProps["failures"].(map[string]any), doc["manifestAudit"].(map[string]any)["failures"]); err != nil {
		t.Fatal(err)
	}
	// Missing input can stop the installer before any checks or prerequisites.
	report.SchemaVersion = "pool-preflight/v2"
	report.Result = "failed"
	report.ManifestAudit.Result = "passed"
	report.ConfigError = "installer input is missing"
	if err := json.Unmarshal(encoded(t, report), &doc); err != nil {
		t.Fatal(err)
	}
	if err := schemaError(schema, schema, doc); err != nil {
		t.Fatal(err)
	}
	// The same normalization applies to evidence embedded in a pool report.
	pool := readJSON(t, "v1.4/installer.json")
	var typed poolstatus.InstallerReport
	if err := json.Unmarshal(encoded(t, pool), &typed); err != nil {
		t.Fatal(err)
	}
	typed.InstallerPreflight = &report.InstallerEvidence
	if err := json.Unmarshal(encoded(t, typed), &pool); err != nil {
		t.Fatal(err)
	}
	poolSchema := readJSON(t, "v1.4/pool-status.schema.json")
	if err := schemaError(poolSchema, poolSchema, pool); err != nil {
		t.Fatal(err)
	}
}
