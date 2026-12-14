// Package writer is the guarded pool Kubernetes mutation boundary. Singleton
// controller Leases retain the fixed-name, duty-specific leader client boundary;
// they are not tenant pool objects and cannot be submitted here.
package writer

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strings"
	"time"

	"github.com/gntik-ai/falcone-serverless/controller/internal/bindings"
	"github.com/gntik-ai/falcone-serverless/controller/internal/leader"
)

// ErrConflict means the object changed or an apply field is owned by another writer.
// Callers should re-reconcile after the bounded fresh-read retries are exhausted.
var ErrConflict = errors.New("Kubernetes write conflict")

// Writer keeps the transport private: every mutation rechecks the binding.
type Writer struct {
	bindings *bindings.Set
	base     string
	client   http.Client
	token    leader.TokenProvider
}

// New uses the controller's authenticated Kubernetes transport and rotating token.
func New(set *bindings.Set, base string, client *http.Client, token leader.TokenProvider) (*Writer, error) {
	u, err := url.Parse(base)
	if err != nil || u.Host == "" || (u.Scheme != "https" && u.Scheme != "http") || u.User != nil || u.RawQuery != "" || u.Fragment != "" || (u.Path != "" && u.Path != "/") || client == nil || token == nil {
		return nil, errors.New("invalid Kubernetes client configuration")
	}
	c := *client
	c.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	return &Writer{set, strings.TrimRight(base, "/"), c, token}, nil
}

// Write derives scope and ownership exclusively from the verified desired pool.
// spec is a trusted controller-rendered resource spec, never a tenant manifest.
// Update uses server-side apply without replicas, preserving the scaler's field.
// Conflicts repeat the binding check and ownership read; stale preconditions are
// never replayed. Persistent conflicts are returned for a later reconciliation.
func (w *Writer) Write(ctx context.Context, op bindings.Operation, kind string, pool bindings.DesiredPool, spec map[string]any) error {
	for attempt := 0; attempt < 3; attempt++ {
		if err := ctx.Err(); err != nil {
			return err
		}
		err := w.bindings.Guard(ctx, guarded{w, spec, pool.Labels["falcone.test/run"]}, op, kind, pool)
		if !errors.Is(err, ErrConflict) {
			return err
		}
	}
	return ErrConflict
}

type guarded struct {
	w    *Writer
	spec map[string]any
	run  string
}

func (g guarded) Write(ctx context.Context, target bindings.Write) error {
	w, id := g.w, target.Identity
	prefix, resource, version := "/api/v1", "services", "v1"
	if target.Kind == "Deployment" {
		prefix, resource, version = "/apis/apps/v1", "deployments", "apps/v1"
	}
	path := prefix + "/namespaces/" + id.Namespace + "/" + resource
	spec := make(map[string]any, len(g.spec))
	for k, v := range g.spec {
		spec[k] = v
	}
	if target.Kind == "Deployment" {
		delete(spec, "replicas")
	}
	labels := id.Labels()
	if g.run != "" {
		labels["falcone.test/run"] = g.run
	}
	meta := map[string]any{"name": id.Name, "namespace": id.Namespace, "annotations": id.Annotations(), "labels": labels}
	body := map[string]any{"apiVersion": version, "kind": target.Kind, "metadata": meta, "spec": spec}
	method, content := http.MethodPost, "application/json"
	switch target.Operation {
	case bindings.Update:
		method, content = http.MethodPatch, "application/apply-patch+yaml"
		path += "/" + id.Name + "?fieldManager=falcone-pool-controller"
	case bindings.Delete:
		method = http.MethodDelete
		path += "/" + id.Name
		body = map[string]any{"apiVersion": "v1", "kind": "DeleteOptions"}
	}
	// Read ownership immediately before mutation; never adopt an existing object.
	tokenRead, tokenErr := w.token()
	if tokenErr != nil || strings.TrimSpace(tokenRead) == "" {
		return leader.ErrToken
	}
	readCtx, readCancel := context.WithTimeout(ctx, 10*time.Second)
	defer readCancel()
	read, _ := http.NewRequestWithContext(readCtx, http.MethodGet, w.base+prefix+"/namespaces/"+id.Namespace+"/"+resource+"/"+id.Name, nil)
	read.Header.Set("Authorization", "Bearer "+tokenRead)
	observed, readErr := w.client.Do(read)
	if readErr != nil {
		return errors.New("ownership observation failed")
	}
	var existing struct {
		Metadata struct {
			UID             string
			ResourceVersion string
			Annotations     map[string]string
			Labels          map[string]string
		}
	}
	if observed.StatusCode == http.StatusOK {
		decodeErr := json.NewDecoder(io.LimitReader(observed.Body, 1<<20)).Decode(&existing)
		observed.Body.Close()
		if decodeErr != nil || existing.Metadata.UID == "" || existing.Metadata.ResourceVersion == "" || existing.Metadata.Annotations["falcone.ai/owner"] != id.Owner || existing.Metadata.Annotations["falcone.ai/ownership-version"] != "1" {
			return errors.New("ownership mismatch")
		}
		for key, value := range id.Labels() {
			if existing.Metadata.Labels[key] != value {
				return errors.New("ownership mismatch")
			}
		}
		if target.Operation == bindings.Create {
			return errors.New("resource already exists")
		}
		if target.Operation == bindings.Delete {
			body["preconditions"] = map[string]string{"uid": existing.Metadata.UID, "resourceVersion": existing.Metadata.ResourceVersion}
		} else {
			meta["resourceVersion"] = existing.Metadata.ResourceVersion
			meta["uid"] = existing.Metadata.UID
		}
	} else {
		observed.Body.Close()
		if observed.StatusCode != http.StatusNotFound || target.Operation != bindings.Create {
			return errors.New("resource absence not verified")
		}
	}
	data, err := json.Marshal(body)
	if err != nil {
		return errors.New("invalid resource spec")
	}
	ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, method, w.base+path, bytes.NewReader(data))
	if err != nil {
		return errors.New("invalid request")
	}
	token, err := w.token()
	if err != nil || strings.TrimSpace(token) == "" {
		return leader.ErrToken
	}
	req.Header.Set("Authorization", "Bearer "+token)
	req.Header.Set("Content-Type", content)
	resp, err := w.client.Do(req)
	if err != nil {
		return errors.New("Kubernetes write failed")
	}
	defer resp.Body.Close()
	_, _ = io.Copy(io.Discard, io.LimitReader(resp.Body, 1<<20))
	if resp.StatusCode == http.StatusConflict {
		return ErrConflict
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return fmt.Errorf("Kubernetes write returned HTTP %d", resp.StatusCode)
	}
	return nil
}
