package readiness

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
	"time"
)

const root = "../../.."

type capability struct {
	Story         string   `json:"story"`
	Name          string   `json:"name"`
	Status        string   `json:"status"`
	Evidence      []string `json:"evidence"`
	Qualification string   `json:"qualification,omitempty"`
}
type inventory struct {
	Capabilities []capability `json:"capabilities"`
}
type record struct {
	Date           string   `json:"date"`
	ClusterVersion string   `json:"cluster_version"`
	NamespaceMode  string   `json:"namespace_mode"`
	Namespace      string   `json:"namespace"`
	Stories        []string `json:"stories"`
	Result         string   `json:"result"`
	Evidence       []string `json:"evidence"`
}

func read(path string, value any) error {
	data, err := os.ReadFile(filepath.Join(root, path))
	if err != nil {
		return err
	}
	return json.Unmarshal(data, value)
}
func localFile(path string) error {
	if path == "" || filepath.IsAbs(path) || strings.Contains(path, "\\") || strings.HasPrefix(filepath.Clean(path), "..") {
		return fmt.Errorf("invalid repository evidence path %q", path)
	}
	info, err := os.Stat(filepath.Join(root, path))
	if err != nil {
		return err
	}
	if info.IsDir() {
		return fmt.Errorf("evidence is a directory: %s", path)
	}
	return nil
}
func validate(c capability) error {
	if c.Story == "" || c.Name == "" || len(c.Evidence) == 0 {
		return fmt.Errorf("missing story, name or evidence")
	}
	for _, path := range c.Evidence {
		if err := localFile(path); err != nil {
			return err
		}
	}
	switch c.Status {
	case "designed", "implemented":
		if c.Qualification != "" {
			return fmt.Errorf("qualification link requires qualified status")
		}
	case "qualified-on-live-cluster":
		if !strings.HasPrefix(c.Qualification, "docs/qualification/") {
			return fmt.Errorf("missing qualification record")
		}
		if err := localFile(c.Qualification); err != nil {
			return err
		}
		var r record
		if err := read(c.Qualification, &r); err != nil {
			return err
		}
		return validateRecord(r, c.Story)
	default:
		return fmt.Errorf("invalid readiness status %q", c.Status)
	}
	return nil
}
func row(c capability) string {
	links := make([]string, 0, len(c.Evidence))
	for _, path := range c.Evidence {
		links = append(links, fmt.Sprintf("[%s](../../%s)", path, path))
	}
	if c.Qualification != "" {
		links = append(links, fmt.Sprintf("[qualification](../../%s)", c.Qualification))
	}
	return fmt.Sprintf("| %s | %s | %s | %s |", c.Story, c.Name, c.Status, strings.Join(links, ", "))
}
func TestReadinessInventory(t *testing.T) {
	var source struct {
		Issues []struct {
			ID   string `json:"id"`
			Type string `json:"type"`
		} `json:"issues"`
	}
	if err := read("docs/backlog.json", &source); err != nil {
		t.Fatal(err)
	}
	expected := map[string]bool{}
	for _, issue := range source.Issues {
		if issue.Type == "story" {
			expected[issue.ID] = true
		}
	}
	var inv inventory
	if err := read("docs/readiness/readiness.yaml", &inv); err != nil {
		t.Fatal(err)
	}
	report, err := os.ReadFile(filepath.Join(root, "docs/readiness/report.md"))
	if err != nil {
		t.Fatal(err)
	}
	seen := map[string]bool{}
	for _, c := range inv.Capabilities {
		if !expected[c.Story] || seen[c.Story] {
			t.Fatalf("unknown or duplicate story %s", c.Story)
		}
		seen[c.Story] = true
		if err := validate(c); err != nil {
			t.Fatalf("%s: %v", c.Story, err)
		}
		if strings.Count(string(report), row(c)+"\n") != 1 {
			t.Fatalf("report drift for %s", c.Story)
		}
	}
	for id := range expected {
		if !seen[id] {
			t.Errorf("missing story %s", id)
		}
	}
	if strings.Count(string(report), "\n| ") != len(inv.Capabilities)+2 {
		t.Fatal("unexpected report rows")
	}
}
func TestRejectUnsupportedClaims(t *testing.T) {
	valid := capability{Story: "RUN-01", Name: "Execution", Status: "designed", Evidence: []string{"docs/falcone-serverless-design.md"}}
	if err := validate(valid); err != nil {
		t.Fatal(err)
	}
	for _, status := range []string{"qualified", "qualified-on-live-cluster", "unknown"} {
		c := valid
		c.Status = status
		if validate(c) == nil {
			t.Errorf("accepted %s without record", status)
		}
	}
	c := valid
	c.Story = ""
	if validate(c) == nil {
		t.Fatal("accepted missing story")
	}
	c = valid
	c.Status = "qualified-on-live-cluster"
	c.Qualification = "docs/qualification/was-01/README.md"
	if validate(c) == nil {
		t.Fatal("accepted harness documentation as live record")
	}
}

func validateRecord(r record, story string) error {
	if _, err := time.Parse("2006-01-02", r.Date); err != nil {
		return err
	}
	if !regexp.MustCompile(`^v[0-9]+\.[0-9]+\.[0-9]+([+-][A-Za-z0-9.+-]+)?$`).MatchString(r.ClusterVersion) || r.Result != "passed" || len(r.Evidence) == 0 {
		return fmt.Errorf("incomplete live qualification")
	}
	if r.NamespaceMode != "create" && r.NamespaceMode != "shared" {
		return fmt.Errorf("invalid namespace mode")
	}
	if !strings.HasPrefix(r.Namespace, "fs-test-") && r.NamespaceMode == "create" || r.Namespace == "" {
		return fmt.Errorf("invalid qualification namespace")
	}
	found := false
	for _, covered := range r.Stories {
		found = found || covered == story
	}
	if !found {
		return fmt.Errorf("qualification does not cover %s", story)
	}
	for _, path := range r.Evidence {
		if err := localFile(path); err != nil {
			return err
		}
	}
	return nil
}

func TestQualificationMetadata(t *testing.T) {
	good := record{Date: "2026-12-12", ClusterVersion: "v1.36.4+k3s1", NamespaceMode: "create", Namespace: "fs-test-example", Stories: []string{"RUN-01"}, Result: "passed", Evidence: []string{"worker/tests/cluster_guest_execute.rs"}}
	if err := validateRecord(good, "RUN-01"); err != nil {
		t.Fatal(err)
	}
	mutations := map[string]func(*record){
		"date":            func(r *record) { r.Date = "" },
		"version":         func(r *record) { r.ClusterVersion = "k3s" },
		"mode":            func(r *record) { r.NamespaceMode = "" },
		"namespace":       func(r *record) { r.Namespace = "default" },
		"story":           func(r *record) { r.Stories = nil },
		"wrong story":     func(r *record) { r.Stories = []string{"RUN-02"} },
		"failed":          func(r *record) { r.Result = "failed" },
		"results":         func(r *record) { r.Evidence = nil },
		"missing results": func(r *record) { r.Evidence = []string{"docs/qualification/not-present.json"} },
	}
	for name, mutate := range mutations {
		t.Run(name, func(t *testing.T) {
			r := good
			mutate(&r)
			if validateRecord(r, "RUN-01") == nil {
				t.Fatal("accepted incomplete record")
			}
		})
	}
	good.NamespaceMode = "shared"
	good.Namespace = "qualification-shared"
	if err := validateRecord(good, "RUN-01"); err != nil {
		t.Fatal(err)
	}
}
