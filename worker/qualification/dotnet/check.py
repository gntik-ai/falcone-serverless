"""Conservative qualification preflight, never a general C# security analyser.

Only the checked-in example is eligible; arbitrary tenant sources are not admitted.
Diagnostics contain construct and location, never source text or tenant data.
"""
import pathlib
import sys
import tomllib
import xml.etree.ElementTree as ET

ROOT = pathlib.Path(__file__).resolve().parents[2] / 'qualification/profiles/dotnet'
PINS = tomllib.loads(pathlib.Path(__file__).with_name('versions.toml').read_text())


def diagnostics(path, text):
    rules = [
        ('DllImport', 'WASM-NATIVE-LIBRARY'),
        ('LibraryImport', 'WASM-NATIVE-LIBRARY'),
        ('Process.Start', 'WASM-PROCESS-SPAWN'),
        ('System.Reflection.Emit', 'WASM-UNSUPPORTED-API'),
        ('System.Net.Sockets', 'WASM-UNSUPPORTED-API'),
    ]
    found = []
    for number, line in enumerate(text.splitlines(), 1):
        for construct, code in rules:
            if construct in line:
                found.append((code, path, number, construct))
    if 'PackageReference' in text:
        try:
            tree = ET.fromstring('<root>' + text + '</root>')
            packages = list(tree.iter('PackageReference'))
            for package in packages:
                if not any(p['archive'].endswith('.nupkg') and
                           package.get('Include') == p['name'] and
                           package.get('Version') == p['version'] for p in PINS.values()):
                    found.append(('WASM-PACKAGE-NOT-IN-CATALOGUE', path, 1, 'PackageReference'))
        except ET.ParseError:
            found.append(('WASM-PACKAGE-NOT-IN-CATALOGUE', path, 1, 'invalid package declaration'))
    return found


def check():
    manifest = tomllib.loads((ROOT / 'manifest.toml').read_text())
    for fixture in manifest['negative']:
        path = fixture['file']
        actual = diagnostics(path, (ROOT / path).read_text())
        assert [(d[0], d[1], d[2]) for d in actual] == [(fixture['code'], path, fixture['line'])]
    for path in [ROOT / 'Handler.cs', ROOT / 'ManagedSha256.cs', ROOT / 'Example.csproj']:
        assert not diagnostics(path.name, path.read_text())


if __name__ == '__main__':
    check()
    if len(sys.argv) > 1:
        path = pathlib.Path(sys.argv[1])
        result = diagnostics(path.name, path.read_text())
        for code, name, line, construct in result:
            print(f'{code} {name}:{line}: {construct}')
        sys.exit(bool(result))
