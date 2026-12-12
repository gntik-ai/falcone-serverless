package oci

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"

	"github.com/gntik-ai/falcone-serverless/controller/internal/bindings"
	"github.com/gntik-ai/falcone-serverless/controller/internal/preflight"
)

type checker struct {
	result Confirmation
	err    error
	calls  int
}

func (c *checker) Check(_ context.Context, ns string) (Confirmation, error) {
	c.calls++
	if ns != "tenant-oci" {
		panic("wrong scope")
	}
	return c.result, c.err
}

type secret struct {
	exists bool
	err    error
	calls  int
}

func (s *secret) SecretExists(_ context.Context, ns, name string) (bool, error) {
	s.calls++
	if ns != "tenant-oci" || name != "mirror-pull" {
		panic("wrong secret scope")
	}
	return s.exists, s.err
}
func binding(t *testing.T) *bindings.Set {
	t.Helper()
	b, err := bindings.Load([]byte(`{"schema_version":1,"tenants":[{"tenant_id":"tenant","pools":[],"oci_namespace":"tenant-oci"}]}`))
	if err != nil {
		t.Fatal(err)
	}
	return b
}
func TestPrerequisites(t *testing.T) {
	ctx := context.Background()
	b := binding(t)
	boom := errors.New("unverified")
	cases := []struct {
		name    string
		b       *bindings.Set
		enabled bool
		ref     string
		secret  *secret
		checker *checker
		reasons []string
		mode    string
	}{
		{"enabled", b, true, "mirror-pull", &secret{exists: true}, &checker{result: Confirmation{"tenant-oci", true}}, []string{}, "enabled"},
		{"no binding", nil, true, "mirror-pull", &secret{exists: true}, &checker{}, []string{"oci_namespace_missing", "network_policy_enforcement_unconfirmed"}, "blocked"},
		{"no reference", b, true, "", &secret{}, &checker{result: Confirmation{"tenant-oci", true}}, []string{"pull_secret_reference_missing"}, "blocked"},
		{"absent", b, true, "mirror-pull", &secret{}, &checker{result: Confirmation{"tenant-oci", true}}, []string{"pull_secret_absent"}, "blocked"},
		{"unverified", b, true, "mirror-pull", &secret{err: boom}, &checker{result: Confirmation{"tenant-oci", true}}, []string{"pull_secret_unverified"}, "blocked"},
		{"no checker", b, true, "mirror-pull", &secret{exists: true}, nil, []string{"network_policy_enforcement_unconfirmed"}, "blocked"},
		{"checker error", b, true, "mirror-pull", &secret{exists: true}, &checker{result: Confirmation{"tenant-oci", true}, err: boom}, []string{"network_policy_enforcement_unconfirmed"}, "blocked"},
		{"negative", b, true, "mirror-pull", &secret{exists: true}, &checker{result: Confirmation{"tenant-oci", false}}, []string{"network_policy_enforcement_unconfirmed"}, "blocked"},
		{"foreign", b, true, "mirror-pull", &secret{exists: true}, &checker{result: Confirmation{"foreign", true}}, []string{"network_policy_enforcement_unconfirmed"}, "blocked"},
		{"all missing", nil, true, "", &secret{}, nil, []string{"oci_namespace_missing", "pull_secret_reference_missing", "network_policy_enforcement_unconfirmed"}, "blocked"},
		{"disabled", b, false, "mirror-pull", &secret{}, &checker{}, []string{}, "disabled"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			var c EnforcementChecker
			if tc.checker != nil {
				c = tc.checker
			}
			s := Check(ctx, "tenant", tc.b, preflight.Values{OCIEnabled: tc.enabled, PlatformRegistryPullSecretName: tc.ref}, tc.secret, c)
			if s.Mode != tc.mode || !reflect.DeepEqual(s.Reasons, tc.reasons) {
				t.Fatalf("%+v", s)
			}
			if !tc.enabled || tc.b == nil {
				if tc.secret.calls != 0 || (tc.checker != nil && tc.checker.calls != 0) {
					t.Fatal("unexpected lookup")
				}
			}
		})
	}
}

