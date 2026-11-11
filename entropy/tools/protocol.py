#!/usr/bin/env python3
"""An independent implementation of every encoding a client must reproduce, and the
generator of their test vectors: the tree, the draws, a minute's input, the claim and its
lot, the beacon, a seat's chains and a round's value.

It shares no code with the Rust. `cargo test` in `chain/entropy` and `chain/mining` holds
the Rust to the file this writes.

    python3 tools/protocol.py > vectors/protocol.txt
    python3 tools/protocol.py --check vectors/protocol.txt

Each line is `name value`, the value in hex unless the name says otherwise.
"""
import sys

from vectors import N, fold, hash_to_group, tagged


def u64(n):
    return n.to_bytes(8, "big")


def u32(n):
    return n.to_bytes(4, "big")


# --- the tree -----------------------------------------------------------------------------

def leaf(data):
    return tagged("draupnir/merkle/leaf/v1", data)


def level_up(level):
    out = []
    for i in range(0, len(level), 2):
        pair = level[i:i + 2]
        out.append(tagged("draupnir/merkle/node/v1", pair[0], pair[1]) if len(pair) == 2 else pair[0])
    return out


def root(leaves):
    top = bytes(32)
    level = list(leaves)
    while len(level) > 1:
        level = level_up(level)
    if level:
        top = level[0]
    return tagged("draupnir/merkle/root/v1", u64(len(leaves)), top)


def path(leaves, index):
    out, level, at = [], list(leaves), index
    while len(level) > 1:
        if (at ^ 1) < len(level):
            out.append(level[at ^ 1])
        level, at = level_up(level), at // 2
    return out


# --- draws --------------------------------------------------------------------------------

class Draw:
    def __init__(self, beacon, label, context):
        self.seed = tagged("draupnir/beacon/draw/v1", beacon, label.encode(), context)
        self.block, self.buf = 0, b""

    def next_u64(self):
        if len(self.buf) < 8:
            self.buf = tagged("draupnir/beacon/stream/v1", self.seed, u64(self.block))
            self.block += 1
        v, self.buf = int.from_bytes(self.buf[:8], "big"), self.buf[8:]
        return v

    def below(self, n, bits=64):
        top = (1 << bits) - 1
        reject_from = top - (top % n + 1) % n
        while True:
            v = self.next_u64() if bits == 64 else (self.next_u64() << 64) | self.next_u64()
            if v <= reject_from:
                return v % n

    def distinct(self, n, k):
        items = list(range(n))
        take = min(k, n)
        for i in range(take):
            j = i + self.below(n - i)
            items[i], items[j] = items[j], items[i]
        return items[:take]


def ticket(beacon, label, context):
    return tagged("draupnir/beacon/ticket/v1", beacon, label.encode(), context)


# --- the vectors --------------------------------------------------------------------------

def elem(v):
    return v.to_bytes(256, "big")


