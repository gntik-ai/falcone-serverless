package poolstatus_test

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/gntik-ai/falcone-serverless/controller/internal/bindings"
)

func TestNamespaceBindingContractFixtures(t *testing.T) {
	const dir = "../../../../docs/contracts/namespace-bindings/v1"
	data, err := os.ReadFile(dir + "/namespace-bindings.schema.json")
	if err != nil {
		t.Fatal(err)
	}
	var schema map[string]any
	if err := json.Unmarshal(data, &schema); err != nil {
		t.Fatal(err)
	}
	for _, group := range []string{"valid", "invalid"} {
		files, err := filepath.Glob(dir + "/fixtures/" + group + "/*.json")
		if err != nil || len(files) == 0 {
			t.Fatalf("fixtures: %v", err)
		}
		for _, file := range files {
			t.Run(group+"/"+filepath.Base(file), func(t *testing.T) {
				data, err := os.ReadFile(file)
				if err != nil {
					t.Fatal(err)
				}
				var value any
				if err := json.Unmarshal(data, &value); err != nil {
					t.Fatal(err)
				}
				schemaErr := schemaError(schema, schema, value)
				_, loadErr := bindings.Load(data)
				want := group == "valid"
				if (schemaErr == nil) != want || (loadErr == nil) != want {
					t.Fatalf("schema=%v loader=%v want valid=%v", schemaErr, loadErr, want)
				}
			})
		}
	}
}
