#!/usr/bin/env python3
"""Compare first-compile medians using identical raw components on one machine."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import platform
import statistics

from measure import measure


def summarize(runs, maximum_ratio=1.15):
    groups = {}
    for run in runs:
        groups.setdefault((run['language'], run['threads']), {}).setdefault(run['engine'], []).append(run)
    results = []
    for (language, threads), engines in sorted(groups.items()):
        baseline, current = engines.get('49.0.5', []), engines.get('48.0.12', [])
        identities = {(run.get('component_sha256'), run.get('component_bytes')) for run in baseline + current}
        valid = (set(engines) == {'49.0.5', '48.0.12'} and len(identities) == 1
                 and all(digest and size and size > 0 for digest, size in identities)
                 and len(baseline) >= 5 and len(baseline) == len(current) and all(
                     run['exit_code'] == 0 and run['output_bytes'] > 0
                     and math.isfinite(run['wall_seconds']) and run['wall_seconds'] > 0
                     for run in baseline + current))
        before = statistics.median(run['wall_seconds'] for run in baseline) if baseline else None
        after = statistics.median(run['wall_seconds'] for run in current) if current else None
        ratio = after / before if before and after is not None else None
        results.append(dict(language=language, threads=threads, baseline_median_seconds=before,
                            current_median_seconds=after, ratio=ratio,
                            passed=valid and ratio is not None and ratio <= maximum_ratio))
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline-child', type=Path, required=True)
    parser.add_argument('--current-child', type=Path, required=True)
    parser.add_argument('--python', type=Path, required=True)
    parser.add_argument('--javascript', type=Path, required=True)
    parser.add_argument('--runs', type=int, default=5)
    parser.add_argument('--threads', type=int, nargs='+', default=[1, 2, 4])
    args = parser.parse_args()
    if args.runs < 5 or any(count not in (1, 2, 4) for count in args.threads):
        parser.error('at least five runs and thread counts 1, 2 or 4 are required')
    children = {'49.0.5': args.baseline_child.resolve(), '48.0.12': args.current_child.resolve()}
    print(json.dumps(dict(kind='provenance', machine=platform.uname()._asdict(),
                          binaries={engine: hashlib.sha256(path.read_bytes()).hexdigest()
                                    for engine, path in children.items()})), flush=True)
    runs = []
    for language, path in [('python', args.python), ('javascript', args.javascript)]:
        component = path.read_bytes()
        for threads in args.threads:
            for index in range(args.runs):
                # Alternate engines to reduce systematic time/order bias.
                for engine, child in children.items():
                    run = dict(kind='run', language=language, engine=engine, threads=threads,
                               run=index + 1, component_sha256=hashlib.sha256(component).hexdigest(),
                               component_bytes=len(component), **{k: v for k, v in
                               measure(child, component, threads).items() if k != 'threads'})
                    runs.append(run)
                    print(json.dumps(run, sort_keys=True), flush=True)
    summary = summarize(runs)
    print(json.dumps(dict(kind='summary', comparisons=summary), sort_keys=True), flush=True)
    return 0 if len(summary) == 2 * len(args.threads) and all(row['passed'] for row in summary) else 1


if __name__ == '__main__':
    raise SystemExit(main())
