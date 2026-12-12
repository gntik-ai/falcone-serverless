// Package bindings verifies operator-owned ctr-namespace-bindings v1 snapshots.
// Callers must supply authenticated tenant identity and trusted profile metadata.
// It implements Wasm pool placement only; OCI rendering and reconcile wiring are
// separate tasks. Labels never authorize a write.
package bindings

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"regexp"
)

var ErrUnavailable = errors.New("namespace binding unavailable")
var namespacePattern = regexp.MustCompile(`^[a-z0-9]([-a-z0-9]*[a-z0-9])?$`)

type pool struct {
	Profile   *string `json:"profile"`
	Namespace *string `json:"namespace"`
}
type tenant struct {
	ID    *string `json:"tenant_id"`
	Pools *[]pool `json:"pools"`
	OCI   *string `json:"oci_namespace,omitempty"`
}
type snapshot struct {
	Version int       `json:"schema_version"`
	Tenants *[]tenant `json:"tenants"`
}

// Set is an immutable validated snapshot. Its zero value refuses every pool.
type Set struct {
	pools map[[2]string]string
	oci   map[string]string
}

// Load validates the entire snapshot before exposing any mapping. The input must
// come from the operator-owned namespaceBindingsPath, never tenant input.
func Load(data []byte) (*Set, error) {
	if err := checkJSON(data); err != nil {
		return nil, errors.New("invalid namespace bindings JSON")
	}
	var raw snapshot
	dec := json.NewDecoder(bytes.NewReader(data))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&raw); err != nil {
		return nil, errors.New("invalid namespace bindings snapshot")
	}
	if _, err := dec.Token(); !errors.Is(err, io.EOF) {
		return nil, errors.New("trailing namespace bindings data")
	}
	if raw.Version != 1 || raw.Tenants == nil {
		return nil, errors.New("namespace bindings v1 requires tenants")
	}
	s := &Set{pools: make(map[[2]string]string), oci: make(map[string]string)}
	tenants := map[string]bool{}
	owners := map[string]string{}
	claim := func(ns, id string) bool {
		if len(ns) > 63 || !namespacePattern.MatchString(ns) {
			return false
		}
		if owner, ok := owners[ns]; ok && owner != id {
			return false
		}
		owners[ns] = id
		return true
	}
	for _, t := range *raw.Tenants {
		if t.ID == nil || *t.ID == "" || t.Pools == nil || tenants[*t.ID] {
			return nil, errors.New("invalid or duplicate tenant binding")
		}
		tenants[*t.ID] = true
		if t.OCI != nil && !claim(*t.OCI, *t.ID) {
			return nil, errors.New("invalid or conflicting OCI namespace")
		}
		if t.OCI != nil {
			s.oci[*t.ID] = *t.OCI
		}
		for _, p := range *t.Pools {
			if p.Profile == nil || *p.Profile == "" || p.Namespace == nil {
				return nil, errors.New("incomplete pool binding")
			}
			key := [2]string{*t.ID, *p.Profile}
			if _, ok := s.pools[key]; ok {
				return nil, errors.New("duplicate profile binding")
			}
			if !claim(*p.Namespace, *t.ID) {
				return nil, errors.New("invalid or conflicting pool namespace")
			}
			s.pools[key] = *p.Namespace
		}
	}
	return s, nil
}

// DesiredPool contains authoritative desired-state claims. FunctionName and
// Labels are informational; neither affects identity or authorization.
type DesiredPool struct {
	TenantID, Profile, Namespace, FunctionName string
	Generation                                 int64
	Labels                                     map[string]string
}

// Verify rechecks the exact tenant/profile/namespace tuple without fallback.
func (s *Set) Verify(p DesiredPool) (Identity, error) {
	if s == nil || p.Generation < 0 {
		return Identity{}, ErrUnavailable
	}
	ns, ok := s.pools[[2]string{p.TenantID, p.Profile}]
	if !ok || ns != p.Namespace {
		return Identity{}, ErrUnavailable
	}
	return identity(p), nil
}

// OCINamespace resolves only an operator-owned, validated tenant binding.
func (s *Set) OCINamespace(tenantID string) string {
	if s == nil {
		return ""
	}
	return s.oci[tenantID]
}
