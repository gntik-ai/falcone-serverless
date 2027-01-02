"""Unpack stored raw Wasm with size/digest checks; no builder or engine is used.

Use --all DESTINATION for the retained Go/.NET compatibility input directory,
or PATH DIGEST SIZE with one xz archive on stdin (embedded by the Rust test).
"""
import lzma
import hashlib
import io
import json
from pathlib import Path
import sys


def unpack(packed, path, digest, size):
    size = int(size)
    assert 0 < size <= 18 * 1024 * 1024
    with lzma.LZMAFile(io.BytesIO(packed)) as archive:
        raw = archive.read(size + 1)
    assert len(raw) == size
    assert 'sha256:' + hashlib.sha256(raw).hexdigest() == digest
    assert raw[:8] == b'\x00asm\x0d\x00\x01\x00', 'raw component required, never a native cache'
    Path(path).write_bytes(raw)


if sys.argv[1] == '--all':
    fixtures = Path(__file__).resolve().parent
    destination = Path(sys.argv[2])
    destination.mkdir(parents=True, exist_ok=True)
    provenance = json.loads((fixtures / 'provenance.json').read_text())
    assert set(provenance['components']) == {'go', 'dotnet'}
    for language, record in provenance['components'].items():
        packed = (fixtures / (language + '.wasm.xz')).read_bytes()
        assert hashlib.sha256(packed).hexdigest() == record['xz_sha256']
        result = record['result']
        unpack(packed, destination / (language + '.wasm'), result['artifactDigest'], result['componentSize'])
    (destination / 'cases.json').write_bytes((fixtures / 'cases.json').read_bytes())
else:
    path, digest, size = sys.argv[1:]
    unpack(sys.stdin.buffer.read(), path, digest, size)
