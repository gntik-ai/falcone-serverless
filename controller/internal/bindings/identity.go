package bindings

import (
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"strconv"
)

// Identity is derived only after binding verification. Full owner annotations
// must also be compared on existing objects: a hash match alone permits no adoption.
// Names implement ctr-resource-ownership v1 (at most 53 DNS label characters).
type Identity struct {
	Namespace, Name, PoolID, Owner string
	generation                     int64
	revision                       string
	tenantHash                     string
}

func digest(parts ...string) string {
	h := sha256.New()
	for _, p := range parts {
		_ = binary.Write(h, binary.BigEndian, uint32(len(p)))
		_, _ = h.Write([]byte(p))
	}
	return hex.EncodeToString(h.Sum(nil))[:40]
}
func identity(p DesiredPool) Identity {
	owner, _ := json.Marshal([]string{p.TenantID, p.Profile})
	id := digest(p.TenantID, p.Profile)
	return Identity{Namespace: p.Namespace, Name: "falcone-pool-" + id, PoolID: id, Owner: string(owner), generation: p.Generation, tenantHash: digest(p.TenantID)}
}

// Annotations returns a fresh ownership map, safe for the caller to modify.
func (i Identity) Annotations() map[string]string {
	return map[string]string{"falcone.ai/owner": i.Owner, "falcone.ai/ownership-version": "1", "falcone.ai/desired-state-generation": strconv.FormatInt(i.generation, 10)}
}

// Labels returns informational metadata and Service selector values.
func (i Identity) Labels() map[string]string {
	labels := map[string]string{"falcone.ai/owner": "pool-controller", "falcone.ai/tenant": i.tenantHash, "falcone.ai/pool": i.PoolID, "falcone.ai/runtime-mode": "wasm"}
	if i.revision != "" {
		labels["falcone.ai/runtime-mode"] = "oci"
		labels["falcone.ai/revision"] = digest(i.revision)
	}
	return labels
}
