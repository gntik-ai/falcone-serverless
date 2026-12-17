package metrics

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"regexp"
	"strings"
	"testing"
	"time"

	"github.com/gntik-ai/falcone-serverless/controller/internal/status/poolstatus"
)

func pinned(t *testing.T, path, digest string) []byte {
	t.Helper()
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if fmt.Sprintf("%x", sha256.Sum256(b)) != digest {
		t.Fatal("contract digest changed", path)
	}
	return b
}
func TestPinnedCatalogueAndGolden(t *testing.T) {
	b := pinned(t, "../../docs/contracts/runtime-metrics/v1.1/catalogue.json", "1af9044ac157cacffff51df4088930798909e0a676d7914845685f7cbefd524f")
	var c struct {
		Metrics []struct {
			Name, Type, Component string
			Labels                []string
		}
	}
	if err := json.Unmarshal(b, &c); err != nil {
		t.Fatal(err)
	}
	var want []Descriptor
	for _, m := range c.Metrics {
		if m.Component == "controller" {
			want = append(want, Descriptor{m.Name, m.Type, m.Labels})
		}
	}
	if !reflect.DeepEqual(Registered(), want) {
		t.Fatal("catalogue divergence")
	}
	b, err := os.ReadFile("../testdata/controller-metrics.json")
	if err != nil {
		t.Fatal(err)
	}
	var golden []Descriptor
	if err = json.Unmarshal(b, &golden); err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(Registered(), golden) {
		t.Fatal("golden divergence")
	}
	for _, d := range Registered() {
		if Register(d) != nil {
			t.Fatal(d)
		}
		d.Labels = append(d.Labels, "function")
		if Register(d) == nil {
			t.Fatal("extra key accepted")
		}
	}
	if Register(Descriptor{Name: "invented"}) == nil {
		t.Fatal("unknown family accepted")
	}
}
func TestPinnedStatus(t *testing.T) {
	b := pinned(t, "../../docs/contracts/pool-status/v1/conformance.json", "741b059d9524d8c8cd163c7545eb94170674632bf943a94c6fb891307011b8a9")
	var c struct {
		Valid []struct{ Report json.RawMessage }
	}
	if err := json.Unmarshal(b, &c); err != nil {
		t.Fatal(err)
	}
	for _, v := range c.Valid {
		if _, err := poolstatus.DecodeJSON(v.Report); err != nil {
			t.Fatal(err)
		}
	}
}
func fixture(t *testing.T, now func() time.Time) *Exporter {
	t.Helper()
	e, err := New([]PoolConfig{{"pool-a", "wasm", "interactive", poolstatus.PoolRef{Namespace: "runtime", Name: "a"}}, {"pool-b", "oci", "analysis", poolstatus.PoolRef{Namespace: "runtime", Name: "b"}}}, 2, now)
	if err != nil {
		t.Fatal(err)
	}
	return e
}
func scrape(e *Exporter) string {
	w := httptest.NewRecorder()
	e.ServeHTTP(w, httptest.NewRequest("GET", "/metrics", nil))
	return w.Body.String()
}
func sample(t *testing.T, e *Exporter, name, pool string, value float64) {
	t.Helper()
	for _, line := range strings.Split(scrape(e), "\n") {
		if strings.HasPrefix(line, name+"{") && strings.Contains(line, "pool=\""+pool+"\"") {
			if !strings.HasSuffix(line, fmt.Sprintf(" %g", value)) {
				t.Fatal(line, value)
			}
			return
		}
	}
	t.Fatal("missing sample", name, pool)
}

type source struct {
	report poolstatus.Report
	err    error
}

