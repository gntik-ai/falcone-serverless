#!/usr/bin/env python3
"""Generate #572's revision and exact WAS-01 dependency inventory offline.

Revision 18 is the immutable input. Existing historical/negative fixtures keep
qualifying their published revisions; new engine-negative fixtures use revision 19.
"""
import argparse
import copy
import hashlib
import json
from pathlib import Path
import tomllib

ROOT = Path(__file__).resolve().parents[2]
CONTRACTS = ROOT / 'docs/contracts'


def encoded(value):
    return json.dumps(value, indent=2) + '\n'


def outputs():
    previous = json.loads((CONTRACTS / 'fixtures/language-profile-matrix/valid/revision-18.json').read_text())
    matrix = copy.deepcopy(previous)
    matrix['matrixVersion'] = '19'
    for profile in matrix['profiles'].values():
        profile['wasmtimeVersion'] = '48.0.12'
    yield CONTRACTS / 'language-profile-matrix.json', encoded(matrix)
    yield ROOT / 'worker/src/adapters/language-profile-matrix.json', encoded(matrix)
    yield CONTRACTS / 'fixtures/language-profile-matrix/valid/revision-19.json', encoded(matrix)
    for language in matrix['profiles']:
        bad = copy.deepcopy(matrix)
        bad['profiles'][language]['wasmtimeVersion'] = '49.0.5'
        yield CONTRACTS / f'fixtures/language-profile-matrix/invalid/revision-19-{language}-former-engine.json', encoded(bad)
    # Current execution API examples are engine-bound, unlike historical matrices.
    for path in sorted((ROOT / 'worker/tests/fixtures/contract').rglob('*.json')):
        text = path.read_text()
        migrated = text.replace('"49.0.5"', '"48.0.12"')
        if '48.0.12' in migrated:
            yield path, migrated
    inventory_path = ROOT / 'worker/tests/support/was01_dependencies.json'
    inventory = json.loads(inventory_path.read_text())
    inventory['root']['workspace.dependencies'] = tomllib.loads((ROOT / 'Cargo.toml').read_text())['workspace']['dependencies']
    inventory['packages'] = sorted(p['name'] for p in tomllib.loads((ROOT / 'Cargo.lock').read_text())['package'])
    yield inventory_path, json.dumps(inventory, indent=2, sort_keys=True) + '\n'
    # Refresh contract-file inventories only, never historical runtime outcomes.
    verification_path = ROOT / 'worker/qualification/python/evidence/verification.json'
    verification = json.loads(verification_path.read_text())
    for name in ('language-profile-matrix.json', 'language-profile-matrix.schema.json'):
        content = encoded(matrix).encode() if name.endswith('matrix.json') else (CONTRACTS / name).read_bytes()
        verification['sha256']['../../../docs/contracts/' + name] = hashlib.sha256(content).hexdigest()
    verification['contractInventoryRefresh'] = 'Issue #572: contract inventory refreshed for owner revision 19. Historical image and runtime evidence remains from 49.0.5 and must be repeated for 48.0.12.'
    yield verification_path, encoded(verification)
    evidence_path = ROOT / 'worker/function-builder/evidence/issue-566.json'
    evidence = json.loads(evidence_path.read_text())
    for name in ('language-profile-matrix.json', 'language-profile-matrix.schema.json'):
        content = encoded(matrix).encode() if name.endswith('matrix.json') else (CONTRACTS / name).read_bytes()
        evidence['digests']['docs/contracts/' + name] = 'sha256:' + hashlib.sha256(content).hexdigest()
    evidence['digests']['worker/src/adapters/language-profile-matrix.json'] = 'sha256:' + hashlib.sha256(encoded(matrix).encode()).hexdigest()
    evidence['contractInventoryRefresh'] = 'Issue #572: current contract hashes only; matrixVersion 18 and all runtime evidence describe the historical run.'
    yield evidence_path, encoded(evidence)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    stale = []
    for path, content in outputs():
        if args.check:
            if not path.exists() or path.read_text() != content:
                stale.append(str(path.relative_to(ROOT)))
        else:
            path.write_text(content)
    if stale:
        parser.exit(1, 'Stale generated files: ' + ', '.join(stale) + '\n')


if __name__ == '__main__':
    main()
