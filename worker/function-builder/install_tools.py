"""Install the exact approved release binaries, checking upstream SHA-256."""
import hashlib
import io
from pathlib import Path
import tarfile
import urllib.request

TOOLS = [
    ('https://github.com/bytecodealliance/wac/releases/download/v0.12.0/wac-cli-x86_64-unknown-linux-musl',
     '7cd490edbd452221ef89e6750fc43eacc9b71b1242095eb577cb9a3bf0d3beda', 'wac', None),
    ('https://github.com/bytecodealliance/wasm-tools/releases/download/v1.240.0/wasm-tools-1.240.0-x86_64-linux.tar.gz',
     'b6ad301b8ac65e283703d1a5cf79280058a5f5699f8ff1fcaf66dbcf80a9efae', 'wasm-tools',
     'wasm-tools-1.240.0-x86_64-linux/wasm-tools'),
]


def main():
    for url, expected, name, member in TOOLS:
        with urllib.request.urlopen(url, timeout=60) as response:
            data = response.read(64 * 1024 * 1024)
        if hashlib.sha256(data).hexdigest() != expected:
            raise ValueError('release digest mismatch')
        if member:
            with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as archive:
                item = archive.getmember(member)
                if not item.isfile():
                    raise ValueError('release member is not regular')
                data = archive.extractfile(item).read()
        directory = Path(__file__).resolve().parent / 'tools'
        directory.mkdir(exist_ok=True)
        destination = directory / name
        destination.write_bytes(data)
        destination.chmod(0o755)


if __name__ == '__main__':
    main()
