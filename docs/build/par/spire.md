# Spire: par sheet

Spire is the Adit's Roulette (`docs/design/CASINO-GAMES.md`, entry 1): the chain's American wheel, game 100, its rules the EDGE engine's (`chain/edge-rules/src/american_roulette.rs`, vendored from rsociety-company `products/edge` at `ac167797`; `chain/house/src/games/roulette.rs`). Its par sheet is EDGE's (`products/edge/docs/ECONOMY.md`, "American Roulette", rows `american-roulette.*`), restated here with each bet's place on Spire's face. The chain's figures are held to this file by `chain/house/tests/par_spire.rs`, which reads the table below.

## The law

One pocket of 38 (0, 00 and 1 to 36), each with chance exactly 1/38, drawn by the chain's draw interface (`chain/house/src/draw.rs`: `Draws::int(38)`, a 128-bit keccak word with exact rejection) from the seed of the view after the block that accepted the book. Nothing about the pocket exists in readable state before that block; the page learns it from the account's proven settled record.

## Expected cost, exactly

A bet that covers `k` pockets and pays `b` to 1 returns `b + 1` per unit staked on `k` of the 38 pockets and nothing on the rest. So its expected return per unit is `k(b + 1)/38`, and its expected cost per unit is

> C = 1 − k(b + 1)/38.

Every bet on the wheel but one has `k(b + 1) = 36`, so C = 2/38 = 1/19 of the stake (5.263%). The five-number bet has `k = 5`, `b = 6`, `k(b + 1) = 35`, so C = 3/38 (7.895%).

**Bets above 5% of their stake** (Revision 3 lists them by name): every bet on Spire. The American wheel's two zeros make 1/19 = 5.263% the cost of all 158 bets but one, and the five-number bet costs 3/38 = 7.895%, the dearest on the wheel. The face says so in its payouts: each bet pays as if there were 36 pockets.

The test proves each row both ways: by the closed form above, and by enumeration, settling every one of the 159 bets through the chain's own rules module on each of the 38 pockets and summing what comes back.

<!-- par:spire:start -->
| Bet | Par row | Count | Pockets | Pays | Wins in 38 | Return per unit | C per unit | C | Where on Spire |
| --- | --- | ---: | ---: | --- | ---: | --- | --- | ---: | --- |
| Straight | american-roulette.straight | 38 | 1 | 35:1 | 1 | 36/38 | 1/19 | 5.263% | a window (0 and 00 in the lintel) |
| Split | american-roulette.split | 60 | 2 | 17:1 | 2 | 36/38 | 1/19 | 5.263% | PAIRS: a window, then a neighbour beside, above or below it |
| Street | american-roulette.street | 12 | 3 | 11:1 | 3 | 36/38 | 1/19 | 5.263% | the rail beside its row |
| Zero street | american-roulette.zerostreet | 3 | 3 | 11:1 | 3 | 36/38 | 1/19 | 5.263% | 0·00·2 on the rail beside the lintel; 0·1·2 and 00·2·3 by PAIRS (0 then 2, 00 then 2) |
| Corner | american-roulette.corner | 22 | 4 | 8:1 | 4 | 36/38 | 1/19 | 5.263% | PAIRS: a window, then a neighbour across the corner |
| Five | american-roulette.five | 1 | 5 | 6:1 | 5 | 35/38 | 3/38 | 7.895% | FIVE on the rail beside the lintel |
| Line | american-roulette.line | 11 | 6 | 5:1 | 6 | 36/38 | 1/19 | 5.263% | the rail, on the seam between its two rows |
| Column | american-roulette.column | 3 | 12 | 2:1 | 12 | 36/38 | 1/19 | 5.263% | the sill under its column |
| Dozen | american-roulette.dozen | 3 | 12 | 2:1 | 12 | 36/38 | 1/19 | 5.263% | the buttress beside its four rows |
| Even money (1–18, 19–36, ODD, EVEN, LIGHT, DARK) | american-roulette.red | 6 | 18 | 1:1 | 18 | 36/38 | 1/19 | 5.263% | the stair: each step an even chance beside its opposite |
<!-- par:spire:end -->

159 bets in all, every one in view on the face at rest or set by PAIRS from two windows in view. LIGHT and DARK are the engine's Red and Black.

## Kindled windows

MECHANICS 3.1, mechanic 1 (`docs/design/MECHANICS.md` on `main`), on chain since `lane/rules-spire`: a new kind of straight bet for each of the 38 windows, beside the plain straight, which keeps 35 to 1 and every figure above. Nothing about the 159 bets above changes: their ids, pays, C, draw and record are as they were.

