#!/usr/bin/env python3
"""Operator-only process conformance in owned, restricted shared-cluster pods."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import time
import uuid

LABEL = "falcone.test/run"


def kubectl(*args, data=None, check=True):
    result = subprocess.run(["kubectl", *args], input=data, text=True,
                            capture_output=True, timeout=60)
    if check and result.returncode:
        raise RuntimeError(f"kubectl {args[0]} failed: {result.stderr.strip()}")
    return result


def pod(namespace, run, language, image):
    commands = {
        "java": ["/opt/java/openjdk/bin/java", "-XX:-UsePerfData", "-cp", "/app", "Example"],
        "dotnet": ["/usr/share/dotnet/dotnet", "/app/Adapter.dll"],
        "python": ["/usr/local/bin/python3", "-B", "/app/adapter.py", "/app/example.py"],
        "node": ["/usr/local/bin/node", "/app/adapter.mjs", "/app/example.mjs"],
    }
    command = commands[language]
    return {
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": f"oci-{language}-{run}", "namespace": namespace,
                     "labels": {LABEL: run}},
        "spec": {
            "restartPolicy": "Never", "automountServiceAccountToken": False,
            "activeDeadlineSeconds": 120,
            "securityContext": {"runAsNonRoot": True, "runAsUser": 100001,
                                "runAsGroup": 100001, "fsGroup": 100001,
                                "seccompProfile": {"type": "RuntimeDefault"}},
            "containers": [{
                "name": "conformance", "image": image, "imagePullPolicy": "Always",
                "command": ["/conformance", "process", "--", *command],
                "env": [{"name": "PORT", "value": "18080"},
                        {"name": "TMPDIR", "value": "/tmp"}],
                "securityContext": {"allowPrivilegeEscalation": False,
                                    "readOnlyRootFilesystem": True,
                                    "capabilities": {"drop": ["ALL"]}},
                "resources": {"requests": {"cpu": "100m", "memory": "128Mi"},
                              "limits": {"cpu": "2", "memory": "1Gi"}},
                "volumeMounts": [{"name": "tmp", "mountPath": "/tmp"}]
            }],
            "volumes": [{"name": "tmp", "emptyDir": {"medium": "Memory", "sizeLimit": "128Mi"}}]
        }
    }


def owned_delete(kind, name, namespace, run):
    args = ["-n", namespace] if namespace else []
    result = kubectl(*args, "get", kind, name, "-o", "json", "--ignore-not-found")
    if result.stdout.strip():
        obj = json.loads(result.stdout)
        if obj["metadata"].get("labels", {}).get(LABEL) != run:
            raise RuntimeError(f"refusing cleanup of unowned {kind}/{name}")
        kubectl(*args, "delete", kind, name, "--wait=true", "--timeout=30s")


def main():
    if os.environ.get("FS_OCI_ADAPTER_CONFORMANCE") != "1" or not os.environ.get("FS_TEST_CLUSTER"):
        print("SKIP: FS_OCI_ADAPTER_CONFORMANCE=1 and FS_TEST_CLUSTER required")
        return
    images = {language: os.environ[f"OCI_{language.upper()}_QUALIFICATION_IMAGE"]
              for language in os.environ.get("OCI_LANGUAGES", "java dotnet python node").split()}
    for image in images.values():
        if not re.fullmatch(r"[^\s@]+@sha256:[0-9a-f]{64}", image):
            raise ValueError("qualification images must use registry digests")
    artifact = os.environ["OCI_ARTIFACT_ID"]
    mode = os.environ.get("FS_TEST_NAMESPACE_MODE", "create")
    run = uuid.uuid4().hex[:16]
    if mode == "create":
        namespace = f"fs-test-oci-{run}"
        allowed = kubectl("auth", "can-i", "create", "namespaces", check=False)
        if allowed.returncode or allowed.stdout.strip() != "yes":
            raise RuntimeError("namespace creation denied; set FS_TEST_NAMESPACE_MODE=shared and FS_TEST_NAMESPACE=in-falcone-staging; no mutation performed")
    elif mode == "shared":
        namespace = os.environ["FS_TEST_NAMESPACE"]
        if namespace != "in-falcone-staging" and not re.fullmatch(r"fs-test-[a-z0-9-]+", namespace):
            raise ValueError("shared namespace must be in-falcone-staging or a dedicated fs-test-* namespace")
        kubectl("get", "namespace", namespace, "-o", "name")
    else:
        raise ValueError("FS_TEST_NAMESPACE_MODE must be create or shared")
    out = Path(os.environ.get("OCI_REPORT_DIR", "oci-adapters/reports")) / run
    out.mkdir(parents=True)
    created_namespace = False
    created_pods = []
    try:
        if mode == "create":
            manifest = {"apiVersion": "v1", "kind": "Namespace",
                        "metadata": {"name": namespace, "labels": {LABEL: run,
                         "pod-security.kubernetes.io/enforce": "restricted"}}}
            # Track attempted creates too: a transport timeout may follow a successful create.
            created_namespace = True
            kubectl("create", "-f", "-", data=json.dumps(manifest))
        for language, image in images.items():
            manifest = pod(namespace, run, language, image)
            name = manifest["metadata"]["name"]
            created_pods.append(name)
            kubectl("-n", namespace, "create", "-f", "-", data=json.dumps(manifest))
            deadline = time.monotonic() + 180
            while True:
                observed = json.loads(kubectl("-n", namespace, "get", "pod", name, "-o", "json").stdout)
                if observed["metadata"].get("labels", {}).get(LABEL) != run:
                    raise RuntimeError("pod ownership changed")
                if observed.get("status", {}).get("phase") in ("Succeeded", "Failed"):
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError(f"{language}: pod did not finish in 180 seconds")
                time.sleep(1)
            report = kubectl("-n", namespace, "logs", name, "-c", "conformance").stdout.encode()
            (out / f"{language}.report").write_bytes(report)
            digest = hashlib.sha256(report).hexdigest()
            (out / f"{language}.report.sha256").write_text(digest + "\n")
            evidence = {"artifact_id": artifact, "qualification_image": image,
                        "image_id": observed.get("status", {}).get("containerStatuses", [{}])[0].get("imageID"),
                        "report_sha256": digest, "namespace": namespace, "run": run}
            (out / f"{language}.evidence.json").write_text(json.dumps(evidence, indent=2) + "\n")
            if observed["status"]["phase"] != "Succeeded":
                raise RuntimeError(f"{language}: conformance failed; see {out}")
            print(f"{language}: PASS report sha256:{digest}")
    finally:
        # Attempt every cleanup even when one deletion fails.
        errors = []
        for name in created_pods:
            try:
                owned_delete("pod", name, namespace, run)
            except Exception as error:
                errors.append(str(error))
        if created_namespace:
            try:
                owned_delete("namespace", namespace, None, run)
            except Exception as error:
                errors.append(str(error))
        if errors:
            raise RuntimeError("cleanup failed: " + "; ".join(errors))


if __name__ == "__main__":
    main()
