#!/usr/bin/env python3
"""An independent implementation of the delay function, and the generator of its test vectors.

It shares no code with the Rust: Python's own integers do the arithmetic and hashlib the
hashing. `cargo test` holds the Rust to the file this writes.

    python3 tools/vectors.py > vectors/vdf.txt      # regenerate (about a minute)
    python3 tools/vectors.py --check vectors/vdf.txt # recompute and compare

Each line of the file is one vector, as six fields of hex separated by spaces:

    seed (32 bytes)  t (decimal)  x (256 bytes)  y (256 bytes)  l (16 bytes)  proof (256 bytes)
"""
import hashlib
import sys

# RSA-2048 as published by RSA Laboratories: 617 decimal digits whose sum is 2,738.
N = int(
    "25195908475657893494027183240048398571429282126204032027777137836043662020707"
    "59555626401852588078440691829064124951508218929855914917618450280848912007284"
    "49926873928072877767359714183472702618963750149718246911650776133798590957000"
    "97330459748808428401797429100642458691817195118746121515172654632282216869987"
    "54918242243363725908514186546204357679842338718477444792073993423658482382428"
    "11981638150106748104516603773060562016196762561338441436038339044149526344321"
    "90114657544454178424020924616515723350778707749817125772467962926386356373289"
    "91215483143816789988504044536402352738195137863656439121201039712282212072035"
    "7"
)
assert len(str(N)) == 617 and sum(map(int, str(N))) == 2738 and N.bit_length() == 2048


def tagged(tag, *parts):
    h = hashlib.sha256()
    h.update(bytes([len(tag)]) + tag.encode())
    for p in parts:
        h.update(len(p).to_bytes(4, "big") + p)
    return h.digest()


def fold(v):
    return min(v, N - v)


def hash_to_group(seed):
    counter = 0
    while True:
        raw = b"".join(
            tagged("draupnir/vdf/group/v1", seed, counter.to_bytes(4, "big"), i.to_bytes(4, "big"))
            for i in range(8)
        )
        v = int.from_bytes(raw, "big")
        if v < N and fold(v) >= 2:
            return fold(v)
        counter += 1


def is_prime(n):
    """Miller-Rabin to forty bases: more and different bases than the Rust uses."""
    if n < 2:
        return False
    small = [2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71,
             73, 79, 83, 89, 97, 101, 103, 107, 109, 113, 127, 131, 137, 139, 149, 151,
             157, 163, 167, 173]
    for p in small:
        if n % p == 0:
            return n == p
    d, s = n - 1, 0
    while d % 2 == 0:
        d //= 2
        s += 1
    for a in small:
        x = pow(a, d, n)
        if x in (1, n - 1):
            continue
        for _ in range(s - 1):
            x = x * x % n
            if x == n - 1:
                break
        else:
            return False
    return True


def challenge(x, y, t):
    seed = tagged("draupnir/vdf/challenge/v1", x.to_bytes(256, "big"), y.to_bytes(256, "big"),
                  t.to_bytes(8, "big"))
    j = 0
    while True:
        d = tagged("draupnir/vdf/prime/v1", seed, j.to_bytes(8, "big"))
        for half in (d[:16], d[16:]):
            c = int.from_bytes(half, "big") | (1 << 127) | 1
            if is_prime(c):
                return c
        j += 1


def vector(seed, t):
    x = hash_to_group(seed)
    y = fold(pow(x, 1 << t, N))
    l = challenge(x, y, t)
    proof = fold(pow(x, (1 << t) // l, N))
    # The verifier's equation, with Python's arithmetic.
    assert fold(pow(proof, l, N) * pow(x, pow(2, t, l), N) % N) == y
    return "%s %d %0512x %0512x %032x %0512x" % (seed.hex(), t, x, y, l, proof)


def all_vectors():
    lengths = [0, 1, 2, 126, 127, 128, 129, 255, 256, 257, 1000, 4097, 65536,
               900_000,    # GDD 9.1: a minute's piece
               3_370_000]  # GDD 10.5: a staked round's delay
    out = []
    for i, t in enumerate(lengths):
        seed = tagged("draupnir/test/vector", i.to_bytes(4, "big"))
        out.append(vector(seed, t))
    # The same seed at two lengths, and two seeds at one length.
    seed = tagged("draupnir/test/vector", b"shared")
    out.append(vector(seed, 500))
    out.append(vector(seed, 501))
    return out


if __name__ == "__main__":
    lines = all_vectors()
    if len(sys.argv) == 3 and sys.argv[1] == "--check":
        have = [l for l in open(sys.argv[2]).read().split("\n") if l and not l.startswith("#")]
        if have != lines:
            sys.exit("the vectors on disk differ from this implementation's")
        print("%d vectors match" % len(lines))
    else:
        print("# Written by tools/vectors.py. seed t x y l proof")
        print("\n".join(lines))
