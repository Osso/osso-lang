#!/usr/bin/env python3
"""Compares osso with Rust.

Each program is here in both languages, with the same algorithm and the same output. `run` measures
the programs. `build` makes one project per language from copies of them and measures its builds.
Build the command first: `cargo build --release`. It needs `rustc`, `cargo` and `perf`.
"""

import argparse
import os
import re
import resource
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TARGET = HERE.parent.parent / "target"
OSSO = TARGET / "release/osso"
WORK = TARGET / "compare"
PROGRAMS = ["ints", "floats", "lists", "maps", "text", "records", "trees", "tasks"]
RUNS = 5
PAIRS = 25
COPIES = 10
EDITS = 7


def call(*command, cwd=WORK):
    result = subprocess.run([str(part) for part in command], cwd=cwd, capture_output=True, text=True)
    if result.returncode != 0:
        sys.exit(f"{command}\n{result.stdout}{result.stderr}")
    return result.stdout


def count(event, executable):
    counted = subprocess.run(
        ["perf", "stat", "-x", ",", "-e", event, executable],
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, check=True,
    )
    return int(counted.stderr.split(",")[0])


def cycle_ratio(ours, rusts):
    """The median of pairs of runs, because other work on the machine changes each run."""
    pairs = [count("cycles:u", ours) / count("cycles:u", rusts) for _ in range(PAIRS)]
    return statistics.median(pairs)


def measure(executable):
    """The best time of some runs, the instructions and the memory of one run, and the output."""
    times = []
    for _ in range(RUNS):
        start = time.perf_counter()
        process = subprocess.Popen([executable], stdout=subprocess.PIPE)
        output = process.stdout.read()
        _, status, usage = os.wait4(process.pid, 0)
        times.append(time.perf_counter() - start)
        process.returncode = os.waitstatus_to_exitcode(status)
        if process.returncode != 0:
            sys.exit(f"{executable} ended with {process.returncode}")
    # A process starts as a copy of this one, so a smaller peak is not known.
    own = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    memory = f"{usage.ru_maxrss / 1024:.0f} MB" if usage.ru_maxrss > own else f"< {own / 1024:.0f} MB"
    return min(times), count("instructions:u", executable), memory, output


def compare_runs():
    print("| Program | Time, osso | Rust | Ratio | Cycles, ratio "
          "| Instructions, osso | Rust | Ratio | Memory, osso | Rust |")
    print("|---|---|---|---|---|---|---|---|---|---|")
    ratios = []
    for profile in ("release", "dev"):
        for name in PROGRAMS:
            ours, rusts = WORK / f"{name}-osso", WORK / f"{name}-rust"
            release = profile == "release"
            call(OSSO, "build", *["--release"] * release, HERE / f"{name}.osl", "-o", ours)
            call("rustc", "--edition", "2024", *["-O"] * release, HERE / f"{name}.rs", "-o", rusts)
            time_a, count_a, memory_a, output_a = measure(ours)
            time_b, count_b, memory_b, output_b = measure(rusts)
            if output_a != output_b:
                sys.exit(f"{name}: the outputs are different")
            cycles = ""
            if release:
                cycles = f"{cycle_ratio(ours, rusts):.1f}"
                ratios.append((time_a / time_b, float(cycles), count_a / count_b))
            print(
                f"| `{name}`, {profile} | {time_a * 1000:.0f} ms | {time_b * 1000:.0f} ms "
                f"| {time_a / time_b:.1f} | {cycles} | {count_a / 1e6:,.0f} M | {count_b / 1e6:,.0f} M "
                f"| {count_a / count_b:.1f} | {memory_a} | {memory_b} |", flush=True,
            )
    means = [f"{statistics.geometric_mean(column):.1f}" for column in zip(*ratios)]
    print("\nGeometric means, release: time {}, cycles {}, instructions {}".format(*means))


def write_project(root, suffix, manifest, main):
    source = root / "src"
    source.mkdir(parents=True)
    (root / manifest[0]).write_text(manifest[1])
    names = [f"{name}{copy}" for name in PROGRAMS for copy in range(COPIES)]
    for name in names:
        text = (HERE / f"{name.rstrip('0123456789')}.{suffix}").read_text()
        (source / f"{name}.{suffix}").write_text(text.replace("fn main()", "pub fn run()"))
    (source / f"main.{suffix}").write_text(main(names))
    return source / f"records{COPIES // 2}.{suffix}"


def measure_builds(root, edited, command, artifacts):
    text = edited.read_text()
    shutil.rmtree(root / artifacts, ignore_errors=True)
    start = time.perf_counter()
    call(*command, cwd=root)
    clean = time.perf_counter() - start
    edits = []
    for edit in range(EDITS):
        changed = re.sub(r"% 3 != 0", f"% {4 + edit} != 0", text)
        assert changed != text
        edited.write_text(changed)
        start = time.perf_counter()
        call(*command, cwd=root)
        edits.append(time.perf_counter() - start)
    edited.write_text(text)
    size = sum(path.stat().st_size for path in (root / artifacts).rglob("*") if path.is_file())
    return clean, statistics.median(edits), size / 2**20


def compare_builds():
    calls = lambda names: "".join(f"    {name}::run();\n" for name in names)
    ours = WORK / "osso"
    edited_ours = write_project(
        ours, "osl", ("osso.toml", 'name = "bench"\n'),
        lambda names: "".join(f"use bench::{name};\n" for name in names)
        + f"\nfn main() {{\n{calls(names)}}}\n",
    )
    rusts = WORK / "rust"
    edited_rusts = write_project(
        rusts, "rs", ("Cargo.toml", '[package]\nname = "bench"\nedition = "2024"\n\n[workspace]\n'),
        lambda names: "".join(f"mod {name};\n" for name in names)
        + f"\nfn main() {{\n{calls(names)}}}\n",
    )
    lines = [sum(len(p.read_text().splitlines()) for p in root.rglob("src/*")) for root in (ours, rusts)]
    print(f"\nOne project from {COPIES} copies: {lines[0]:,} lines of osso, {lines[1]:,} lines of Rust\n")
    print("| Build | Clean, osso | Rust | After an edit, osso | Rust | Directory, osso | Rust |")
    print("|---|---|---|---|---|---|---|")
    for profile in ("dev", "release"):
        flag = ["--release"] * (profile == "release")
        a = measure_builds(ours, edited_ours, [OSSO, "build", *flag], ".osso")
        b = measure_builds(rusts, edited_rusts, ["cargo", "build", *flag], "target")
        print(
            f"| {profile} | {a[0] * 1000:,.0f} ms | {b[0] * 1000:,.0f} ms | {a[1] * 1000:,.0f} ms "
            f"| {b[1] * 1000:,.0f} ms | {a[2]:.0f} MB | {b[2]:.0f} MB |", flush=True,
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("part", nargs="?", choices=["run", "build"], help="without it, both")
    part = parser.parse_args().part
    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    if part != "build":
        compare_runs()
    if part != "run":
        compare_builds()
    shutil.rmtree(WORK)


main()
