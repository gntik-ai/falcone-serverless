package poolstatusingest

import (
	"encoding/json"
	"errors"
	"os"
	"testing"
	"time"
)

func TestConformance(t *testing.T) {
	data, err := os.ReadFile("../../docs/contracts/pool-status/v1.3/oci.json")
	if err != nil {
		t.Fatal(err)
	}
	var base map[string]any
	if err := json.Unmarshal(data, &base); err != nil {
		t.Fatal(err)
	}
	now := time.Date(2026, 12, 13, 0, 0, 0, 0, time.UTC)
	var cases []struct {
		Sequence    int64
		Name, Field string
		Value       any
		Age         time.Duration
		Credential  string
		Accepted    bool
	}
	fixtures, err := os.ReadFile("conformance.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(fixtures, &cases); err != nil {
		t.Fatal(err)
	}

	for _, c := range cases {
		t.Run(c.Name, func(t *testing.T) {
			receiver, err := New(func(e Envelope) (string, error) {
				if e.Credential != "verified" {
					return "", errors.New("bad credential")
				}
				return "controller", nil
			}, func(id, ns string) bool { return id == "controller" && ns == "tenant-oci" }, time.Minute)
			if err != nil {
				t.Fatal(err)
			}
			report := make(map[string]any)
			for k, v := range base {
				report[k] = v
			}
			report["observedGeneration"] = float64(5)
			report["reporterEpoch"] = float64(2)
			report["observationSeq"] = float64(10)
			payload, _ := json.Marshal(report)
			if err := receiver.Ingest(Envelope{payload, now, "verified"}, 6, now); err != nil {
				t.Fatal(err)
			}
			initial := receiver.states[key{"tenant-oci", "revision-a"}]
			if c.Sequence != 0 {
				report["observationSeq"] = c.Sequence
			}
			if c.Field != "" {
				report[c.Field] = c.Value
			}
			if c.Name != "replay" && c.Name != "draining" {
				report["readyCapacity"] = float64(0)
			}
			payload, _ = json.Marshal(report)
			err = receiver.Ingest(Envelope{payload, now.Add(-c.Age), c.Credential}, 6, now)
			if (err == nil) != c.Accepted {
				t.Fatalf("accepted=%v err=%v", c.Accepted, err)
			}
			if !c.Accepted && receiver.states[key{"tenant-oci", "revision-a"}] != initial {
				t.Fatal("rejection changed stored state")
			}
			want := int64(1)
			if c.Accepted {
				want = 0
			}
			if got := receiver.Capacity("tenant-oci", "revision-a", 5, now); got != want {
				t.Fatalf("capacity=%d want %d", got, want)
			}
			if got := receiver.Capacity("tenant-oci", "revision-a", 5, now.Add(time.Minute)); got != 0 {
				t.Fatal("expired capacity used", got)
			}
			if got := receiver.Capacity("tenant-oci", "revision-a", 6, now); got != 0 {
				t.Fatal("superseded generation used", got)
			}
			// Expiry must not permit old reports to reset the watermark.
			if err := receiver.Ingest(Envelope{payload, now.Add(time.Minute), "verified"}, 6, now.Add(time.Minute)); err == nil && !c.Accepted {
				t.Fatal("expired watermark lost")
			}
		})
	}
}