func (s source) Observe(context.Context) (poolstatus.Report, error) { return s.report, s.err }
func TestObservationsAndCollisions(t *testing.T) {
	now := time.Unix(100, 0)
	e := fixture(t, func() time.Time { return now })
	// Unknown function fields are ignored by the v1 decoder, including collisions.
	r, err := poolstatus.DecodeJSON([]byte(`{"poolRef":{"namespace":"runtime","name":"a"},"observedGeneration":1,"reporterEpoch":1,"observationSeq":1,"desiredReplicas":1,"readyReplicas":1,"revisions":[],"readyCapacity":4,"draining":false,"conditions":[],"absenceVerified":false,"runtimeMode":"wasm","functionName":"pool-b","annotations":{"runtime_mode":"oci"}}`))
	if err != nil {
		t.Fatal(err)
	}
	if err = e.Observe(context.Background(), "wasm", source{r, nil}); err != nil {
		t.Fatal(err)
	}
	sample(t, e, "pool_capacity", "pool-b", 0)
	sample(t, e, "pool_last_successful_observation_timestamp_seconds", "pool-b", 0)
	b := poolstatus.Report{PoolRef: poolstatus.PoolRef{Namespace: "runtime", Name: "b"}, RuntimeMode: "oci", ReadyCapacity: 7, ReadyReplicas: 1}
	if err = e.Record("oci", b, nil); err != nil {
		t.Fatal(err)
	}
	sample(t, e, "pool_capacity", "pool-a", 4)
	if !strings.Contains(scrape(e), `pool_capacity{runtime_mode="wasm",profile="interactive",pool="pool-a"} 4`) {
		t.Fatal("record supplied label identity")
	}
	sample(t, e, "pool_capacity", "pool-b", 7)
	r.ReadyCapacity = 9
	now = time.Unix(200, 0)
	_ = e.Record("wasm", r, nil)
	sample(t, e, "pool_capacity", "pool-a", 9)
	sample(t, e, "pool_capacity", "pool-b", 7)
	sample(t, e, "pool_last_successful_observation_timestamp_seconds", "pool-a", 200)
	now = time.Unix(300, 0)
	if e.Record("wasm", r, errors.New("failed")) == nil {
		t.Fatal("missing error")
	}
	sample(t, e, "pool_last_successful_observation_timestamp_seconds", "pool-a", 200)
	sample(t, e, "pool_observation_failures_total", "pool-a", 1)
	sample(t, e, "pool_runtime_unavailable", "pool-a", 1)
	r.ReadyReplicas = 0
	_ = e.Record("wasm", r, nil)
	sample(t, e, "pool_runtime_unavailable", "pool-a", 1)
	sample(t, e, "pool_last_successful_observation_timestamp_seconds", "pool-a", 300)
	r.ReadyReplicas = 1
	_ = e.Record("wasm", r, nil)
	sample(t, e, "pool_runtime_unavailable", "pool-a", 0)
	_ = e.CleanupFailed("wasm", r.PoolRef)
	sample(t, e, "pool_cleanup_failures_total", "pool-a", 1)
	for _, ref := range []poolstatus.PoolRef{{}, {Namespace: "runtime", Name: "unknown"}} {
		wire, err := json.Marshal(struct {
			PoolRef      poolstatus.PoolRef `json:"poolRef"`
			RuntimeMode  string             `json:"runtimeMode"`
			FunctionName string             `json:"functionName"`
			Revision     string             `json:"revision"`
			Annotations  map[string]string  `json:"annotations"`
		}{ref, "wasm", "pool-a", "pool-a", map[string]string{"pool": "pool-a", "mode": "oci"}})
		if err != nil {
			t.Fatal(err)
		}
		var rejected poolstatus.Report
		if err := json.Unmarshal(wire, &rejected); err != nil {
			t.Fatal(err)
		}
		if e.Record("wasm", rejected, nil) == nil {
			t.Fatal("accepted unknown pool")
		}
	}
	if !strings.Contains(scrape(e), `controller_refused_records_total{runtime_mode="wasm",reason="unknown_value"} 2`) {
		t.Fatal(scrape(e))
	}
	if strings.Contains(scrape(e), `pool="unknown"`) {
		t.Fatal("allocated rejected series")
	}
}
func TestBounds(t *testing.T) {
	e := fixture(t, nil)
	for i := 0; i < 10000; i++ {
		wire := fmt.Sprintf(`{"poolRef":{"namespace":"runtime","name":"a"},"runtimeMode":"wasm","functionName":"function-%d","revision":"revision-%d","annotations":{"pool":"function-%d"}}`, i, i, i)
		var r poolstatus.Report
		if err := json.Unmarshal([]byte(wire), &r); err != nil {
			t.Fatal(err)
		}
		_ = e.Record("wasm", r, nil)
	}
	n := 0
	for _, line := range strings.Split(scrape(e), "\n") {
		if strings.Contains(line, `pool="`) {
			n++
		}
	}
	if n != 2*6 {
		t.Fatal(n)
	}
	for _, config := range [][]PoolConfig{{{ID: "bad\nlabel"}}, {{ID: "a"}, {ID: "b"}, {ID: "c"}}} {
		if _, err := New(config, 2, nil); err == nil {
			t.Fatal("invalid config accepted")
		}
	}
	if _, err := New(nil, 201, nil); err == nil {
		t.Fatal("catalogue bound exceeded")
	}
}
func TestListener(t *testing.T) {
	e := fixture(t, nil)
	s, l, err := Listen("", e)
	if s != nil || l != nil || err != nil {
		t.Fatal("default opened listener")
	}
	s, l, err = Listen("127.0.0.1:0", e)
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	client := &http.Client{Timeout: time.Second}
	response, err := client.Get("http://" + l.Addr().String() + "/metrics")
	if err != nil {
		t.Fatal(err)
	}
	defer response.Body.Close()
	body, err := io.ReadAll(response.Body)
	if err != nil || response.StatusCode != 200 {
		t.Fatal(err, response.StatusCode)
	}
	linePattern := regexp.MustCompile(`^[a-z_]+\{(?:[a-z_]+="[a-z0-9_-]+",)*[a-z_]+="[a-z0-9_-]+"\} [0-9.e+\-]+$`)
	for _, line := range strings.Split(strings.TrimSpace(string(body)), "\n") {
		if strings.HasPrefix(line, "# TYPE ") {
			continue
		}
		if !linePattern.MatchString(line) {
			t.Fatalf("invalid Prometheus sample: %s", line)
		}
	}
	// Exercise the configured server handler with httptest, and its actual listener.
	w := httptest.NewRecorder()
	s.Handler.ServeHTTP(w, httptest.NewRequest("GET", "/metrics", nil))
	if w.Code != 200 || !strings.Contains(w.Header().Get("Content-Type"), "version=0.0.4") || !strings.Contains(w.Body.String(), "# TYPE pool_capacity gauge\n") {
		t.Fatal(w)
	}
	if l.Addr() == nil {
		t.Fatal("missing address")
	}
}

