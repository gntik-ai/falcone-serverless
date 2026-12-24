"""Fail closed on component metadata; never execute or adapt rejected imports.

Usage: python3 check_sample.py COMPONENT.wasm
Requires wasm-tools; uses the repository owner allowance, not caller policy.
"""
import hashlib
import json
from pathlib import Path
import subprocess
import sys

from component_metadata import inspect_wit

ROOT = Path(__file__).resolve().parents[3]


def main():
    component = Path(sys.argv[1])
    matrix = json.loads((ROOT / "docs/contracts/language-profile-matrix.json").read_text())
    allowance = matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"]
    wit = subprocess.check_output(["wasm-tools", "component", "wit", str(component)], text=True)
    data = component.read_bytes()
    result = inspect_wit(wit, allowance)
    result.update(componentDigest="sha256:" + hashlib.sha256(data).hexdigest(),
                  componentSize=len(data), evidenceKind="non-production-compatibility-only")
    print(json.dumps(result, indent=2))
    return 0 if result["compatible"] else 1


if __name__ == "__main__":
    sys.exit(main())
