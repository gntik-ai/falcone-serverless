#!/usr/bin/env python3
"""Store raw components from the unchanged, pre-migration builder for #572.

Input: cases.json, <language>/in and <language>/out from cluster_backend.build.
No build, registry access or engine execution is performed here.
"""
import argparse
import lzma
import hashlib
import json
import re
from pathlib import Path

LANGUAGES = ('go', 'dotnet')
ROOT = Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    parser.add_argument('--input', type=Path)
    parser.add_argument('--builder-image')
    args = parser.parse_args()
    destination = ROOT / 'worker/tests/fixtures/engine-migration'
    if args.check:
        import subprocess
        import tempfile
        with tempfile.TemporaryDirectory() as output:
            subprocess.run(['python3', str(destination / 'unpack.py'), '--all', output], check=True)
        provenance = json.loads((destination / 'provenance.json').read_text())
        cases = json.loads((destination / 'cases.json').read_text())
        assert provenance['omitted_languages'] == ['python', 'javascript', 'typescript', 'java']
        assert provenance['engine'] == '49.0.5'
        for record in provenance['components'].values():
            assert record['result']['manifest']['engineVersion'] == '49.0.5'
        assert {case['language'] for case in cases} == set(LANGUAGES) == set(provenance['components'])
        assert {path.name for path in destination.glob('*.wasm.*')} == {language + '.wasm.xz' for language in LANGUAGES}
        return
    assert args.input and args.builder_image
    assert re.fullmatch(r'[^\s]+@sha256:[0-9a-f]{64}', args.builder_image), 'pinned builder image required'
    destination = ROOT / 'worker/tests/fixtures/engine-migration'
    cases = json.loads((args.input / 'cases.json').read_text())
    cases = [case for case in cases if case['language'] in LANGUAGES]
    assert {case['language'] for case in cases} == set(LANGUAGES)
    provenance = dict(builder_image=args.builder_image, engine='49.0.5', omitted_languages=['python', 'javascript', 'typescript', 'java'], components={})
    for language in LANGUAGES:
        result = json.loads((args.input / language / 'out/result.json').read_text())
        assert result['status'] == 'succeeded'
        assert result['manifest']['engineVersion'] == '49.0.5'
        inputs = args.input / language / 'in'
        request = json.loads((inputs / 'request.json').read_text())
        sources = [path for path in inputs.iterdir() if path.name != 'request.json']
        assert len(sources) == 1 and request['language'] == language
        assert result['sourceDigest'] == request['sourceDigest'] == 'sha256:' + hashlib.sha256(sources[0].read_bytes()).hexdigest()
        assert result['build']['wasmtimeVersion'] == '49.0.5'
        component = (args.input / language / 'out/component.wasm').read_bytes()
        assert component[:8] == b'\x00asm\x0d\x00\x01\x00', 'raw component required'
        assert len(component) == result['componentSize'] <= 18 * 1024 * 1024
        assert result['artifactDigest'] == 'sha256:' + hashlib.sha256(component).hexdigest()
        packed = lzma.compress(component, preset=9 | lzma.PRESET_EXTREME)
        (destination / (language + '.wasm.xz')).write_bytes(packed)
        provenance['components'][language] = dict(result=result, xz_sha256=hashlib.sha256(packed).hexdigest())
        sources = destination / 'sources' / language
        sources.mkdir(parents=True, exist_ok=True)
        for path in (args.input / language / 'in').iterdir():
            (sources / path.name).write_bytes(path.read_bytes())
    for name, value in [('cases.json', cases), ('provenance.json', provenance)]:
        (destination / name).write_text(json.dumps(value, indent=2) + '\n')


if __name__ == '__main__':
    main()