func TestConfigurationAndRefusalIsolation(t *testing.T) {
	a := PoolConfig{"pool-a", "wasm", "interactive", poolstatus.PoolRef{Namespace: "runtime", Name: "a"}}
	for _, config := range [][]PoolConfig{{a, a}, {a, {"pool-b", "oci", "analysis", a.Ref}}, {a, {"pool-a", "oci", "analysis", poolstatus.PoolRef{Namespace: "runtime", Name: "b"}}}} {
		if _, err := New(config, 2, nil); err == nil {
			t.Fatal("duplicate accepted")
		}
	}
	e := fixture(t, nil)
	sample(t, e, "pool_runtime_unavailable", "pool-a", 1)
	sample(t, e, "pool_last_successful_observation_timestamp_seconds", "pool-a", 0)
	before := scrape(e)
	if e.Record("invalid", poolstatus.Report{}, nil) == nil {
		t.Fatal("invalid source mode accepted")
	}
	if before != scrape(e) {
		t.Fatal("invalid source changed samples")
	}
	if e.Record("oci", poolstatus.Report{PoolRef: a.Ref, RuntimeMode: "oci", ReadyCapacity: 99}, nil) == nil {
		t.Fatal("mismatched mode accepted")
	}
	sample(t, e, "pool_capacity", "pool-a", 0)
	if !strings.Contains(scrape(e), `controller_refused_records_total{runtime_mode="oci",reason="unknown_value"} 1`) {
		t.Fatal("untrusted record mode used for refusal")
	}
	descriptors := Registered()
	descriptors[0].Labels[0] = "function"
	if Registered()[0].Labels[0] != "runtime_mode" {
		t.Fatal("mutable registration")
	}
}
