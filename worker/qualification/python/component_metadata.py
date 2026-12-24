"""Shared, fail-closed component WIT metadata inspection (no guest execution)."""
import re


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

