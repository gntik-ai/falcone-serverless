package migrationguard

import (
	"encoding/json"
	"os"
	"reflect"
	"testing"
)

func TestConformance(t *testing.T) {
	data, err := os.ReadFile("../../docs/contracts/migration-target-mode/conformance.json")
	if err != nil {
		t.Fatal(err)
	}
	var fixtures struct {
		Version string `json:"version"`
		Cases   []struct {
			Name     string   `json:"name"`
			Request  Request  `json:"request"`
			Expected Decision `json:"expected"`
		} `json:"cases"`
	}
	if err := json.Unmarshal(data, &fixtures); err != nil {
		t.Fatal(err)
	}
	if fixtures.Version != "1" || len(fixtures.Cases) < 64 {
		t.Fatal("missing v1 conformance matrix")
	}
	combinations := map[[4]string]bool{}
	for _, c := range fixtures.Cases {
		t.Run(c.Name, func(t *testing.T) {
			before, _ := json.Marshal(c.Request)
			if got := Evaluate(c.Request); !reflect.DeepEqual(got, c.Expected) {
				t.Fatalf("got %+v, want %+v", got, c.Expected)
			}
			after, _ := json.Marshal(c.Request)
			if string(before) != string(after) {
				t.Fatal("guard mutated request")
			}
		})
		if c.Request.Classification != nil {
			r := c.Request.Classification
			combinations[[4]string{r.TargetMode, r.WasmVerdict, r.OCIVerdict, map[bool]string{true: "true", false: "false"}[c.Request.OCIAuthorized]}] = true
		}
	}
	for _, mode := range []string{"wasm", "oci"} {
		for _, w := range []string{"candidate", "needs-port", "unsupported", "unclassified"} {
			for _, o := range []string{"candidate", "needs-port", "unsupported", "unclassified"} {
				for _, a := range []string{"true", "false"} {
					if !combinations[[4]string{mode, w, o, a}] {
						t.Fatalf("missing combination %s/%s/%s/%s", mode, w, o, a)
					}
				}
			}
		}
	}
}