def all_vectors():
    out = []

    def put(name, value):
        if isinstance(value, bytes):
            value = value.hex()
        out.append("%s %s" % (name, value))

    put("tagged", tagged("a", b"bc", b""))

    leaves = [leaf(u64(i)) for i in range(5)]
    put("merkle.root5", root(leaves))
    put("merkle.root0", root([]))
    put("merkle.path5.4", b"".join(path(leaves, 4)))
    put("merkle.path5.1", b"".join(path(leaves, 1)))

    b7 = bytes([7]) * 32
    d = Draw(b7, "claim-lot", b"ctx")
    put("draw.below60x3.dec", ",".join(str(d.below(60)) for _ in range(3)))
    put("draw.distinct60of3.dec", ",".join(map(str, Draw(b7, "claim-lot", b"ctx").distinct(60, 3))))
    put("draw.big.dec", str(Draw(b7, "bank-direction", b"").below((1 << 127) + 1, bits=128)))

    chain = bytes([0xD7]) * 32
    genesis = tagged("draupnir/beacon/genesis/v1", chain)
    put("beacon.genesis", genesis)
    seed = tagged("draupnir/beacon/seed/v1", chain, u64(5), genesis, bytes([2]) * 32, bytes([3]) * 32)
    put("beacon.seed", seed)
    y = fold(pow(hash_to_group(seed), 1 << 200, N))
    put("beacon.output200", elem(y))
    beacon = tagged("draupnir/beacon/value/v1", elem(y))
    put("beacon.value", beacon)
    flips = Draw(beacon, "bank-mood", b"").below(8) < 1
    buys = Draw(beacon, "bank-direction", b"").below(1000, bits=128) < 250
    put("beacon.bank.dec", "%d,%d" % (flips, buys))
    put("beacon.ember_hour.dec", str(Draw(beacon, "ember-hour", u64(3)).below(24)))
    put("beacon.validator_ticket", ticket(beacon, "validator-lot", b"op-1"))
    put("beacon.rotation.dec", ",".join(map(str, Draw(beacon, "rotation", u64(2)).distinct(5, 5))))

    # A minute's piece, an hour's tree, a claim and its lot.
    account = bytes([5]) * 32
    piece_input = tagged("draupnir/mine/piece/v1", chain, bytes([2]) * 32, bytes([3]) * 32, u64(4), account)
    put("mine.input", piece_input)
    out_y = elem(fold(pow(hash_to_group(piece_input), 1 << 200, N)))
    put("mine.output200", out_y)
    hour_leaves = [leaf(bytes([i]) + out_y) if i == 7 else leaf(bytes([i])) for i in range(60)]
    outputs_root = root(hour_leaves)
    put("mine.outputs_root", outputs_root)
    put("mine.path7", b"".join(path(hour_leaves, 7)))
    put("mine.path58", b"".join(path(hour_leaves, 58)))
    claim = u64(9) + u64(1 << 7) + outputs_root + bytes([6]) * 32
    put("mine.claim", claim)
    put("mine.claim_digest", tagged("draupnir/mine/claim/v1", account, claim))
    full = u64(9) + u64((1 << 60) - 1) + outputs_root + bytes([6]) * 32
    context = account + tagged("draupnir/mine/claim/v1", account, full)
    put("mine.lot.dec", ",".join(map(str, Draw(bytes([8]) * 32, "claim-lot", context).distinct(60, 3))))
    sparse_marks = 0b1010_0000_0000_0000_0000_1001
    marked = [i for i in range(60) if sparse_marks >> i & 1]
    sparse = u64(9) + u64(sparse_marks) + outputs_root + bytes([6]) * 32
    context = account + tagged("draupnir/mine/claim/v1", account, sparse)
    picks = Draw(bytes([8]) * 32, "claim-lot", context).distinct(len(marked), 3)
    put("mine.lot_sparse.dec", ",".join(str(marked[i]) for i in picks))
    t = int.from_bytes(ticket(b7, "mining-turn", u64(5) + account)[:8], "big")
    put("mine.turn.dec", str(int(t * 10_000 < 1_000 << 64)))

    # A seat's chains and a round of three seats in which seat 1 does not open.
    table, chain_id = 77, bytes([0xC4]) * 32

    def links(seat, kind, secret, openings):
        cur = tagged("draupnir/seat/secret/v1", secret)
        ls = [cur]
        for _ in range(openings):
            cur = tagged("draupnir/seat/link/v1", chain_id, u64(table), bytes([seat]), bytes([kind]), cur)
            ls.append(cur)
        return ls[::-1]

    seat0 = links(0, 0, bytes([1]) * 32, 6)
    seat2 = links(2, 0, bytes([3]) * 32, 6)
    cards0 = links(0, 1, bytes([1]) * 32, 6)
    put("seat.commitment", seat0[0])
    put("seat.link1", seat0[1])
    put("seat.link6", seat0[6])
    put("seat.card_commitment", cards0[0])
    sealed = tagged("draupnir/seat/sealed/v1", chain_id, u64(table), bytes([0]), u32(1), u32(0), b"red", seat0[1])
    put("seat.sealed", sealed)
    action_leaves = [leaf(bytes([0, 0]) + u32(0) + sealed), leaf(bytes([1]) + bytes([2]) * 32)]
    mix_links = bytes([1]) + seat0[1] + bytes(33) + bytes([1]) + seat2[1]
    value = tagged("draupnir/round/mix/v1", chain_id, u64(table), u32(1), bytes([0xB1]) * 32,
                   root(action_leaves), bytes([9]) * 32, mix_links)
    put("round.value", value)
    round_seed = tagged("draupnir/round/seed/v1", value)
    put("round.seed", round_seed)
    put("round.delay_input", tagged("draupnir/round/delay/v1", value))
    put("seat.card", tagged("draupnir/seat/card/v1", round_seed, cards0[1]))
    return out


if __name__ == "__main__":
    lines = all_vectors()
    if len(sys.argv) == 3 and sys.argv[1] == "--check":
        have = [l for l in open(sys.argv[2]).read().split("\n") if l and not l.startswith("#")]
        if have != lines:
            sys.exit("the vectors on disk differ from this implementation's")
        print("%d vectors match" % len(lines))
    else:
        print("# Written by tools/protocol.py. name value")
        print("\n".join(lines))
