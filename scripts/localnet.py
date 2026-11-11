#!/usr/bin/env python3
"""Run a local network of validators, play heats on it with bots, and measure.

  python3 localnet.py --validators 10 --heats 2 --out evidence/n10.json
  python3 localnet.py --validators 10 --heats 6 --stop 3@40 --out evidence/n10-stop3.json

`--stop K@T` kills K validators T seconds after the bots start. `--pause K@T:D` stops K
validators with SIGSTOP at T and resumes them D seconds later.
"""
import argparse, json, os, shutil, signal, socket, subprocess, sys, threading, time

def parse():
    p = argparse.ArgumentParser()
    p.add_argument("--bin", default=os.environ.get("MINE_NODE", "target/release/mine-node"))
    p.add_argument("--run", default=os.path.join(os.environ.get("MINE_RUN", os.environ.get("TMPDIR", ".")), "localnet"))
    p.add_argument("--validators", type=int, default=4)
    p.add_argument("--tables", type=int, default=1)
    p.add_argument("--heats", type=int, default=1)
    p.add_argument("--sealed", action="store_true")
    p.add_argument("--block-ms", type=int, default=200)
    p.add_argument("--seed-delay", type=int, default=2)
    p.add_argument("--base-port", type=int, default=4300)
    p.add_argument("--stop", default=None)
    p.add_argument("--pause", default=None)
    p.add_argument("--out", default=None)
    return p.parse_args()

def loopback_bytes():
    """Bytes sent over the loopback interface so far, by every process on the machine."""
    with open("/proc/net/dev") as f:
        for line in f:
            if line.strip().startswith("lo:"):
                return int(line.split(":")[1].split()[8])
    return 0

def proc_sample(pid):
    try:
        with open(f"/proc/{pid}/stat") as f:
            parts = f.read().rsplit(")", 1)[1].split()
        ticks = int(parts[11]) + int(parts[12])
        with open(f"/proc/{pid}/status") as f:
            rss = next(int(l.split()[1]) for l in f if l.startswith("VmRSS:"))
        return ticks, rss
    except (FileNotFoundError, StopIteration, ProcessLookupError):
        return None

class Watcher(threading.Thread):
    """Follows one gateway and records when each finalized block arrived."""
    def __init__(self, port):
        super().__init__(daemon=True)
        self.port, self.blocks, self.alive = port, [], True
    def run(self):
        while self.alive:
            try:
                s = socket.create_connection(("127.0.0.1", self.port), timeout=2)
                s.settimeout(None)
                s.sendall(b'{"t":"sub"}\n')
                for line in s.makefile():
                    m = json.loads(line)
                    if m.get("t") == "block":
                        self.blocks.append((time.time(), m["height"], m["view"], m["size"], len(m["txs"])))
            except OSError:
                time.sleep(0.2)

