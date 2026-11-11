#!/usr/bin/env python3
"""Print the measurement tables of docs/chain/ARCHITECTURE.md from the JSON reports under evidence/."""
import json, os, sys

HERE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "evidence")

def load(name):
    try:
        with open(os.path.join(HERE, name + ".json")) as f:
            return json.load(f)
    except OSError:
        return None

def mean(xs):
    return sum(xs) / len(xs) if xs else 0

def heat_row(name, label):
    d = load(name)
    if not d or not d["bots"]:
        return f"| {label} | not run | | | | | | | |"
    b, hs = d["bots"], d["bots"]["heats"]
    cpu = [p["cpuCores"] for p in d["perValidator"]]
    rss = [p["rssMbMax"] for p in d["perValidator"]]
    return "| {} | {} / {} / {} | {:.2f} | {:.1f} | {:.2f} | {} / {:.1f} | {:.2f} | {:.0f} | {} to {} |".format(
        label, b["latencyP50"], b["latencyP95"], b["latencyMax"],
        mean([min(h["joinToStartMs"]) for h in hs]) / 1000, mean([h["wallMs"] for h in hs]) / 1000,
        (mean([h["wallMs"] for h in hs]) - 84000) / 1000 / 6,
        round(mean([h["txs"] for h in hs])), mean([h["txBytes"] for h in hs]) / 1000,
        mean(cpu), max(rss), d["machineLoadBefore"], d["machineLoadAfter"])

def fault_rows(name, label):
    d = load(name)
    if not d:
        return [f"| {label} | not run | | | | |"]
    rows = []
    done = sum(1 for h in d["bots"]["heats"] if h["settlement"]) if d["bots"] else 0
    for e in d["faults"]:
        rows.append("| {} | {} at {:.0f} s | {} | {} | {} | {} |".format(
            label, e["what"], e["at"], e["blocksPerSecBefore"], e["blocksPerSecAfter"], e["longestGapMsWithin30s"],
            f"{done} of {len(d['bots']['heats'])}" if d["bots"] else "bots did not finish"))
    return rows

def main():
    print("| Run | Action to finality ms (p50 / p95 / max) | Last buy-in to first round s | Heat s | Added per spin s | Transactions / KB per heat | CPU cores per validator | Memory MB (max) | Machine load |")
    print("|---|---|---|---|---|---|---|---|---|")
    for name, label in [("n4-open", "4 validators"), ("n4-sealed", "4 validators, sealed bets"), ("n10-open", "10 validators"), ("n10-sealed", "10 validators, sealed bets"),
                        ("n10-delay1", "10 validators, seed delay 1"), ("n10-block100", "10 validators, 100 ms blocks"), ("n10-tables12", "10 validators, 12 tables at once")]:
        print(heat_row(name, label))
    print()
    print("| Run | Fault | Blocks a second, 10 s before | 10 s after | Longest gap between blocks within 30 s, ms | Heats settled |")
    print("|---|---|---|---|---|---|")
    for name, label in [("n10-stop1", "1 of 10 killed"), ("n10-stop3", "3 of 10 killed"), ("n10-pause4", "4 of 10 stopped for 20 s")]:
        for row in fault_rows(name, label):
            print(row)
    print()
    for name in ("n10-open", "n10-tables12"):
        d = load(name)
        if d and d.get("chain"):
            c = d["chain"]
            print(f"{name}: {c['blocks']} blocks in {c['seconds']} s, {c['bytes']} block bytes, {c['txs']} transactions, block gap p50 {c['blockGapMsP50']} ms, p99 {c['blockGapMsP99']} ms, "
                  f"consensus journals {d['storageKb']} KB for {d['validators']} validators, loopback {d.get('loopbackBytesPerSec')} B/s")

if __name__ == "__main__":
    sys.exit(main())
