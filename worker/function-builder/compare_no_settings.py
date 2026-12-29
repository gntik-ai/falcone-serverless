#!/usr/bin/env python3
"""Compare no-settings builds of a baseline builder image and this checkout's (issue #555).

The same six sources go to both. The baseline builds each twice: where it repeats its own bytes,
this checkout's component must be those bytes. Some toolchains do not repeat theirs (componentize-py
and componentize-js snapshot an initialized interpreter); there the wrapper and source digests, the
imports and the other build records must be equal and no byte comparison is claimed.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

import cluster_backend

SOURCES = {
    'python': ('source.py', 'main', 'def main(p): return {"value": p.get("value", 1)}\n'),
    'javascript': ('source.js', 'main', 'export function main(p) { return {value: p.value}; }\n'),
    'typescript': ('source.ts', 'main', 'export function main(p: {value: number}) { return {value: p.value}; }\n'),
    'go': ('source.go', 'Main', 'package main\nfunc Main(p any) (any, error) { return p, nil }\n'),
    'java': ('Function.java', 'main', 'import java.util.Map;\npublic class Function {\n'
             ' public static Object main(Map<String, Object> p) { return p; }\n}\n'),
    'dotnet': ('Function.cs', 'Main', 'using System.Text.Json.Nodes;\npublic static class Function {\n'
               ' public static JsonNode? Main(JsonObject p) => p.DeepClone();\n}\n'),
}


def build(image, backend, overlay, language):
    """One build of the language's source without an environment: (result, component)."""
    file, entrypoint, text = SOURCES[language]
    source = text.encode()
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        root.chmod(0o755)
        inputs, output = root / 'in', root / 'out'
        inputs.mkdir(mode=0o755)
        output.mkdir()
        output.chmod(0o777)
        inputs.joinpath(file).write_bytes(source)
        inputs.joinpath('request.json').write_text(json.dumps(dict(
            version=1, language=language, entrypoint=entrypoint,
            sourceDigest='sha256:' + hashlib.sha256(source).hexdigest())))
        if backend == 'cluster':
            cluster_backend.build(image, inputs, output, language, overlay)
        else:
            mounted = [argument for name in (cluster_backend.OVERLAY if overlay else ())
                       for argument in ('-v', '%s:/opt/function-builder/%s:ro' % (overlay / name, name))]
            subprocess.run(['docker', 'run', '--rm', '--platform', 'linux/amd64', '--network', 'none',
                            '--read-only', '--cap-drop', 'ALL', '--security-opt', 'no-new-privileges',
                            '--pids-limit', '128', '--memory', '4g', '--cpus', '2',
                            '--tmpfs', '/tmp:rw,mode=1777,size=768m', '--tmpfs', '/work:rw,exec,mode=1777,size=2g',
                            '-v', str(inputs) + ':/in:ro', '-v', str(output) + ':/out', *mounted, image,
                            'build', '--language', language, '--in', '/in', '--out', '/out'],
                           check=True, timeout=330)
        result = json.loads(output.joinpath('result.json').read_text())
        assert result['status'] == 'succeeded', (language, result)
        component = output.joinpath('component.wasm').read_bytes()
        assert result['artifactDigest'] == 'sha256:' + hashlib.sha256(component).hexdigest()
        return result, component


def records(result):
    """What a result says about the build apart from the component and the compiler's identity."""
    return dict(sourceDigest=result['sourceDigest'], imports=sorted(result['manifest']['imports']),
                build={name: value for name, value in result['build'].items() if name != 'compiler'})


def compare(language, baseline, repeat, current):
    """Each argument is (result, component). Raises when this checkout's build differs."""
    assert records(current[0]) == records(baseline[0]), (language, records(baseline[0]), records(current[0]))
    reproducible = baseline[1] == repeat[1]
    if reproducible:
        assert current[1] == baseline[1], (language, 'component bytes differ from the baseline')
    return dict(baselineReproducible=reproducible,
                bytesIdentical=current[1] == baseline[1] if reproducible else None,
                baseline=[baseline[0]['artifactDigest'], repeat[0]['artifactDigest']],
                current=current[0]['artifactDigest'],
                sizes=[len(baseline[1]), len(repeat[1]), len(current[1])],
                wrapperDigest=current[0]['build'].get('wrapper', {}).get('digest'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline-image', required=True)
    parser.add_argument('--image', help="an image of this checkout; default: the baseline image with "
                                        "this checkout's builder files mounted over its own")
    parser.add_argument('--backend', choices=['docker', 'cluster'], default='docker')
    parser.add_argument('--language', action='append', choices=SOURCES, help='default: all six')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    if args.backend == 'cluster' and os.environ.get('FS_TEST_CLUSTER') != '1':
        print('SKIP: cluster comparison requires FS_TEST_CLUSTER=1')
        return
    overlay = None if args.image else Path(__file__).resolve().parent
    report = dict(baselineImage=args.baseline_image,
                  current=args.image or 'baseline image with this checkout mounted over it', languages={})
    failures = []
    args.out.parent.mkdir(parents=True, exist_ok=True)
    for language in args.language or SOURCES:
        try:
            baseline, repeat = (build(args.baseline_image, args.backend, None, language) for _ in range(2))
            current = build(args.image or args.baseline_image, args.backend, overlay, language)
            report['languages'][language] = compare(language, baseline, repeat, current)
        except AssertionError as error:
            report['languages'][language] = dict(error=str(error))
            failures.append(language)
        print(language, json.dumps(report['languages'][language]), flush=True)
        args.out.write_text(json.dumps(report, indent=2) + '\n')
    if failures:
        raise SystemExit('no-settings builds differ: ' + ', '.join(failures))


if __name__ == '__main__':
    main()
