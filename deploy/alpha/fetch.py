#!/usr/bin/env python3
"""One-shot scoped Falcone component fetch. Never logs response or credential data."""
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import signal
import shutil
import ssl
import tempfile
from urllib.parse import quote, urlsplit

MAX_COMPONENT = 64 * 1024 * 1024
MAX_SIGNATURE = 16 * 1024


def reset_directory(directory):
    # This emptyDir belongs exclusively to init until it completes. On an init
    # retry, discard even SIGKILL leftovers and rebuild the operator's snapshot.
    for path in directory.iterdir():
        if path.is_dir() and not path.is_symlink():
            shutil.rmtree(path)
        else:
            path.unlink()


def download(address, token, limit, destination, context=None):
    url = urlsplit(address)
    # Deliberately no proxy, redirect, cookies, or environment credential support.
    connection = http.client.HTTPSConnection(url.hostname, url.port or 443,
                                              timeout=15, context=context)
    try:
        connection.request('GET', url.path, headers={'Authorization': 'Bearer ' + token})
        response = connection.getresponse()
        if response.status != 200:
            raise ValueError('fetch refused')
        expected = response.getheader('Content-Length')
        # Both merged Falcone routes declare a length. Require it so an early
        # EOF of the evidence file cannot be mistaken for a complete transfer.
        if expected is None or response.getheader('Transfer-Encoding') is not None:
            raise ValueError('fetch length required')
        expected = int(expected)
        if not 0 < expected <= limit:
            raise ValueError('size refused')
        size = 0
        digest = hashlib.sha256()
        while chunk := response.read(min(65536, limit + 1 - size)):
            size += len(chunk)
            if size > limit:
                raise ValueError('size refused')
            digest.update(chunk)
            destination.write(chunk)
        if expected != size:
            raise ValueError('incomplete fetch')
        destination.flush()
        os.fsync(destination.fileno())
        return digest.hexdigest()
    finally:
        connection.close()


def fetch_one(endpoint, token, entry, directory, context=None):
    digest = entry['digest']
    if not re.fullmatch(r'sha256:[0-9a-f]{64}', digest):
        raise ValueError('invalid digest')
    action = entry['action_id']
    if not isinstance(action, str) or not action or action in ('.', '..'):
        raise ValueError('invalid action')
    hex_digest = digest[7:]
    targets = [directory / (hex_digest + suffix) for suffix in ('.wasm', '.signature.json')]
    # Init retries must not leave a previously published half-pair behind.
    for path in targets:
        path.unlink(missing_ok=True)
    url = endpoint.rstrip('/') + '/v1/platform/functions/' + quote(action, safe='') + '/components/' + digest
    try:
        with tempfile.TemporaryDirectory(prefix='.fetch-', dir=directory) as staging:
            component = Path(staging) / 'component'
            signature = Path(staging) / 'signature'
            with component.open('wb') as output:
                actual = download(url, token, MAX_COMPONENT, output, context)
            if actual != hex_digest:
                raise ValueError('digest mismatch')
            with signature.open('wb') as output:
                download(url + '.signature.json', token, MAX_SIGNATURE, output, context)
            # The worker remains responsible for all evidence and trust verification.
            os.replace(signature, targets[1])
            os.replace(component, targets[0])
    except BaseException:
        for path in targets:
            path.unlink(missing_ok=True)
        raise


def main():
    def stop(*_):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, stop)
    directory = Path('/var/lib/falcone/artifacts')
    try:
        reset_directory(directory)
    except OSError:
        print('component directory reset failed', flush=True)
        raise SystemExit(1) from None
    try:
        endpoint = os.environ['FALCONE_FETCH_ENDPOINT']
        url = urlsplit(endpoint)
        if url.scheme != 'https' or not url.hostname or url.username or url.password or url.query or url.fragment or url.path not in ('', '/'):
            raise ValueError('invalid endpoint')
        token = Path('/etc/falcone/fetch-credential/token').read_text().strip()
        if not token or any(char.isspace() for char in token):
            raise ValueError('invalid credential')
        entries = json.loads(Path('/etc/falcone/components/components.json').read_text())
        if not isinstance(entries, list):
            raise ValueError('invalid list')
        context = ssl.create_default_context(cafile='/etc/falcone/fetch-ca/ca.pem') if os.environ.get('FALCONE_FETCH_CA') else None
    except Exception:
        print('component fetch configuration refused; pool starts without artifacts', flush=True)
        return
    for entry in entries:
        try:
            fetch_one(endpoint, token, entry, directory, context)
        except Exception:
            print('component fetch failed; artifact unavailable', flush=True)


if __name__ == '__main__':
    main()