**The rule.** KINDLED n is kind `200 + n`, n the pocket's index (0 to 36, 37 for 00): kinds 200 to 237. Each round of a book that holds one kindles three distinct windows, and each kindled window carries a multiple from the table: ×50 (weight 12 in 20), ×100 (5), ×200 (2), ×500 (1); the table's mean is exactly 100. A KINDLED n bet returns, the stake included:

- the window's multiple (×50, ×100, ×200 or ×500) when the pocket is n and n is kindled;
- ×30.5 (61/2 of the stake: it pays 59 to 2) when the pocket is n and n is not kindled;
- nothing on any other pocket, kindled or not.

Every stake is a whole number of hundredths of a MINE (an even number of 10^-18 units), so the ×30.5 is exact.

**The draw** (`chain/house/src/games/roulette.rs`). The pocket is draw 0 on 38, exactly as before, so a seed gives the same pocket whatever the book holds. A book that holds a KINDLED bet then takes draws 1, 2 and 3 on 38, 37 and 36: the first kindled window, then the second and third among the windows not yet kindled, counted in index order (`roulette::windows`, a bijection from the 38 × 37 × 36 draws onto the ordered triples of distinct windows, so every set of three windows has chance exactly 1/8,436). Then draws 4, 5 and 6, on 20 each, pick each window's multiple in its run of weights in table order (`roulette::multiple`). The kindling is apart from the pocket (other draws of the same seed), and a book with no KINDLED bet draws nothing past the pocket. The kindling exists in no readable state before the block whose seed draws it, the same as the pocket.

**The record.** A book with no KINDLED bet has its one-byte outcome, the pocket, as before. A book with one has ten bytes: the pocket, then each kindled window in the order drawn as its index and its multiple in two bytes, big-endian:

> `[pocket, w1, m1hi, m1lo, w2, m2hi, m2lo, w3, m3hi, m3lo]`

So `0x11 11 01f4 03 0032 25 0064` is pocket 17, with 17 kindled at ×500, 3 at ×50 and 00 at ×100: a KINDLED 17 bet returns 500 times its stake. `roulette::kindled(outcome)` reads either form (and refuses any other: a window or pocket past 00, two windows alike, a multiple not in the table). The page settles a record through the same Rust (`casinoSettle`), and stages it from these bytes: the three embers fall to `w1`, `w2`, `w3` with their multiples, then the spark climbs to `pocket`.

**What a client reads to stage it.**

