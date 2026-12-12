package main

import (
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"strings"
	"testing"
)

func TestUsageV1PolicyAndCrashReplay(t *testing.T) {
	data, err := os.ReadFile("../docs/contracts/usage-events/v1/fixtures.json")
	if err != nil {
		t.Fatal(err)
	}
	var events []map[string]any
	if err := json.Unmarshal(data, &events); err != nil {
		t.Fatal(err)
	}
	ledger := map[string]map[string]any{}
	for _, e := range events {
		parts := []string{}
		for _, field := range []string{"tenant", "workspace", "invocation_id", "attempt_id"} {
			parts = append(parts, e[field].(string))
		}
		id := fmt.Sprintf("usage-v1:%x", sha256.Sum256([]byte(strings.Join(parts, "\n"))))
		if e["event_id"] != id {
			t.Fatal("unstable event ID")
		}
		if e["runtime_mode"] != "wasm" && e["runtime_mode"] != "oci" {
			t.Fatal("missing runtime mode")
		}
		units := float64(1)
		if e["outcome"] == "rejected" || e["outcome"] == "uncertain" {
			units = 0
		}
		if e["billable_units"] != units {
			t.Fatal("incorrect retry charging policy")
		}
		ledger[id] = e
	}
	if len(ledger) != len(events) {
		t.Fatal("attempt identity collision")
	}
	snapshot, err := json.Marshal(ledger)
	if err != nil {
		t.Fatal(err)
	}
	recovered := map[string]map[string]any{}
	if err := json.Unmarshal(snapshot, &recovered); err != nil {
		t.Fatal(err)
	}
	for range 2 {
		for _, e := range events {
			id := e["event_id"].(string)
			if prior, ok := recovered[id]; ok {
				a, _ := json.Marshal(prior)
				b, _ := json.Marshal(e)
				if string(a) != string(b) {
					t.Fatal("conflicting duplicate")
				}
			} else {
				recovered[id] = e
			}
		}
	}
	total := float64(0)
	for _, e := range recovered {
		total += e["billable_units"].(float64)
	}
	if len(recovered) != 12 || total != 8 {
		t.Fatalf("replay counted %v units across %d events", total, len(recovered))
	}
}
