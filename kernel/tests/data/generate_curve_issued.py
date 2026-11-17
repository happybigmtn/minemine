"""Independent integer oracle; preserve the existing separate per-leg floors."""
import hashlib
import itertools
from pathlib import Path
import random

SCALE = 10**18
MAX = 2**128 - 1
OUT = Path(__file__).with_name("curve-issued.tsv")


def oracle(r, f, s, cum):
    p = max(cum - f, 0)
    flat = r * min(cum, f) // SCALE
    tail = r * s * p // (s + p) // SCALE if s and p else 0
    return min(MAX, flat + tail)


def implementation_model(r, f, s, cum):
    flat = min(MAX, r * min(cum, f) // SCALE)
    p = max(cum - f, 0)
    if not r or not s or not p:
        return flat
    d = s + p
    q, rem = divmod(s * p, d)
    assert q <= MAX
    if rem <= MAX:
        correction = r * rem // d
    else:
        gap = d - rem
        assert 0 < gap <= MAX
        z, remainder = divmod(r * gap, d)
        correction = r - z - bool(remainder)
    assert 0 <= correction <= MAX
    tail = r * q + correction
    assert tail <= MAX**2
    return min(MAX, flat + tail // SCALE)


cases = list(itertools.product(
    [0, 1, SCALE // 2, SCALE, 2 * SCALE, MAX],
    [0, 1, 16, MAX // 2, MAX],
    [0, 1, 2, 16, MAX // 2, MAX],
    [0, 1, 2, 3, 16, 2 * SCALE + 1, MAX // 2, MAX - 1, MAX],
))
rng = random.Random(681214)
cases.extend(tuple(rng.getrandbits(128) for _ in range(4)) for _ in range(512))
wide_remainders = 0
for r, f, s, cum in cases:
    expected = oracle(r, f, s, cum)
    assert implementation_model(r, f, s, cum) == expected, (r, f, s, cum)
    p = max(cum - f, 0)
    wide_remainders += bool(r and s and p and s * p % (s + p) > MAX)
assert len(cases) == 2132
assert wide_remainders > 0
assert oracle(2 * SCALE, 1, 1, 2 * SCALE + 1) == 3
assert oracle(SCALE, 0, MAX, MAX) == MAX // 2
assert oracle(MAX, 0, 1, MAX) == (MAX - 1) // SCALE
assert oracle(SCALE // 2, 1, 2, 3) == 0
data = "".join(
    "\t".join(map(str, (*values, oracle(*values)))) + "\n" for values in cases
).encode("ascii")
if OUT.exists():
    assert OUT.read_bytes() == data, "existing vectors differ; do not overwrite"
else:
    with OUT.open("xb") as handle:
        handle.write(data)
print(f"cases={len(cases)}, wide_remainder_cases={wide_remainders}")
print(f"vectors_sha256={hashlib.sha256(OUT.read_bytes()).hexdigest()}")