def main():
    a = parse()
    subprocess.run(["pkill", "-x", "mine-node"])
    time.sleep(0.3)
    shutil.rmtree(a.run, ignore_errors=True)
    os.makedirs(a.run)
    common = [a.bin, "--validators", str(a.validators), "--bots", str(max(64, a.tables * 8)), "--base-port", str(a.base_port),
              "--block-ms", str(a.block_ms), "--seed-delay", str(a.seed_delay)]
    procs = []
    for i in range(a.validators):
        log = open(os.path.join(a.run, f"v{i}.log"), "w")
        procs.append(subprocess.Popen(common + ["validator", "--index", str(i), "--storage", os.path.join(a.run, f"s{i}")], stdout=log, stderr=log))
    hz = os.sysconf("SC_CLK_TCK")
    load_before = os.getloadavg()[0]
    samples = {i: [] for i in range(a.validators)}
    events = []
    stopped = set()
    # The watcher follows the last validator, which the fault schedule leaves running.
    watcher = Watcher(a.base_port + 100 + a.validators - 1)
    watcher.start()
    while not watcher.blocks:
        time.sleep(0.1)
    t0 = time.time()
    lo0 = loopback_bytes()
    report = os.path.join(a.run, "bots.json")
    bots = subprocess.Popen(common + ["bots", "--tables", str(a.tables), "--heats", str(a.heats), "--out", report] + (["--sealed"] if a.sealed else []),
                            stderr=open(os.path.join(a.run, "bots.log"), "w"))
    schedule = []
    if a.stop:
        k, t = a.stop.split("@")
        schedule.append((float(t), "kill", int(k)))
    if a.pause:
        k, rest = a.pause.split("@")
        t, d = rest.split(":")
        schedule.append((float(t), "pause", int(k)))
        schedule.append((float(t) + float(d), "resume", int(k)))
    schedule.sort()
    while bots.poll() is None:
        now = time.time() - t0
        while schedule and schedule[0][0] <= now:
            _, what, k = schedule.pop(0)
            targets = list(range(k))
            for i in targets:
                if what == "kill":
                    procs[i].kill(); stopped.add(i)
                elif what == "pause":
                    procs[i].send_signal(signal.SIGSTOP)
                else:
                    procs[i].send_signal(signal.SIGCONT)
            events.append({"at": round(now, 2), "what": what, "validators": targets})
        for i, p in enumerate(procs):
            if i in stopped:
                continue
            s = proc_sample(p.pid)
            if s:
                samples[i].append((now, s[0] / hz, s[1]))
        time.sleep(1)
    lo_rate = (loopback_bytes() - lo0) / (time.time() - t0)
    watcher.alive = False
    for p in procs:
        if p.poll() is None:
            p.send_signal(signal.SIGCONT)
            p.kill()
    out = {"machineLoadBefore": round(load_before, 1), "machineLoadAfter": round(os.getloadavg()[0], 1), "cores": os.cpu_count(), "validators": a.validators, "blockMs": a.block_ms, "seedDelay": a.seed_delay, "tables": a.tables, "sealed": a.sealed, "faults": events,
           # Everything on the machine's loopback: validators, gateways, bots and any other job.
           "loopbackBytesPerSec": round(lo_rate)}
    try:
        out["bots"] = json.load(open(report))
    except (OSError, ValueError):
        out["bots"] = None
    per = []
    for i, s in samples.items():
        if len(s) >= 2:
            cpu = (s[-1][1] - s[0][1]) / (s[-1][0] - s[0][0])
            per.append({"validator": i, "cpuCores": round(cpu, 3), "rssMbMax": round(max(x[2] for x in s) / 1024, 1), "seconds": round(s[-1][0] - s[0][0], 1)})
    out["perValidator"] = per
    b = [x for x in watcher.blocks if x[0] >= t0]
    gaps = [b[i + 1][0] - b[i][0] for i in range(len(b) - 1)]
    if gaps:
        gaps_sorted = sorted(gaps)
        out["chain"] = {
            "blocks": len(b), "views": b[-1][2] - b[0][2], "seconds": round(b[-1][0] - b[0][0], 2),
            "blockGapMsP50": round(1000 * gaps_sorted[len(gaps) // 2]), "blockGapMsP99": round(1000 * gaps_sorted[len(gaps) * 99 // 100]),
            "blockGapMsMax": round(1000 * gaps_sorted[-1]), "bytes": sum(x[3] for x in b), "txs": sum(x[4] for x in b),
        }
        # How finality moved around each fault: blocks per second in the 10 s before and after, and the longest gap after.
        for e in events:
            at = t0 + e["at"]
            before = [x for x in b if at - 10 <= x[0] < at]
            after = [x for x in b if at <= x[0] < at + 10]
            later = [b[i + 1][0] - b[i][0] for i in range(len(b) - 1) if b[i + 1][0] >= at and b[i][0] < at + 30]
            e["blocksPerSecBefore"] = round(len(before) / 10, 2)
            e["blocksPerSecAfter"] = round(len(after) / 10, 2)
            e["longestGapMsWithin30s"] = round(1000 * max(later)) if later else None
    out["storageKb"] = sum(os.path.getsize(os.path.join(d, f)) for d, _, fs in os.walk(a.run) for f in fs if "/s" in d) // 1024
    text = json.dumps(out, indent=1)
    if a.out:
        os.makedirs(os.path.dirname(a.out) or ".", exist_ok=True)
        open(a.out, "w").write(text + "\n")
    summary = {k: out["bots"][k] for k in ("actions", "latencyP50", "latencyP95", "latencyP99", "latencyMax")} if out["bots"] else None
    print(json.dumps({"bots": summary, "chain": out.get("chain"), "faults": events, "perValidator": per[:3]}, indent=1))
    return 0 if out["bots"] else 1

if __name__ == "__main__":
    sys.exit(main())
