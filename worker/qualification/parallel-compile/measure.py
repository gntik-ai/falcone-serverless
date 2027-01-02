#!/usr/bin/env python3
"""Measure trusted compilation: no guest instantiation, input or output in logs."""
import argparse
from contextlib import suppress
import hashlib
import json
import os
from pathlib import Path
import resource
import subprocess
import tempfile
import threading
import time


def measure(child, component, threads, cpu_seconds=120, memory_bytes=4294967296,
            wall_seconds=300):
    with tempfile.TemporaryFile() as output:
        started = time.monotonic()
        process = subprocess.Popen(
            [str(child), str(threads)], stdin=subprocess.PIPE, stdout=output,
            stderr=subprocess.DEVNULL, env={"MALLOC_ARENA_MAX": str(threads)},
        )
        peak_address_space = [0]
        stop_sampling = threading.Event()
        def sample():
            while not stop_sampling.is_set():
                try:
                    for line in Path(f"/proc/{process.pid}/status").read_text().splitlines():
                        if line.startswith("VmPeak:"):
                            peak_address_space[0] = max(peak_address_space[0], int(line.split()[1]))
                except (FileNotFoundError, ProcessLookupError):
                    break
                stop_sampling.wait(0.002)
        sampler = threading.Thread(target=sample)
        sampler.start()
        # EOF remains the barrier before engine/pool creation, as in Supervisor.
        try:
            resource.prlimit(process.pid, resource.RLIMIT_CPU, (cpu_seconds, cpu_seconds))
            resource.prlimit(process.pid, resource.RLIMIT_AS, (memory_bytes, memory_bytes))
            resource.prlimit(process.pid, resource.RLIMIT_CORE, (0, 0))
            timer = threading.Timer(wall_seconds, process.kill)
            timer.start()
            try:
                try:
                    process.stdin.write(component)
                except BrokenPipeError:
                    # A resource limit can kill the compiler before a large
                    # component has been transferred. Still reap it and retain
                    # its CPU/memory evidence, rather than aborting the matrix.
                    pass
                finally:
                    with suppress(BrokenPipeError):
                        process.stdin.close()
                _, status, usage = os.wait4(process.pid, 0)
                process.returncode = os.waitstatus_to_exitcode(status)
            finally:
                timer.cancel()
            elapsed = time.monotonic() - started
            output_bytes = output.tell()
            output.seek(0)
            digest = hashlib.file_digest(output, "sha256").hexdigest()
            return {
                "threads": threads, "wall_seconds": elapsed, "exit_code": process.returncode,
                "cpu_seconds": usage.ru_utime + usage.ru_stime,
                "highest_rss_kib": usage.ru_maxrss,
                "sampled_highest_address_space_kib": peak_address_space[0],
                "output_bytes": output_bytes, "output_sha256": digest,
            }
        finally:
            stop_sampling.set()
            sampler.join()
            if process.poll() is None:
                process.kill()
            process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--child", required=True, type=Path)
    inputs = parser.add_mutually_exclusive_group(required=True)
    inputs.add_argument("--python", type=Path)
    inputs.add_argument("--component", type=Path,
                        help="diagnose any component without labelling it a language benchmark")
    parser.add_argument("--javascript", type=Path)
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    if bool(args.python) != bool(args.javascript):
        parser.error("--python and --javascript must be supplied together")
    components = ([("component", args.component)] if args.component else
                  [("python", args.python), ("javascript", args.javascript)])
    failed = False
    for language, path in components:
        component = path.read_bytes()
        hashes = set()
        hashes_by_threads = {}
        succeeded = True
        for threads in (1, 2, 4):
            hashes_by_threads[threads] = set()
            for run in range(1, args.runs + 1):
                result = measure(args.child.resolve(), component, threads)
                hashes.add(result["output_sha256"])
                hashes_by_threads[threads].add(result["output_sha256"])
                succeeded &= result["exit_code"] == 0
                print(json.dumps({"language": language, "source_sha256": hashlib.sha256(component).hexdigest(), "source_bytes": len(component), "run": run, **result}), flush=True)
        equal = succeeded and len(hashes) == 1
        failed |= not succeeded
        print(json.dumps({"language": language, "all_compiles_succeeded": succeeded,
                          "all_output_bytes_equal": equal,
                          "distinct_outputs_by_threads": {
                              threads: len(outputs) for threads, outputs in hashes_by_threads.items()
                          }}), flush=True)
    if failed:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
