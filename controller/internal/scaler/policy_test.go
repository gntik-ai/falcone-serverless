package scaler

import (
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"strconv"
	"strings"
	"testing"
	"time"
)

func TestPolicyValidate(t *testing.T) {
	valid := Policy{true, time.Second, time.Second, 1, time.Second, time.Second}
	for _, tc := range []struct {
		name string
		p    Policy
		bad  bool
	}{
		{"zero", Policy{}, false}, {"valid", valid, false},
		{"freshness", Policy{true, 0, time.Second, 1, time.Second, time.Second}, true},
		{"window", Policy{true, time.Second, 0, 1, time.Second, time.Second}, true},
		{"step", Policy{true, time.Second, time.Second, 0, time.Second, time.Second}, true},
		{"drain", Policy{true, time.Second, time.Second, 1, 0, time.Second}, true},
		{"commit", Policy{true, time.Second, time.Second, 1, time.Second, 0}, true},
		{"negative", Policy{true, -1, time.Second, 1, time.Second, time.Second}, true},
		{"overflow", Policy{true, time.Second, time.Second, 1, time.Duration(1<<63 - 1), 1}, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if (tc.p.Validate() != nil) != tc.bad {
				t.Fatal("unexpected validation")
			}
		})
	}
}

// Enforce direct imports and a narrow time API surface, rather than claiming
// that permitting the entire time package proves absence of file I/O.
// In particular LoadLocation (timezone file access), Now and timers are refused.
func TestProductionImportsAndTimeAPI(t *testing.T) {
	entries, err := os.ReadDir(".")
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		name := entry.Name()
		if !strings.HasSuffix(name, ".go") || strings.HasSuffix(name, "_test.go") {
			continue
		}
		f, err := parser.ParseFile(token.NewFileSet(), name, nil, 0)
		if err != nil {
			t.Fatal(err)
		}
		timeAlias := ""
		for _, imp := range f.Imports {
			path, err := strconv.Unquote(imp.Path.Value)
			if err != nil {
				t.Fatal(err)
			}
			if path != "time" && path != "errors" {
				t.Errorf("%s: forbidden import %s", name, path)
			}
			if imp.Name != nil {
				t.Errorf("%s: import aliases forbidden", name)
			}
			if path == "time" {
				timeAlias = "time"
			}
		}
		ast.Inspect(f, func(n ast.Node) bool {
			sel, ok := n.(*ast.SelectorExpr)
			if !ok {
				return true
			}
			id, ok := sel.X.(*ast.Ident)
			if !ok || id.Name != timeAlias {
				return true
			}
			if sel.Sel.Name != "Time" && sel.Sel.Name != "Duration" {
				t.Errorf("%s: forbidden time API %s", name, sel.Sel.Name)
			}
			return true
		})
	}
}