| Where | Field | What it says |
|---|---|---|
| Catalogue (`casinoCatalogue`, `describe`) | `bets[]` with `wager` `spire.kindled`, kinds 200 to 237, `label` "Kindled 17", `mnemonic` `k17` (`k00` for 00) | The 38 KINDLED bets, after the 159 classic ones |
| | `profitPerUnit` 499, `pays` "499 to 1" | The best win: the window kindled at ×500. Long shot, so A1 holds the book at 0.5% |
| | `edge` "153/2888" | C per unit |
| | `law` | Every net per unit and its exact chance: 59/2 at 35/1,444; 49, 99, 199 and 499 at 9/7,220, 3/5,776, 3/14,440 and 3/28,880; −1 at 37/38 |
| Settled record (`houseAccount`'s records) | `outcome`, hex | The pocket, and for a book with a KINDLED bet the three kindled windows and their multiples in draw order (above) |
| | `returns` | Each bet's return, the kindling applied |
| | `strike` | Empty: Spire has no lightning; the kindling is in the outcome |

The seed a record was drawn from is public, and anyone can draw the round again: `Draws::new(seed, round, 0)`, `int(38)` for the pocket, then `roulette::kindle`.

**Expected cost.** For KINDLED n, with the pocket uniform on 38 and the kindling independent of it (n is kindled with chance 3/38, and then its multiple has mean 100):

> E[return] = (1/38) × ((35/38) × 61/2 + (3/38) × 100) = (35 × 61/2 + 300) / 38² = 2735/2888,
>
> C = 1 − 2735/2888 = **153/2888 = 5.298%**.

<!-- par:spire-kindled:start -->
| Bet | Par row | Count | Kinds | Pays | Wins in 38 | Return per unit | C per unit | C | Where on Spire |
| --- | --- | ---: | --- | --- | ---: | --- | --- | ---: | --- |
| Kindled window | spire.kindled | 38 | 200–237 | 499:1 at most (×30.5 plain; ×50, ×100, ×200, ×500 kindled) | 1 | 2735/2888 | 153/2888 | 5.298% | a window, held as KINDLED (the page's to place) |
<!-- par:spire-kindled:end -->

**Above 5% of its stake:** every KINDLED bet, at 153/2888 = 5.298% (the plain straight's 1/19 is 5.263%).

| Event, for one KINDLED bet | Chance, exactly | About |
| --- | --- | --- |
| Its window kindled | 3/38 | 1 round in 12.7 |
| Its window is the pocket, plain (×30.5) | 35/1,444 | 1 in 41.3 |
| Kindled and hit | 3/1,444 | 1 in 481.3 |
| Kindled and hit at ×50, ×100, ×200, ×500 | 9/7,220, 3/5,776, 3/14,440, 3/28,880 | 1 in 802, 1,925, 4,813, 9,627 |
| One of six KINDLED windows held is kindled | 1 − C(32,3)/C(38,3) = 869/2,109 | 41.2% |

Spread of one round's return, in stakes: the variance is 535803115/8340544, so σ = 8.015 (the plain straight's is 5.763). Of the expected return, 1067.5/1367.5 = 78.06% comes at ×30.5 and 21.94% from kindled hits.

**Against the study** (MECHANICS 3.1 and the tuning table, section 5). Every pay, chance and C of 3.1 survives exact arithmetic: C = 153/2888, kindled 3 in 38, kindled and hit 1 in 481, ×500 1 in 9,627, 41% with six windows held, 78% of the return at ×30.5. The top return, ×500, is under the 1,000× cap, and the book is held to the long-book rule. One figure does not: the tuning table's BIG spread of **5.76 is the plain straight's**, not a kindled window's; a KINDLED bet's is **8.015**. Nothing else is changed, so no pay moves. Two choices the study left open: the kindling is drawn only for a book that holds a KINDLED bet (so every other book's draw and record are byte for byte as before), and it is drawn after the pocket in the seed's order of draws, while the page shows it before the pocket (the order of draws from one seed moves no chance: each is a separate hash).

**The worst case.** `Game::outcomes` gives the 38 pockets with nothing kindled, then each pocket kindled at each of the four multiples: a KINDLED bet's return depends only on whether its window is the pocket and, if so, at what. So a book's maximum profit is its best pocket with that window at ×500: 1 MINE on KINDLED 17 reserves 499 MINE, and a book of only classic bets reserves exactly what it did.

## What a book earns

EDGE is credited at one per MINE of C, win or lose, at acceptance (EDGE-1, κ = 1). A book's C is the sum of its bets' C, held in 10^-18 MINE and rounded down once (`round::cost_of`). For example:

| Book | Stake | C | EDGE |
| --- | ---: | --- | ---: |
| 5 MINE on 17 | 5 | 5 × 1/19 | 0.263157894736842105 |
| 5 each on 17, 1–12, ODD and the split 14/17 (the evidence's book) | 20 | 20 × 1/19 | 1.052631578947368421 |
| 5 on FIVE | 5 | 5 × 3/38 | 0.394736842105263157 |

## Limits

A classic bet's top return is 36 times the stake (a straight), under the casino's 1,000× cap and under 100×, so a book of classic bets is not a long shot: A1 holds its maximum profit to 2% of capacity (`docs/build/HOUSE-API.md`, section 6). A KINDLED bet's top return is 500 times its stake (the window kindled at ×500), under the cap and above 100×, so a book holding one is a long shot, held to 0.5%; its largest stake is worked out from 499 per unit. A book's maximum profit nets its bets over the 38 pockets (LIGHT with DARK risks nothing net). Each bet is at least 0.1 MINE in steps of 0.01; a book is 1 to 48 bets, classic and KINDLED together. There is no jackpot pool on Spire.

## Checks

- `chain/house/tests/par_spire.rs`: every row above against the chain's catalogue (count, payout, C as an exact fraction) and against enumeration over the 38 pockets through the rules module. For the KINDLED bets: the draw's law (the window draws onto every ordered triple once, the multiple draws at 12, 5, 2 and 1 in 20), a book of all 38 settled on every pocket, every ordered triple of kindled windows and every multiple of each (38 × 50,616 × 64 outcomes, weighted), giving each bet's C = 153/2888 and its variance exactly, the catalogue's law, the worst case and long-shot flag, and the record read back.
- `chain/node/tests/spire_kindled.rs`: KINDLED books through the node over whole rounds, every record's kindling and pocket the seed's, every return the rule's, the balance and EDGE; and the rare outcomes (a kindled window hit, a hit at ×500) forced by searching the seeds ahead.
- `chain/edge-rules/tests/laws.rs`: every law is the EDGE engine's `wager-params-v2.json` row and its enumerated edge.
- `client/test/spire.test.ts`: the catalogue the page runs (the same Rust in WebAssembly) equals this sheet, and every one of its 159 bets can be set on Spire's face.
