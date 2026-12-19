"""Fail closed on component metadata; never execute or adapt rejected imports.

Usage: python3 check_sample.py COMPONENT.wasm
Requires wasm-tools; uses the repository owner allowance, not caller policy.
"""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]


def inspect_wit(wit, allowance):
    def declarations(kind):
        # wasm-tools prints root declarations at exactly two spaces. A colon
        # followed by a space separates inline functions/interfaces; package
        # names use a colon without a space. Keep unknown declarations to reject.
        lines = re.findall(r"^  " + kind + r" (.+)$", wit, re.MULTILINE)
        return [line.rstrip(";").split(": ", 1)[0] for line in lines]

    imports = declarations("import")
    exports = declarations("export")
    expected_export = allowance["entryPoint"].split("#")[0]
    unexpected = sorted(set(imports) - set(allowance["imports"]))
    errors = []
    if unexpected:
        errors.append("unsupported imports: " + ", ".join(unexpected))
    if exports != [expected_export]:
        errors.append("unsupported exports: " + ", ".join(exports))
    return {"imports": imports, "exports": exports, "errors": errors,
            "compatible": not errors}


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
