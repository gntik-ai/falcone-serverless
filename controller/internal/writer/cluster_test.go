package writer

import (
	"context"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"os"
	"os/exec"
	"strings"
	"testing"
	"time"

	"github.com/gntik-ai/falcone-serverless/controller/internal/bindings"
)

// This test intentionally uses kubectl's kubeconfig transport, never extracts a
// credential. Shared staging mode is explicit; create mode uses only fs-test-*.
func TestClusterOwnership(t *testing.T) {
	if os.Getenv("FS_TEST_CLUSTER") != "1" {
		t.Skip("set FS_TEST_CLUSTER=1 FS_TEST_NAMESPACE_MODE=shared FS_TEST_NAMESPACE=in-falcone-staging to require cluster execution")
	}

	mode := os.Getenv("FS_TEST_NAMESPACE_MODE")
	if mode == "" {
		mode = "create"
	}
	if mode != "create" && mode != "shared" {
		t.Fatal("invalid FS_TEST_NAMESPACE_MODE")
	}
	ns := os.Getenv("FS_TEST_NAMESPACE")
	if mode == "shared" && ns != "in-falcone-staging" && !strings.HasPrefix(ns, "fs-test-") {
		t.Fatal("shared FS_TEST_NAMESPACE must be in-falcone-staging or fs-test-*")
	}
	run := fmt.Sprintf("ten01-%x", time.Now().UnixNano())
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	kubectl := func(args ...string) ([]byte, error) { return exec.CommandContext(ctx, "kubectl", args...).Output() }
	namespaces := []string{ns, ns}
	if mode == "create" {
		allowed, e := kubectl("auth", "can-i", "create", "namespaces")
		if e != nil || strings.TrimSpace(string(allowed)) != "yes" {
			t.Fatal("namespace creation denied before mutation; use FS_TEST_NAMESPACE_MODE=shared with FS_TEST_NAMESPACE")
		}
		namespaces = []string{"fs-test-" + run + "-a", "fs-test-" + run + "-b"}
		for _, name := range namespaces {
			manifest := fmt.Sprintf(`{"apiVersion":"v1","kind":"Namespace","metadata":{"name":%q,"labels":{"falcone.test/run":%q,"pod-security.kubernetes.io/enforce":"restricted"}}}`, name, run)
			cmd := exec.CommandContext(ctx, "kubectl", "create", "-f", "-")
			cmd.Stdin = strings.NewReader(manifest)

			// Register before the request, including an ambiguous create failure.
			t.Cleanup(func() {
				c, stop := context.WithTimeout(context.Background(), 90*time.Second)
				defer stop()
				data, e := exec.CommandContext(c, "kubectl", "get", "namespace", name, "--ignore-not-found", "-o", "json").Output()
				if e == nil && len(data) == 0 {
					return
				}
				var obj struct {
					Metadata struct{ Labels map[string]string }
				}
				if e != nil || json.Unmarshal(data, &obj) != nil || obj.Metadata.Labels["falcone.test/run"] != run {
					t.Errorf("namespace cleanup ownership unverified")
					return
				}
				if e := exec.CommandContext(c, "kubectl", "delete", "namespace", name, "--wait=true", "--timeout=60s").Run(); e != nil {
					t.Errorf("namespace cleanup: %v", e)
				}
				data, e = exec.CommandContext(c, "kubectl", "get", "namespace", name, "--ignore-not-found", "-o", "name").Output()
				if e != nil || len(data) != 0 {
					t.Errorf("namespace absence unverified")
				}
			})
			if e := cmd.Run(); e != nil {
				t.Fatalf("namespace create: %v", e)
			}
		}
	} else if _, e := kubectl("get", "namespace", ns, "-o", "name"); e != nil {
		t.Fatalf("cluster prerequisite: %v", e)
	}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	port := listener.Addr().(*net.TCPAddr).Port
	listener.Close()
	proxy := exec.CommandContext(ctx, "kubectl", "proxy", "--address=127.0.0.1", fmt.Sprintf("--port=%d", port))
	if err := proxy.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = proxy.Process.Kill(); _ = proxy.Wait() }()
	base := fmt.Sprintf("http://127.0.0.1:%d", port)
	ready := false
	for i := 0; i < 100; i++ {
		r, e := http.Get(base + "/version")
		if e == nil {
			r.Body.Close()
			ready = r.StatusCode == 200
			if ready {
				break
			}
		}
		time.Sleep(50 * time.Millisecond)
	}
	if !ready {
		t.Fatal("kubectl proxy unavailable")
	}
	pools := []bindings.DesiredPool{{TenantID: run + "-a", Profile: "p", Namespace: namespaces[0], FunctionName: "same"}, {TenantID: run + "-b", Profile: "p", Namespace: namespaces[1], FunctionName: "same"}}
	type location struct{ ns, name string }
	names := []location{}
	// Cleanup only objects whose run label still proves ownership, even on failure.
	t.Cleanup(func() {
		cleanupCtx, stop := context.WithTimeout(context.Background(), 90*time.Second)
		defer stop()
		for _, loc := range names {
			ns, name := loc.ns, loc.name
			for _, kind := range []string{"deployment", "service"} {
				get := exec.CommandContext(cleanupCtx, "kubectl", "-n", ns, "get", kind, name, "--ignore-not-found", "-o", "json")
				data, e := get.Output()
				if e != nil {
					t.Errorf("cleanup observation: %v", e)
					continue
				}
				if len(data) == 0 {
					continue
				}
				var object struct {
					Metadata struct{ Labels map[string]string }
				}
				if json.Unmarshal(data, &object) != nil || object.Metadata.Labels["falcone.test/run"] != run {
					t.Errorf("cleanup ownership changed")
					continue
				}
				if e := exec.CommandContext(cleanupCtx, "kubectl", "-n", ns, "delete", kind, name, "--wait=true", "--timeout=60s").Run(); e != nil {
					t.Errorf("cleanup deletion: %v", e)
				}
				data, e = exec.CommandContext(cleanupCtx, "kubectl", "-n", ns, "get", kind, name, "--ignore-not-found", "-o", "name").Output()
				if e != nil || len(data) != 0 {
					t.Errorf("cleanup not verified for %s/%s", kind, name)
				}
			}
		}
	})
	seen := map[string]bool{}
	for index, pool := range pools {
		ns := pool.Namespace
		snapshot := fmt.Sprintf(`{"schema_version":1,"tenants":[{"tenant_id":%q,"pools":[{"profile":"p","namespace":%q}]}]}`, pool.TenantID, ns)
		// Independent snapshots model each tenant binding in the operator-approved
		// shared test namespace; production shared-mode activation is a separate task.
		set, e := bindings.Load([]byte(snapshot))
		if e != nil {
			t.Fatal(e)
		}
		id, _ := set.Verify(pool)
		names = append(names, location{ns, id.Name})
		w, e := New(set, base, &http.Client{Transport: proxyTransport{}}, func() (string, error) { return "proxy", nil })
		if e != nil {
			t.Fatal(e)
		}
		labels := id.Labels()
		labels["falcone.test/run"] = run
		pod := map[string]any{"metadata": map[string]any{"labels": labels}, "spec": map[string]any{"securityContext": map[string]any{"runAsNonRoot": true, "runAsUser": 1001230000, "seccompProfile": map[string]any{"type": "RuntimeDefault"}}, "containers": []any{map[string]any{"name": "worker", "image": "registry.k8s.io/pause:3.10", "securityContext": map[string]any{"readOnlyRootFilesystem": true, "allowPrivilegeEscalation": false, "capabilities": map[string]any{"drop": []string{"ALL"}}}}}}}
		for _, kind := range []string{"Deployment", "Service"} {
			spec := map[string]any{"selector": id.Labels(), "ports": []any{map[string]any{"port": 8080, "targetPort": 8080}}}
			if kind == "Deployment" {
				spec = map[string]any{"selector": map[string]any{"matchLabels": id.Labels()}, "template": pod}
			}
			// Top-level test labels are accepted only from authoritative desired metadata.
			pool.Labels = map[string]string{"falcone.test/run": run}
			if e := w.Write(ctx, bindings.Create, kind, pool, spec); e != nil {
				t.Fatalf("%s create: %v", kind, e)
			}
			data, e := kubectl("-n", ns, "get", strings.ToLower(kind), id.Name, "-o", "json")
			if e != nil {
				t.Fatal(e)
			}
			var object struct {
				Metadata struct {
					UID         string
					Annotations map[string]string
				}
			}
			if e := json.Unmarshal(data, &object); e != nil {
				t.Fatal(e)
			}
			if object.Metadata.UID == "" || seen[object.Metadata.UID] {
				t.Fatal("missing or duplicate UID")
			}
			seen[object.Metadata.UID] = true
			if object.Metadata.Annotations["falcone.ai/owner"] != id.Owner {
				t.Fatal("incorrect tenant/profile ownership")
			}
			if kind == "Deployment" {
				var deployment struct {
					Spec struct {
						Template struct {
							Spec struct {
								SecurityContext struct {
									RunAsNonRoot   bool
									RunAsUser      int64
									SeccompProfile struct{ Type string }
								}
								Containers []struct {
									SecurityContext struct {
										ReadOnlyRootFilesystem   bool
										AllowPrivilegeEscalation *bool
										Capabilities             struct{ Drop []string }
									}
								}
							}
						}
					}
				}
				if json.Unmarshal(data, &deployment) != nil {
					t.Fatal("invalid deployment")
				}
				ps := deployment.Spec.Template.Spec
				if !ps.SecurityContext.RunAsNonRoot || ps.SecurityContext.RunAsUser != 1001230000 || ps.SecurityContext.SeccompProfile.Type != "RuntimeDefault" || len(ps.Containers) != 1 {
					t.Fatal("unrestricted pod template")
				}
				cs := ps.Containers[0].SecurityContext
				if !cs.ReadOnlyRootFilesystem || (cs.AllowPrivilegeEscalation == nil || *cs.AllowPrivilegeEscalation) || len(cs.Capabilities.Drop) != 1 || cs.Capabilities.Drop[0] != "ALL" {
					t.Fatal("unrestricted container")
				}
			}
		}
		for _, bad := range []bindings.DesiredPool{{TenantID: pools[1-index].TenantID, Profile: "p", Namespace: ns}, {TenantID: pool.TenantID, Profile: "p", Namespace: "unbound"}} {
			for _, kind := range []string{"Deployment", "Service"} {
				if e := w.Write(ctx, bindings.Create, kind, bad, nil); e == nil {
					t.Fatal("invalid binding accepted")
				}
			}
		}
	}

	count := 0
	unique := map[string]bool{}
	for _, ns := range namespaces {
		if unique[ns] {
			continue
		}
		unique[ns] = true
		data, e := kubectl("-n", ns, "get", "deployments,services", "-l", "falcone.test/run="+run, "-o", "json")
		if e != nil {
			t.Fatal(e)
		}
		var list struct{ Items []json.RawMessage }
		if json.Unmarshal(data, &list) != nil {
			t.Fatal("invalid list")
		}
		count += len(list.Items)
	}
	if count != 4 {
		t.Fatalf("unexpected persisted resources: %d", count)
	}
}

// The proxy authenticates upstream with kubeconfig; synthetic test authorization
// must not override its credential.
type proxyTransport struct{}

func (proxyTransport) RoundTrip(r *http.Request) (*http.Response, error) {
	c := r.Clone(r.Context())
	c.Header = r.Header.Clone()
	c.Header.Del("Authorization")
	return http.DefaultTransport.RoundTrip(c)
}
