#!/usr/bin/env python3
"""Summarize campaign runs: one line per run, then each kind of run over its repeats.

    summarize.py <evidence-dir> [kind...]

A run's kind is its name without the -rM suffix of a repeat. For each kind it prints the number
of runs and each figure as median [min, max] over them."""
import json
import re
import statistics
import sys
from pathlib import Path


def row(path):
    d = json.loads(path.read_text())
    heats = d["heats"]
    joins = [j for h in heats for j in h["joinToRoundMs"]]
    return {
        "p50": d["latencyP50"],
        "p95": d["latencyP95"],
        "p99": d["latencyP99"],
        "max": d["latencyMax"],
        "actions": d["actions"],
        "join": statistics.median(joins) if joins else None,
        "wall": max(h["wallMs"] for h in heats) / 1000,
        "clock": max(h["clockMs"] for h in heats) / 1000,
        "miss": sum(h["misses"] for h in heats),
        "openings": 6 * sum(h["seats"] for h in heats),
        "certs": sum(h["certificates"] for h in heats),
        "certsBad": sum(h["certificatesBad"] for h in heats),
        "proofs": sum(h["proofs"] for h in heats),
        "proofsBad": sum(h["proofsBad"] for h in heats),
        "refused": sum(sum(h["refused"].values()) for h in heats),
        "ended": ",".join(sorted({h["ended"] for h in heats})),
    }


def spread(values):
    values = [v for v in values if v is not None]
    if not values:
        return "-"
    fmt = (lambda v: f"{v:g}") if any(isinstance(v, float) for v in values) else str
    if len(values) == 1:
        return fmt(values[0])
    return f"{fmt(statistics.median(values))} [{fmt(min(values))}, {fmt(max(values))}]"


def main():
    out = Path(sys.argv[1])
    wanted = set(sys.argv[2:])
    kinds = {}
    for path in sorted(out.glob("*.json")):
        try:
            r = row(path)
        except (KeyError, ValueError):
            continue
        kind = re.sub(r"-r[0-9]+$", "", path.stem)
        if wanted and kind not in wanted:
            continue
        kinds.setdefault(kind, []).append(r)
        print(f"{path.stem}: " + " ".join(f"{k}={v}" for k, v in r.items()))
    print()
    for kind, rows in kinds.items():
        figures = " ".join(
            f"{k}={spread([r[k] for r in rows])}"
            for k in ("p50", "p95", "p99", "max", "join", "wall", "miss", "certsBad", "proofsBad", "refused")
        )
        print(f"{kind} runs={len(rows)} {figures}")


if __name__ == "__main__":
    main()
