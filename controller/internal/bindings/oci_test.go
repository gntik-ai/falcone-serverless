package bindings

import (
	"context"
	"errors"
	"testing"
)

func TestOCIGuard(t *testing.T) {
	for _, tc := range []struct {
		tenant, ns string
		allowed    bool
	}{
		{"a", "tenant-a-oci", true}, {"b", "tenant-b", false}, {"a", "tenant-a", false}, {"a", "tenant-b", false}, {"unknown", "tenant-a-oci", false},
	} {
		t.Run(tc.tenant+"/"+tc.ns, func(t *testing.T) {
			r := &recorder{}
			for _, op := range []Operation{Create, Update, Delete} {
				for _, kind := range []string{"Deployment", "Service"} {
					err := load(t).GuardOCI(context.Background(), r, op, kind, DesiredOCI{TenantID: tc.tenant, Profile: "go", Namespace: tc.ns, Revision: "rev-1"})
					if tc.allowed && err != nil {
						t.Fatal(err)
					}
					if !tc.allowed && !errors.Is(err, ErrUnavailable) {
						t.Fatalf("got %v", err)
					}
				}
			}
			want := 0
			if tc.allowed {
				want = 6
			}
			if len(r.calls) != want {
				t.Fatalf("writes=%d want %d", len(r.calls), want)
			}
			for _, w := range r.calls {
				if w.Identity.Namespace != tc.ns || w.Identity.Owner != `["a","go","rev-1"]` || w.Identity.Labels()["falcone.ai/runtime-mode"] != "oci" {
					t.Fatalf("wrong identity: %+v", w.Identity)
				}
			}
		})
	}
}
