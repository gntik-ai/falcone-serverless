package migrationreport

import (
	"encoding/json"
	"os"
	"reflect"
	"testing"
)

func TestConformance(t *testing.T) {
	data, err := os.ReadFile("../../docs/contracts/migration-retirement/conformance.json")
	if err != nil {
		t.Fatal(err)
	}
	var fixtures struct {
		Version string `json:"version"`
		Cases   []struct {
			Name      string     `json:"name"`
			Workloads []Workload `json:"workloads"`
			Expected  Report     `json:"expected"`
		} `json:"cases"`
	}
	if err := json.Unmarshal(data, &fixtures); err != nil {
		t.Fatal(err)
	}
	if fixtures.Version != "1" || len(fixtures.Cases) < 2 {
		t.Fatal("missing fixtures")
	}
	for _, c := range fixtures.Cases {
		t.Run(c.Name, func(t *testing.T) {
			before, _ := json.Marshal(c.Workloads)
			if got := Evaluate(c.Workloads); !reflect.DeepEqual(got, c.Expected) {
				t.Fatalf("got %+v, want %+v", got, c.Expected)
			}
			after, _ := json.Marshal(c.Workloads)
			if string(before) != string(after) {
				t.Fatal("report mutated evidence")
			}
		})
	}
}