func TestMetadataAdapterAndRevisionObservation(t *testing.T) {
	for _, code := range []int{200, 404, 403, 500} {
		t.Run(http.StatusText(code), func(t *testing.T) {
			calls := 0
			writes := 0
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				calls++
				if r.Method != "GET" {
					writes++
					t.Error("write")
				}
				if r.URL.RequestURI() != "/api/v1/namespaces/tenant-oci/secrets/mirror-pull" || r.Header.Get("Accept") != metadataAccept {
					t.Errorf("unexpected request %s %s", r.URL, r.Header.Get("Accept"))
				}
				w.WriteHeader(code)
				_, _ = w.Write([]byte(`{"data":{"password":"SENTINEL-MUST-NOT-ESCAPE"}}`))
			}))
			defer server.Close()
			client := Client{APIBase: server.URL, HTTP: server.Client()}
			c := &checker{result: Confirmation{"tenant-oci", true}}
			s := Check(context.Background(), "tenant", binding(t), preflight.Values{OCIEnabled: true, PlatformRegistryPullSecretName: "mirror-pull"}, client, c)
			data, _ := json.Marshal(s)
			if strings.Contains(string(data), "SENTINEL") || calls != 1 || writes != 0 {
				t.Fatalf("status %s calls %d writes %d", data, calls, writes)
			}
			want := ""
			if code == 404 {
				want = "pull_secret_absent"
			} else if code != 200 {
				want = "pull_secret_unverified"
			}
			if want == "" {
				if s.Mode != "enabled" {
					t.Fatal(s)
				}
			} else if !reflect.DeepEqual(s.Reasons, []string{want}) {
				t.Fatal(s)
			}
		})
	}
	b := binding(t)
	calls, writes := 0, 0
	present := true
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls++
		if r.Method != "GET" {
			writes++
			t.Error("write")
		}
		if !strings.Contains(r.URL.Path, "/namespaces/tenant-oci/") {
			t.Error("foreign namespace")
		}
		if !present {
			w.WriteHeader(404)
			return
		}
		switch {
		case strings.HasSuffix(r.URL.Path, "/deployments/rev-deployment"):
			_, _ = w.Write([]byte(`{"metadata":{"generation":2},"spec":{"replicas":1},"status":{"observedGeneration":2,"readyReplicas":1}}`))
		case strings.HasSuffix(r.URL.Path, "/services/rev-service"):
			_, _ = w.Write([]byte(`{"spec":{"clusterIP":"None"}}`))
		case strings.HasSuffix(r.URL.Path, "/secrets/mirror-pull"):
			_, _ = w.Write([]byte(`{}`))
		default:
			t.Errorf("unexpected path %s", r.URL.Path)
		}
	}))
	defer server.Close()
	client := Client{APIBase: server.URL, HTTP: server.Client()}
	c := &checker{result: Confirmation{"tenant-oci", true}}
	for _, enforced := range []bool{true, false} {
		c.result.Enforced = enforced
		s := Check(context.Background(), "tenant", b, preflight.Values{OCIEnabled: true, PlatformRegistryPullSecretName: "mirror-pull"}, client, c)
		r, err := ObserveRevision(context.Background(), "tenant", b, RevisionRef{"rev", "rev-deployment", "rev-service"}, client)
		if err != nil || !*r.Materialized || !r.Ready || (enforced && s.Mode != "enabled") || (!enforced && s.Mode != "blocked") {
			t.Fatalf("%+v %+v %v", s, r, err)
		}
	}
	present = false
	r, err := ObserveRevision(context.Background(), "tenant", b, RevisionRef{"rev", "rev-deployment", "rev-service"}, client)
	if err != nil || *r.Materialized || r.Ready || writes != 0 || calls != 8 {
		t.Fatalf("%+v %v writes %d calls %d", r, err, writes, calls)
	}
}

func TestValuesCannotConfirmEnforcement(t *testing.T) {
	v, err := preflight.ParseValues([]byte(`{"watchedPoolNamespaces":["pool"],"controllerNamespace":"controller","oci":{"enabled":true,"networkPolicyEnforcement":true},"platformRegistryPullSecretName":"mirror-pull","prerequisites":{"networkPolicyEnforcement":{"name":"asserted"}}}`))
	if err != nil {
		t.Fatal(err)
	}
	s := Check(context.Background(), "tenant", binding(t), v, &secret{exists: true}, nil)
	if s.Mode != "blocked" || !reflect.DeepEqual(s.Reasons, []string{"network_policy_enforcement_unconfirmed"}) {
		t.Fatal(s)
	}
}

func TestMissingBindingAndDisabledNeverReachKubernetes(t *testing.T) {
	calls := 0
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls++
		t.Errorf("unexpected Kubernetes request %s %s", r.Method, r.URL)
	}))
	defer server.Close()
	client := Client{APIBase: server.URL, HTTP: server.Client()}
	for _, enabled := range []bool{false, true} {
		s := Check(context.Background(), "unbound", binding(t), preflight.Values{OCIEnabled: enabled, PlatformRegistryPullSecretName: "mirror-pull"}, client, nil)
		if enabled && s.Mode != "blocked" {
			t.Fatal(s)
		}
	}
	if calls != 0 {
		t.Fatal(calls)
	}
}

func TestRevisionReadFailuresAreReturned(t *testing.T) {
	code := http.StatusForbidden
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(code)
		_, _ = w.Write([]byte(`{"spec":{"clusterIP":"10.0.0.1"}}`))
	}))
	defer server.Close()
	client := Client{APIBase: server.URL, HTTP: server.Client()}
	b := binding(t)
	if _, err := ObserveRevision(context.Background(), "tenant", b, RevisionRef{"r", "d", "s"}, client); err == nil {
		t.Fatal("read failure became absence")
	}
	code = http.StatusOK
	if exists, err := client.HeadlessService(context.Background(), "tenant-oci", "s"); err != nil || exists {
		t.Fatal("ordinary service counted as headless")
	}
	if _, err := ObserveRevision(context.Background(), "foreign", b, RevisionRef{"r", "d", "s"}, client); err == nil {
		t.Fatal("foreign binding accepted")
	}
}
