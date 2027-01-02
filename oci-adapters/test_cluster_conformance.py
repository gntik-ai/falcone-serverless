import importlib.util
from pathlib import Path
import unittest
import json
import tempfile
from types import SimpleNamespace
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("conformance", Path(__file__).with_name("cluster_conformance.py"))
conformance = importlib.util.module_from_spec(spec)
spec.loader.exec_module(conformance)


class HarnessTests(unittest.TestCase):
    def test_pods_are_restricted_and_run_process_tester(self):
        for language in ("java", "dotnet", "python", "node"):
            pod = conformance.pod("in-falcone-staging", "own-run", language, "mirror/image@sha256:" + "a" * 64)
            self.assertEqual(pod["metadata"]["labels"], {"falcone.test/run": "own-run"})
            spec = pod["spec"]
            self.assertFalse(spec["automountServiceAccountToken"])
            self.assertTrue(spec["securityContext"]["runAsNonRoot"])
            self.assertEqual(spec["securityContext"]["seccompProfile"]["type"], "RuntimeDefault")
            container = spec["containers"][0]
            self.assertEqual(container["command"][:3], ["/conformance", "process", "--"])
            if language == "python":
                self.assertEqual(container["command"][3:], ["/usr/local/bin/python3", "-B", "/app/adapter.py", "/app/example.py"])
            if language == "node":
                self.assertEqual(container["command"][3:], ["/usr/local/bin/node", "/app/adapter.mjs", "/app/example.mjs"])
            self.assertTrue(container["securityContext"]["readOnlyRootFilesystem"])
            self.assertFalse(container["securityContext"]["allowPrivilegeEscalation"])
            self.assertEqual(container["securityContext"]["capabilities"]["drop"], ["ALL"])
            self.assertEqual(container["volumeMounts"], [{"name": "tmp", "mountPath": "/tmp"}])

    def test_cleanup_refuses_unowned_pod(self):
        class Result:
            stdout = '{"metadata":{"labels":{"falcone.test/run":"someone-else"}}}'
        with patch.object(conformance, "kubectl", return_value=Result()) as command:
            with self.assertRaisesRegex(RuntimeError, "unowned"):
                conformance.owned_delete("pod", "test", "in-falcone-staging", "our-run")
            self.assertEqual(command.call_count, 1)

    def test_create_denial_precedes_every_mutation(self):
        env = {"FS_OCI_ADAPTER_CONFORMANCE": "1", "FS_TEST_CLUSTER": "1",
               "OCI_PYTHON_QUALIFICATION_IMAGE": "mirror/python@sha256:" + "c" * 64,
               "OCI_NODE_QUALIFICATION_IMAGE": "mirror/node@sha256:" + "d" * 64,
               "OCI_ARTIFACT_ID": "test", "FS_TEST_NAMESPACE_MODE": "create",
               "OCI_JAVA_QUALIFICATION_IMAGE": "mirror/java@sha256:" + "a" * 64,
               "OCI_DOTNET_QUALIFICATION_IMAGE": "mirror/dotnet@sha256:" + "b" * 64}
        with patch.dict(conformance.os.environ, env, clear=True), patch.object(
                conformance, "kubectl", return_value=SimpleNamespace(returncode=1, stdout="no")) as command:
            with self.assertRaisesRegex(RuntimeError, "FS_TEST_NAMESPACE_MODE=shared"):
                conformance.main()
            self.assertEqual(command.call_count, 1)
            self.assertEqual(command.call_args.args[:2], ("auth", "can-i"))

    def test_shared_failure_cleans_only_owned_pod_and_hashes_report(self):
        manifests = {}
        commands = []

        def command(*args, data=None, **kwargs):
            commands.append(args)
            if args[:2] == ("get", "namespace"):
                return SimpleNamespace(stdout="namespace/in-falcone-staging")
            self.assertEqual(args[:2], ("-n", "in-falcone-staging"))
            verb = args[2]
            if verb == "create":
                manifest = json.loads(data)
                manifests[manifest["metadata"]["name"]] = manifest
                return SimpleNamespace(stdout="created")
            if verb == "get":
                observed = dict(manifests[args[4]])
                observed["status"] = {"phase": "Failed"}
                return SimpleNamespace(stdout=json.dumps(observed))
            if verb == "logs":
                return SimpleNamespace(stdout="OCI-V1-HEALTHZ: failed\n")
            self.assertEqual(verb, "delete")
            self.assertEqual(args[3], "pod")
            self.assertIn(args[4], manifests)
            return SimpleNamespace(stdout="deleted")

        with tempfile.TemporaryDirectory() as output:
            env = {"FS_OCI_ADAPTER_CONFORMANCE": "1", "FS_TEST_CLUSTER": "1",
                   "FS_TEST_NAMESPACE_MODE": "shared", "FS_TEST_NAMESPACE": "in-falcone-staging",
                   "OCI_PYTHON_QUALIFICATION_IMAGE": "mirror/python@sha256:" + "c" * 64,
                   "OCI_NODE_QUALIFICATION_IMAGE": "mirror/node@sha256:" + "d" * 64,
                   "OCI_ARTIFACT_ID": "test", "OCI_REPORT_DIR": output,
                   "OCI_JAVA_QUALIFICATION_IMAGE": "mirror/java@sha256:" + "a" * 64,
                   "OCI_DOTNET_QUALIFICATION_IMAGE": "mirror/dotnet@sha256:" + "b" * 64}
            with patch.dict(conformance.os.environ, env, clear=True), patch.object(conformance, "kubectl", side_effect=command):
                with self.assertRaisesRegex(RuntimeError, "conformance failed"):
                    conformance.main()
            self.assertEqual(sum("delete" in cmd for cmd in commands), 1)
            reports = list(Path(output).glob("*/java.report"))
            self.assertEqual(len(reports), 1)
            digest = conformance.hashlib.sha256(reports[0].read_bytes()).hexdigest()
            self.assertEqual(reports[0].with_suffix(".report.sha256").read_text().strip(), digest)

    def test_gate_skips_before_cluster_access(self):
        with patch.dict(conformance.os.environ, {}, clear=True), patch.object(conformance, "kubectl") as command:
            conformance.main()
            command.assert_not_called()


if __name__ == "__main__":
    unittest.main()
