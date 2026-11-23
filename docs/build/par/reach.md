# Reach: par sheet

Reach is the Adit's Limbo (`docs/design/CASINO-GAMES.md`, entry 20): game 106 on the chain (flag bit 6), a round of one draw. Its rules are `chain/house/src/games/reach.rs`. The mechanic follows bitino's `limbo` (one target multiple, one draw); the law and the draw are ours: bitino's payout grid and RNG are not used. `chain/house/tests/par_reach.rs` reads the table below and holds the chain to it.

## The round

A bridge of light runs out from the lighthouse and stops. How far it reaches is the round's one draw, `R`, counted in hundredths of a multiple, from 98 (×0.98) to 100,000 (×1,000, which stands for "×1,000 or beyond"). A bet names an island: a multiple `m = M/100` from ×1.01 to ×1,000. Every island at or below `R` is reached, and a bet on a reached island returns `m` times its stake. A book may hold several islands at once; one bridge decides them all.

The islands a bet may name are 355 multiples (bet id = `M`, the multiple in hundredths):

| From | To | Step | Islands |
| --- | --- | --- | ---: |
| ×1.01 | ×2.00 | 0.01 | 100 |
| ×2.05 | ×5.00 | 0.05 | 60 |
| ×5.10 | ×10.00 | 0.10 | 50 |
| ×10.50 | ×20.00 | 0.50 | 20 |
| ×21 | ×50 | 1 | 30 |
| ×52 | ×100 | 2 | 25 |
| ×105 | ×200 | 5 | 20 |
| ×210 | ×500 | 10 | 30 |
| ×525 | ×1,000 | 25 | 20 |

## The law

For every hundredth `x` from 98 to 100,000,

> **P(R ≥ x) = 98 / x.**

So the reach is exactly ×0.98 or more, and is `r` (98 ≤ r < 100,000) with chance `98/r − 98/(r+1) = 98 / (r (r+1))`, and 100,000 with chance 98/100,000.

**The draw** (`reach::draw_reach`, from the chain's draw interface `Draws::int`, a 128-bit keccak word of the step's own seed with exact rejection; the seed is the view's after the block that accepted the book, which nobody knew when it landed):

1. The top: `R = 100,000` if `int(100,000) < 98`, chance 98/100,000.
2. Otherwise `R` lies in `[98, 100,000)`. While the interval `[lo, hi)` holds more than one hundredth, take `mid = ⌊(lo + hi)/2⌋`: the reach lies in `[mid, hi)` with chance
   `(98/mid − 98/hi) / (98/lo − 98/hi) = lo (hi − mid) / (mid (hi − lo))`,
   drawn as `int(mid (hi − lo)) < lo (hi − mid)`. At most seventeen draws.

Every branch is a whole fraction of whole numbers below 2^40, so every leaf has exactly the chance above. `par_reach.rs` walks the whole search: it multiplies the chances along the path to each of the 99,903 leaves, in exact fractions, and checks each is `98/(r(r+1))` (and 98/100,000 at the top).

## Expected cost, exactly

A stake `s` on the island `m = M/100` returns `s·m` with chance `98/M = 0.98/m`, and nothing otherwise:

> E[return] = s · m · 0.98/m = 0.98 s, and **C = 2% of the stake**, for every island.

Returns are exact: a stake is a whole number of 0.01 MINE, so `s·M/100` is a whole number of 10^-18 MINE. No bet's C is above 5% of its stake. C is credited at acceptance.

<!-- par:reach:start -->
| Island | Kind | Pays | Reached with chance | Return per unit | C per unit | C |
| --- | ---: | --- | --- | --- | --- | ---: |
| ×1.01 | 101 | 1:100 | 98/101 | 49/50 | 1/50 | 2% |
| ×1.50 | 150 | 1:2 | 49/75 | 49/50 | 1/50 | 2% |
| ×2.00 | 200 | 1:1 | 49/100 | 49/50 | 1/50 | 2% |
| ×3.00 | 300 | 2:1 | 49/150 | 49/50 | 1/50 | 2% |
| ×5.00 | 500 | 4:1 | 49/250 | 49/50 | 1/50 | 2% |
| ×10.00 | 1000 | 9:1 | 49/500 | 49/50 | 1/50 | 2% |
| ×25.00 | 2500 | 24:1 | 49/1250 | 49/50 | 1/50 | 2% |
| ×100.00 | 10000 | 99:1 | 49/5000 | 49/50 | 1/50 | 2% |
| ×1000.00 | 100000 | 999:1 | 49/50000 | 49/50 | 1/50 | 2% |
<!-- par:reach:end -->

The test proves every row, and every one of the 355 islands, three ways: the catalogue's payout and edge are the row's; the chance the walked search gives the reach being at or beyond the island is `98/M`; and settling every reach through the chain's own rules module (`Game::settle`) pays the island exactly from `M` up and nothing below it.

## What a book earns

EDGE is credited at one per MINE of C, win or lose, at acceptance (EDGE-1, κ = 1). A book's C is the sum of its bets' C, held in 10^-18 MINE and rounded down once (`round::cost_of`). A book of ×1.50, ×2, ×10 and ×100 at 1 MINE each earns 4 × 0.02 = 0.08 EDGE.

## The worst case

A book's most profit is its best over the bridge stopping just short of the first island and at each island (`Game::outcomes`): its best is the reach at or beyond its farthest island, when every one of its islands pays. Islands above ×100 return above 100 per unit and hold their book to A1 at 0.5% of capacity.

## How the screen shows the law

The sea is drawn so that the distance out to an island is `1 − 0.98/m` of the way to the horizon: the share of the horizon beyond an island is its chance. The bridge's reach is drawn at the same scale. Each marked island shows its multiple and its chance, read from the chain's catalogue in the page (the catalogue's payout and edge give `(1 − C)/m`): ×1.5 65.3 in 100, ×2 49 in 100, ×3 32.7 in 100, ×5 19.6 in 100, ×10 9.8 in 100, ×100 0.98 in 100, ×1,000 0.098 in 100.
