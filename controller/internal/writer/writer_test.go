package writer

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/gntik-ai/falcone-serverless/controller/internal/bindings"
)

func TestRefusalsSendNoRequests(t *testing.T) {
	calls := 0
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { calls++; w.WriteHeader(500) }))
	defer server.Close()
	set, err := bindings.Load([]byte(`{"schema_version":1,"tenants":[{"tenant_id":"a","pools":[{"profile":"p","namespace":"a"}]},{"tenant_id":"b","pools":[{"profile":"p","namespace":"b"}]}]}`))
	if err != nil {
		t.Fatal(err)
	}
	w, err := New(set, server.URL, server.Client(), func() (string, error) { return "test", nil })
	if err != nil {
		t.Fatal(err)
	}
	for _, op := range []bindings.Operation{bindings.Create, bindings.Update, bindings.Delete} {
		for _, ns := range []string{"a", "unbound"} {
			if err := w.Write(context.Background(), op, "Deployment", bindings.DesiredPool{TenantID: "b", Profile: "p", Namespace: ns}, nil); err == nil {
				t.Fatal("accepted invalid namespace")
			}
		}
		for _, kind := range []string{"Pod", "Job", "Secret", "NetworkPolicy", "Role", "Namespace", "ClusterRole", "Lease"} {
			if err := w.Write(context.Background(), op, kind, bindings.DesiredPool{TenantID: "a", Profile: "p", Namespace: "a"}, nil); err == nil {
				t.Fatalf("accepted %s", kind)
			}
		}
	}
	if calls != 0 {
		t.Fatalf("sent %d requests", calls)
	}
}

func TestWritesUseVerifiedIdentityAndPreconditions(t *testing.T) {
	set, err := bindings.Load([]byte(`{"schema_version":1,"tenants":[{"tenant_id":"a","pools":[{"profile":"p","namespace":"bound"}]}]}`))
	if err != nil {
		t.Fatal(err)
	}
	pool := bindings.DesiredPool{TenantID: "a", Profile: "p", Namespace: "bound", Labels: map[string]string{"falcone.ai/owner": "forged"}}
	id, _ := set.Verify(pool)
	for _, kind := range []string{"Deployment", "Service"} {
		for _, op := range []bindings.Operation{bindings.Create, bindings.Update, bindings.Delete} {
			t.Run(kind+"/"+string(op), func(t *testing.T) {
				requests := 0
				server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					requests++
					if r.Header.Get("Authorization") != "Bearer current" {
						t.Error("missing rotating credential")
					}
					if !strings.Contains(r.URL.Path, "/namespaces/bound/") || !strings.HasSuffix(r.URL.Path, "/"+id.Name) && r.Method != http.MethodPost {
						t.Error("wrong target")
					}
					if r.Method == http.MethodGet {
						if op == bindings.Create {
							w.WriteHeader(404)
							return
						}
						_ = json.NewEncoder(w).Encode(map[string]any{"metadata": map[string]any{"uid": "uid", "resourceVersion": "42", "annotations": id.Annotations(), "labels": id.Labels()}})
						return
					}
					var body map[string]any
					if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
						t.Fatal(err)
					}
					if op == bindings.Delete {
						if r.Method != http.MethodDelete {
							t.Error("wrong delete method")
						}
						pre := body["preconditions"].(map[string]any)
						if pre["uid"] != "uid" || pre["resourceVersion"] != "42" {
							t.Error("missing delete preconditions")
						}
					} else {
						meta := body["metadata"].(map[string]any)
						if meta["name"] != id.Name || meta["namespace"] != "bound" || meta["annotations"].(map[string]any)["falcone.ai/owner"] != id.Owner || meta["labels"].(map[string]any)["falcone.ai/owner"] != "pool-controller" {
							t.Error("unverified metadata")
						}
						if kind == "Deployment" {
							if _, ok := body["spec"].(map[string]any)["replicas"]; ok {
								t.Error("writer owns scaler replicas")
							}
						}
						if op == bindings.Update && (meta["resourceVersion"] != "42" || r.URL.Query().Get("fieldManager") != "falcone-pool-controller" || r.URL.Query().Get("force") != "") {
							t.Error("unsafe apply")
						}
					}
					w.WriteHeader(200)
				}))
				defer server.Close()
				writer, e := New(set, server.URL, server.Client(), func() (string, error) { return "current", nil })
				if e != nil {
					t.Fatal(e)
				}
				if e := writer.Write(context.Background(), op, kind, pool, map[string]any{"replicas": 7}); e != nil {
					t.Fatal(e)
				}
				if requests != 2 {
					t.Fatalf("expected fresh read then write, got %d", requests)
				}
			})
		}
	}
}

func TestOwnershipObservationFailsClosed(t *testing.T) {
	set, _ := bindings.Load([]byte(`{"schema_version":1,"tenants":[{"tenant_id":"a","pools":[{"profile":"p","namespace":"bound"}]}]}`))
	for _, status := range []int{200, 403, 404, 500} {
		for _, op := range []bindings.Operation{bindings.Update, bindings.Delete} {
			calls := 0
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				calls++
				if r.Method != "GET" {
					t.Error("mutation after unverified ownership")
				}
				w.WriteHeader(status)
				_, _ = w.Write([]byte(`{"metadata":{"uid":"other","resourceVersion":"1","annotations":{"falcone.ai/owner":"forged"}}}`))
			}))
			writer, _ := New(set, server.URL, server.Client(), func() (string, error) { return "current", nil })
			err := writer.Write(context.Background(), op, "Deployment", bindings.DesiredPool{TenantID: "a", Profile: "p", Namespace: "bound"}, nil)
			server.Close()
			if err == nil || calls != 1 {
				t.Fatalf("status %d: error=%v calls=%d", status, err, calls)
			}
		}
	}
}
