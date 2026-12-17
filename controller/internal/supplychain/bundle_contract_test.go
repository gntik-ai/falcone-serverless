package supplychain_test

import (
	"crypto/ed25519"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"os"
	"strings"
	"testing"
)

// Contract oracle only: #119 owns production verification and all write gates.
func verifyBundle(repository, digest string, key ed25519.PublicKey, bundle map[string]string) bool {
	if len(key) != ed25519.PublicKeySize || len(bundle) != 4 || bundle["format"] != "falcone-image-signature/v1" || bundle["repository"] != repository || bundle["digest"] != digest {
		return false
	}
	sig, err := base64.StdEncoding.Strict().DecodeString(bundle["signature"])
	if err != nil {
		return false
	}
	payload := "falcone-image-signature/v1\n" + repository + "\n" + digest + "\n"
	return ed25519.Verify(key, []byte(payload), sig)
}

func TestOfflineBundleVectors(t *testing.T) {
	// Synthetic public test seed, generated in memory; no key is persisted.
	key := ed25519.NewKeyFromSeed(make([]byte, ed25519.SeedSize))
	public := key.Public().(ed25519.PublicKey)
	repository, digest := "docker.io/fs-test/worker", "sha256:"+strings.Repeat("2", 64)
	payload := "falcone-image-signature/v1\n" + repository + "\n" + digest + "\n"
	bundle := map[string]string{"format": "falcone-image-signature/v1", "repository": repository, "digest": digest, "signature": base64.StdEncoding.EncodeToString(ed25519.Sign(key, []byte(payload)))}
	data, err := os.ReadFile("../../../docs/supply-chain/synthetic-bundle.v1.json")
	if err != nil {
		t.Fatal(err)
	}
	var pinned map[string]string
	if err := json.Unmarshal(data, &pinned); err != nil {
		t.Fatal(err)
	}
	if pinned["signature"] != bundle["signature"] {
		t.Fatal("signature vector drift")
	}
	bundle = pinned

	if !verifyBundle(repository, digest, public, bundle) {
		t.Fatal("valid signature rejected")
	}
	if verifyBundle(repository, "sha256:"+strings.Repeat("b", 64), public, bundle) {
		t.Fatal("wrong digest accepted")
	}
	if verifyBundle(repository, digest, nil, bundle) || verifyBundle(repository, digest, public, nil) {
		t.Fatal("missing input accepted")
	}
	otherSeed := make([]byte, ed25519.SeedSize)
	otherSeed[0] = 1
	other := ed25519.NewKeyFromSeed(otherSeed).Public().(ed25519.PublicKey)
	if verifyBundle(repository, digest, other, bundle) {
		t.Fatal("wrong key accepted")
	}
	bundle["signature"] = strings.Repeat("A", 86) + "=="
	if verifyBundle(repository, digest, public, bundle) {
		t.Fatal("tampering accepted")
	}
}

func TestVerificationContractPins(t *testing.T) {
	data, err := os.ReadFile("../../../docs/supply-chain/verification-pins.json")
	if err != nil {
		t.Fatal(err)
	}
	var pins map[string]string
	if err := json.Unmarshal(data, &pins); err != nil {
		t.Fatal(err)
	}
	if len(pins) != 4 {
		t.Fatal("missing pins")
	}
	for path, want := range pins {
		data, err := os.ReadFile("../../../" + path)
		if err != nil {
			t.Fatal(err)
		}
		sum := sha256.Sum256(data)
		if hex.EncodeToString(sum[:]) != want {
			t.Fatalf("pin changed: %s", path)
		}
	}
}
