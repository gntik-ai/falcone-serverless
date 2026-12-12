package bindings

import (
	"context"
	"errors"
	"reflect"
	"strings"
	"testing"
)

const valid = `{"schema_version":1,"tenants":[{"tenant_id":"a","pools":[{"profile":"go","namespace":"tenant-a"}],"oci_namespace":"tenant-a-oci"},{"tenant_id":"b","pools":[{"profile":"go","namespace":"tenant-b"}]}]}`

func load(t *testing.T) *Set {
	t.Helper()
	s, err := Load([]byte(valid))
	if err != nil {
		t.Fatal(err)
	}
	return s
}

type recorder struct {
	calls []Write
	err   error
}

func (r *recorder) Write(_ context.Context, w Write) error {
	r.calls = append(r.calls, w)
	return r.err
}

func TestGuard(t *testing.T) {
	s := load(t)
	for _, tc := range []struct {
		name, tenant, profile, ns string
		allowed                   bool
	}{
		{"valid", "a", "go", "tenant-a", true},
		{"unknown tenant", "unknown", "go", "tenant-a", false},
		{"unknown profile", "a", "rust", "tenant-a", false},
		{"other tenant", "a", "go", "tenant-b", false},
		{"outside set", "a", "go", "unbound", false},
		{"system", "a", "go", "kube-system", false},
		{"platform", "a", "go", "in-falcone-staging", false},
		{"OCI is not Wasm", "a", "go", "tenant-a-oci", false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			for _, labels := range []map[string]string{nil, {"falcone.ai/tenant": "b", "falcone.ai/owner": "pool-controller", "namespace": "tenant-a"}} {
				r := &recorder{}
				p := DesiredPool{TenantID: tc.tenant, Profile: tc.profile, Namespace: tc.ns, Labels: labels}
				for _, op := range []Operation{Create, Update, Delete} {
					for _, kind := range []string{"Deployment", "Service"} {
						err := s.Guard(context.Background(), r, op, kind, p)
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
					if w.Identity.Namespace != tc.ns || w.Identity.Owner != `["a","go"]` {
						t.Fatalf("wrong verified target: %+v", w)
					}
				}
			}
		})
	}
}
func TestIdentity(t *testing.T) {
	s := load(t)
	a, err := s.Verify(DesiredPool{TenantID: "a", Profile: "go", Namespace: "tenant-a", FunctionName: "same", Generation: 9})
	if err != nil {
		t.Fatal(err)
	}
	b, err := s.Verify(DesiredPool{TenantID: "b", Profile: "go", Namespace: "tenant-b", FunctionName: "same", Generation: 9})
	if err != nil {
		t.Fatal(err)
	}
	if a.Namespace == b.Namespace || a.Name == b.Name || a.PoolID == b.PoolID || a.Owner == b.Owner || reflect.DeepEqual(a.Annotations(), b.Annotations()) {
		t.Fatal("tenant identity collision")
	}
	if len(a.Name) > 63 || !namespacePattern.MatchString(a.Name) {
		t.Fatal("invalid resource name")
	}
	if a.Name != "falcone-pool-4afad659e11514a6a876d3dbfb5c1d7bf689cf9a" || a.Owner != `["a","go"]` || a.Annotations()["falcone.ai/desired-state-generation"] != "9" {
		t.Fatalf("contract identity: %+v", a)
	}
	changed, _ := s.Verify(DesiredPool{TenantID: "a", Profile: "go", Namespace: "tenant-a", FunctionName: "different", Generation: 9, Labels: map[string]string{"owner": "b"}})
	if !reflect.DeepEqual(a, changed) {
		t.Fatal("informational fields changed identity")
	}
	annotations := a.Annotations()
	annotations["falcone.ai/owner"] = "forged"
	if a.Annotations()["falcone.ai/owner"] != a.Owner {
		t.Fatal("metadata aliases identity")
	}
	if digest("ab", "c") == digest("a", "bc") {
		t.Fatal("ambiguous identity encoding")
	}
	long := identity(DesiredPool{TenantID: strings.Repeat("x", 1000), Profile: strings.Repeat("y", 1000)})
	if len(long.Name) > 63 {
		t.Fatal("unbounded name")
	}
}
func TestInvalidSnapshots(t *testing.T) {
	for _, data := range []string{
		`null`, `{}`, `{"schema_version":2,"schema_version":1,"tenants":[]}`, `{"schema_version":1,"tenants":[{"tenant_id":"a","pools":[],"oci_namespace":null}]}`, `{"schema_version":2,"tenants":[]}`, `{"schema_version":1,"tenants":null}`,
		valid + `{}`, strings.Replace(valid, `"schema_version":1`, `"extra":true,"schema_version":1`, 1),
		strings.Replace(valid, `"tenant_id":"b"`, `"tenant_id":"a"`, 1),
		strings.Replace(valid, `"tenant-b"`, `"tenant-a"`, 1),
		strings.Replace(valid, `"tenant-b"`, `"tenant-a-oci"`, 1),
		strings.Replace(valid, `"tenant-a"`, `"Bad_namespace"`, 1),
		strings.Replace(valid, `"profile":"go"`, `"profile":""`, 1),
		strings.Replace(valid, `"pools":[{"profile":"go","namespace":"tenant-a"}]`, `"pools":[{"profile":"go","namespace":"tenant-a"},{"profile":"go","namespace":"tenant-a"}]`, 1),
	} {
		if s, err := Load([]byte(data)); err == nil || s != nil {
			t.Errorf("accepted invalid snapshot %s", data)
		}
	}
	// Sharing profiles within a tenant is valid; sharing across tenants is not.
	if _, err := Load([]byte(`{"schema_version":1,"tenants":[{"tenant_id":"a","pools":[{"profile":"go","namespace":"tenant-a"},{"profile":"rust","namespace":"tenant-a"}]}]}`)); err != nil {
		t.Fatal(err)
	}
	empty, err := Load([]byte(`{"schema_version":1,"tenants":[]}`))
	if err != nil {
		t.Fatal(err)
	}
	for _, s := range []*Set{nil, {}, empty} {
		if _, err := s.Verify(DesiredPool{}); !errors.Is(err, ErrUnavailable) {
			t.Fatal("empty snapshot allowed pool")
		}
	}
}
func TestGuardBoundary(t *testing.T) {
	s := load(t)
	p := DesiredPool{TenantID: "a", Profile: "go", Namespace: "tenant-a"}
	r := &recorder{}
	for _, kind := range []string{"Pod", "Job", "Secret", "Lease", "Namespace"} {
		if s.Guard(context.Background(), r, Create, kind, p) == nil {
			t.Fatal("unsupported kind allowed")
		}
	}
	if s.Guard(context.Background(), r, Operation("patch"), "Deployment", p) == nil {
		t.Fatal("unknown operation allowed")
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if !errors.Is(s.Guard(ctx, r, Create, "Deployment", p), context.Canceled) {
		t.Fatal("cancelled call allowed")
	}
	if len(r.calls) != 0 {
		t.Fatal("invalid call reached writer")
	}
	r.err = errors.New("write failed")
	if !errors.Is(s.Guard(context.Background(), r, Create, "Deployment", p), r.err) {
		t.Fatal("writer error lost")
	}
}
