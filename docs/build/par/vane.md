# Vane: par sheet

Vane is the Adit's Dice (`docs/design/CASINO-GAMES.md`, entry 5): the chain's game 108, flag bit 8, its rules module `chain/house/src/games/vane.rs`. The mechanic is bitino's `dice` (a roll of 0 to 99, under or over a target: its state machine only); the payouts are ours, authored here with a house edge. The chain's figures are held to this file by `chain/house/tests/par_vane.rs`, which reads the tables below: CALM, then STRUCK, STORM and the spread ("The tempers").

## The law

A dial of 100 marks, 0 to 99. The vane comes to rest on one of them, drawn by the chain's draw interface (`Draws::int(100)`: a 128-bit keccak word with exact rejection, so every mark has chance exactly 1/100) from the seed of the view after the block that accepted the book. Nothing of the draw is in readable state before that block; the page learns the mark from the account's proven settled record (one byte, 0 to 99).

The player sets a **line** `t` on the dial and takes a **side** of it:

- **UNDER t** (bet id `t`, `t` = 1 to 97) wins when the vane rests on 0 to `t − 1`: `n = t` marks.
- **OVER t** (bet id `100 + t`, `t` = 2 to 98) wins when the vane rests on `t + 1` to 99: `n = 99 − t` marks.

The mark on the line itself wins neither side. A side of `n` marks wins with chance exactly `p = n/100`, from 1 in 100 to 97 in 100. (A side of 98 marks would return ×1.00, its stake and nothing more, so the widest side is 97 marks.)

## The paytable, and its exact expected cost (closed form)

A win on a side of `n` marks returns **`x_n = ⌊9800 / n⌋` hundredths** of the stake: 0.98 / p to the hundredth, rounded down, so the multiple written on the dial is the exact return. A loss returns nothing. So the return per unit is `p · x_n / 100 = n · x_n / 10,000` exactly, and

> **C per unit = 1 − n · ⌊9800 / n⌋ / 10,000 = 0.02 + (9800 mod n) / 10,000.**

C is exactly 2% wherever `n` divides 9,800 (1, 2, 4, 5, 7, 8, 10, 14, 20, 25, 28, 35, 40, 49, 50, 56, 70) and above it by `(9800 mod n)/10,000` elsewhere, at most 2.82% (`n = 86`). No bet is above 5% of its stake. Every stake is a whole number of 0.01 MINE (10^16 units), so `stake × x_n / 100` is a whole number of units: nothing is rounded away on the chain, and the C credited is exactly the row's.

UNDER `n` and OVER `99 − n` are the same `n` marks seen from the two ends of the dial and share one row. The test proves each of the 194 bets by enumerating all 100 marks through the chain's own rules module (`Game::settle`) and checks the catalogue's C, payout and win count against its row.

<!-- par:vane:start -->
| Marks n | UNDER | OVER | Returns × | Wins with chance | Return per unit | C per unit | C |
| ---: | --- | --- | ---: | --- | --- | --- | ---: |
| 1 | UNDER 1 | OVER 98 | 98.00 | 1/100 | 49/50 | 1/50 | 2.00% |
| 2 | UNDER 2 | OVER 97 | 49.00 | 2/100 | 49/50 | 1/50 | 2.00% |
| 3 | UNDER 3 | OVER 96 | 32.66 | 3/100 | 4899/5000 | 101/5000 | 2.02% |
| 4 | UNDER 4 | OVER 95 | 24.50 | 4/100 | 49/50 | 1/50 | 2.00% |
| 5 | UNDER 5 | OVER 94 | 19.60 | 5/100 | 49/50 | 1/50 | 2.00% |
| 6 | UNDER 6 | OVER 93 | 16.33 | 6/100 | 4899/5000 | 101/5000 | 2.02% |
| 7 | UNDER 7 | OVER 92 | 14.00 | 7/100 | 49/50 | 1/50 | 2.00% |
| 8 | UNDER 8 | OVER 91 | 12.25 | 8/100 | 49/50 | 1/50 | 2.00% |
| 9 | UNDER 9 | OVER 90 | 10.88 | 9/100 | 612/625 | 13/625 | 2.08% |
| 10 | UNDER 10 | OVER 89 | 9.80 | 10/100 | 49/50 | 1/50 | 2.00% |
| 11 | UNDER 11 | OVER 88 | 8.90 | 11/100 | 979/1000 | 21/1000 | 2.10% |
| 12 | UNDER 12 | OVER 87 | 8.16 | 12/100 | 612/625 | 13/625 | 2.08% |
| 13 | UNDER 13 | OVER 86 | 7.53 | 13/100 | 9789/10000 | 211/10000 | 2.11% |
| 14 | UNDER 14 | OVER 85 | 7.00 | 14/100 | 49/50 | 1/50 | 2.00% |
| 15 | UNDER 15 | OVER 84 | 6.53 | 15/100 | 1959/2000 | 41/2000 | 2.05% |
| 16 | UNDER 16 | OVER 83 | 6.12 | 16/100 | 612/625 | 13/625 | 2.08% |
| 17 | UNDER 17 | OVER 82 | 5.76 | 17/100 | 612/625 | 13/625 | 2.08% |
| 18 | UNDER 18 | OVER 81 | 5.44 | 18/100 | 612/625 | 13/625 | 2.08% |
| 19 | UNDER 19 | OVER 80 | 5.15 | 19/100 | 1957/2000 | 43/2000 | 2.15% |
| 20 | UNDER 20 | OVER 79 | 4.90 | 20/100 | 49/50 | 1/50 | 2.00% |
| 21 | UNDER 21 | OVER 78 | 4.66 | 21/100 | 4893/5000 | 107/5000 | 2.14% |
| 22 | UNDER 22 | OVER 77 | 4.45 | 22/100 | 979/1000 | 21/1000 | 2.10% |
| 23 | UNDER 23 | OVER 76 | 4.26 | 23/100 | 4899/5000 | 101/5000 | 2.02% |
| 24 | UNDER 24 | OVER 75 | 4.08 | 24/100 | 612/625 | 13/625 | 2.08% |
| 25 | UNDER 25 | OVER 74 | 3.92 | 25/100 | 49/50 | 1/50 | 2.00% |
| 26 | UNDER 26 | OVER 73 | 3.76 | 26/100 | 611/625 | 14/625 | 2.24% |
| 27 | UNDER 27 | OVER 72 | 3.62 | 27/100 | 4887/5000 | 113/5000 | 2.26% |
| 28 | UNDER 28 | OVER 71 | 3.50 | 28/100 | 49/50 | 1/50 | 2.00% |
| 29 | UNDER 29 | OVER 70 | 3.37 | 29/100 | 9773/10000 | 227/10000 | 2.27% |
| 30 | UNDER 30 | OVER 69 | 3.26 | 30/100 | 489/500 | 11/500 | 2.20% |
| 31 | UNDER 31 | OVER 68 | 3.16 | 31/100 | 2449/2500 | 51/2500 | 2.04% |
| 32 | UNDER 32 | OVER 67 | 3.06 | 32/100 | 612/625 | 13/625 | 2.08% |
| 33 | UNDER 33 | OVER 66 | 2.96 | 33/100 | 1221/1250 | 29/1250 | 2.32% |
| 34 | UNDER 34 | OVER 65 | 2.88 | 34/100 | 612/625 | 13/625 | 2.08% |
| 35 | UNDER 35 | OVER 64 | 2.80 | 35/100 | 49/50 | 1/50 | 2.00% |
| 36 | UNDER 36 | OVER 63 | 2.72 | 36/100 | 612/625 | 13/625 | 2.08% |
| 37 | UNDER 37 | OVER 62 | 2.64 | 37/100 | 1221/1250 | 29/1250 | 2.32% |
| 38 | UNDER 38 | OVER 61 | 2.57 | 38/100 | 4883/5000 | 117/5000 | 2.34% |
| 39 | UNDER 39 | OVER 60 | 2.51 | 39/100 | 9789/10000 | 211/10000 | 2.11% |
| 40 | UNDER 40 | OVER 59 | 2.45 | 40/100 | 49/50 | 1/50 | 2.00% |
| 41 | UNDER 41 | OVER 58 | 2.39 | 41/100 | 9799/10000 | 201/10000 | 2.01% |
| 42 | UNDER 42 | OVER 57 | 2.33 | 42/100 | 4893/5000 | 107/5000 | 2.14% |
| 43 | UNDER 43 | OVER 56 | 2.27 | 43/100 | 9761/10000 | 239/10000 | 2.39% |
| 44 | UNDER 44 | OVER 55 | 2.22 | 44/100 | 1221/1250 | 29/1250 | 2.32% |
| 45 | UNDER 45 | OVER 54 | 2.17 | 45/100 | 1953/2000 | 47/2000 | 2.35% |
| 46 | UNDER 46 | OVER 53 | 2.13 | 46/100 | 4899/5000 | 101/5000 | 2.02% |
| 47 | UNDER 47 | OVER 52 | 2.08 | 47/100 | 611/625 | 14/625 | 2.24% |
| 48 | UNDER 48 | OVER 51 | 2.04 | 48/100 | 612/625 | 13/625 | 2.08% |
| 49 | UNDER 49 | OVER 50 | 2.00 | 49/100 | 49/50 | 1/50 | 2.00% |
| 50 | UNDER 50 | OVER 49 | 1.96 | 50/100 | 49/50 | 1/50 | 2.00% |
| 51 | UNDER 51 | OVER 48 | 1.92 | 51/100 | 612/625 | 13/625 | 2.08% |
| 52 | UNDER 52 | OVER 47 | 1.88 | 52/100 | 611/625 | 14/625 | 2.24% |
| 53 | UNDER 53 | OVER 46 | 1.84 | 53/100 | 1219/1250 | 31/1250 | 2.48% |
| 54 | UNDER 54 | OVER 45 | 1.81 | 54/100 | 4887/5000 | 113/5000 | 2.26% |
| 55 | UNDER 55 | OVER 44 | 1.78 | 55/100 | 979/1000 | 21/1000 | 2.10% |
| 56 | UNDER 56 | OVER 43 | 1.75 | 56/100 | 49/50 | 1/50 | 2.00% |
| 57 | UNDER 57 | OVER 42 | 1.71 | 57/100 | 9747/10000 | 253/10000 | 2.53% |
| 58 | UNDER 58 | OVER 41 | 1.68 | 58/100 | 609/625 | 16/625 | 2.56% |
| 59 | UNDER 59 | OVER 40 | 1.66 | 59/100 | 4897/5000 | 103/5000 | 2.06% |
| 60 | UNDER 60 | OVER 39 | 1.63 | 60/100 | 489/500 | 11/500 | 2.20% |
| 61 | UNDER 61 | OVER 38 | 1.60 | 61/100 | 122/125 | 3/125 | 2.40% |
| 62 | UNDER 62 | OVER 37 | 1.58 | 62/100 | 2449/2500 | 51/2500 | 2.04% |
| 63 | UNDER 63 | OVER 36 | 1.55 | 63/100 | 1953/2000 | 47/2000 | 2.35% |
| 64 | UNDER 64 | OVER 35 | 1.53 | 64/100 | 612/625 | 13/625 | 2.08% |
| 65 | UNDER 65 | OVER 34 | 1.50 | 65/100 | 39/40 | 1/40 | 2.50% |
| 66 | UNDER 66 | OVER 33 | 1.48 | 66/100 | 1221/1250 | 29/1250 | 2.32% |
| 67 | UNDER 67 | OVER 32 | 1.46 | 67/100 | 4891/5000 | 109/5000 | 2.18% |
| 68 | UNDER 68 | OVER 31 | 1.44 | 68/100 | 612/625 | 13/625 | 2.08% |
| 69 | UNDER 69 | OVER 30 | 1.42 | 69/100 | 4899/5000 | 101/5000 | 2.02% |
| 70 | UNDER 70 | OVER 29 | 1.40 | 70/100 | 49/50 | 1/50 | 2.00% |
| 71 | UNDER 71 | OVER 28 | 1.38 | 71/100 | 4899/5000 | 101/5000 | 2.02% |
| 72 | UNDER 72 | OVER 27 | 1.36 | 72/100 | 612/625 | 13/625 | 2.08% |
| 73 | UNDER 73 | OVER 26 | 1.34 | 73/100 | 4891/5000 | 109/5000 | 2.18% |
| 74 | UNDER 74 | OVER 25 | 1.32 | 74/100 | 1221/1250 | 29/1250 | 2.32% |
| 75 | UNDER 75 | OVER 24 | 1.30 | 75/100 | 39/40 | 1/40 | 2.50% |
| 76 | UNDER 76 | OVER 23 | 1.28 | 76/100 | 608/625 | 17/625 | 2.72% |
| 77 | UNDER 77 | OVER 22 | 1.27 | 77/100 | 9779/10000 | 221/10000 | 2.21% |
| 78 | UNDER 78 | OVER 21 | 1.25 | 78/100 | 39/40 | 1/40 | 2.50% |
| 79 | UNDER 79 | OVER 20 | 1.24 | 79/100 | 2449/2500 | 51/2500 | 2.04% |
| 80 | UNDER 80 | OVER 19 | 1.22 | 80/100 | 122/125 | 3/125 | 2.40% |
| 81 | UNDER 81 | OVER 18 | 1.20 | 81/100 | 243/250 | 7/250 | 2.80% |
| 82 | UNDER 82 | OVER 17 | 1.19 | 82/100 | 4879/5000 | 121/5000 | 2.42% |
| 83 | UNDER 83 | OVER 16 | 1.18 | 83/100 | 4897/5000 | 103/5000 | 2.06% |
| 84 | UNDER 84 | OVER 15 | 1.16 | 84/100 | 609/625 | 16/625 | 2.56% |
| 85 | UNDER 85 | OVER 14 | 1.15 | 85/100 | 391/400 | 9/400 | 2.25% |
| 86 | UNDER 86 | OVER 13 | 1.13 | 86/100 | 4859/5000 | 141/5000 | 2.82% |
| 87 | UNDER 87 | OVER 12 | 1.12 | 87/100 | 609/625 | 16/625 | 2.56% |
| 88 | UNDER 88 | OVER 11 | 1.11 | 88/100 | 1221/1250 | 29/1250 | 2.32% |
| 89 | UNDER 89 | OVER 10 | 1.10 | 89/100 | 979/1000 | 21/1000 | 2.10% |
| 90 | UNDER 90 | OVER 9 | 1.08 | 90/100 | 243/250 | 7/250 | 2.80% |
| 91 | UNDER 91 | OVER 8 | 1.07 | 91/100 | 9737/10000 | 263/10000 | 2.63% |
| 92 | UNDER 92 | OVER 7 | 1.06 | 92/100 | 1219/1250 | 31/1250 | 2.48% |
| 93 | UNDER 93 | OVER 6 | 1.05 | 93/100 | 1953/2000 | 47/2000 | 2.35% |
| 94 | UNDER 94 | OVER 5 | 1.04 | 94/100 | 611/625 | 14/625 | 2.24% |
| 95 | UNDER 95 | OVER 4 | 1.03 | 95/100 | 1957/2000 | 43/2000 | 2.15% |
| 96 | UNDER 96 | OVER 3 | 1.02 | 96/100 | 612/625 | 13/625 | 2.08% |
| 97 | UNDER 97 | OVER 2 | 1.01 | 97/100 | 9797/10000 | 203/10000 | 2.03% |
<!-- par:vane:end -->

## The tempers (MECHANICS 3.9, rule 1; `docs/design/LIGHTNING.md`)

2026-11-15, `lane/rules-vane`. A side is bet in one of three **tempers**, and each temper is a kind of bet, so a book may hold sides of several tempers:

- **CALM**: the table above, unchanged. No strike ever touches it. Every CALM bet keeps its id, its pay and its C exactly.
- **STRUCK**: lightning table 0 of the game (`vane::TEMPERS[0]`). With chance **2/25** (8 rounds in 100, one in 12.5) a round is struck; a strike carries ×2, ×3, ×4 or ×5 with weights 10, 6, 3, 1 of 20 (mean 11/4). Every STRUCK bet that wins that round returns the multiple of what it would have. So `E = 23/25 + 2/25 × 11/4 = 57/50` (1.14).
- **STORM**: lightning table 1 (`vane::TEMPERS[1]`). With chance **1/50** a round is struck; a strike carries ×5, ×10, ×25 or ×50 with weights 12, 5, 2, 1 of 20 (mean 21/2). `E = 49/50 + 1/50 × 21/2 = 119/100` (1.19).

The two tables are drawn for every round of a book that holds any tempered bet, apart from the mark and from each other (`draw::strike`: the round's first seed, step `STRIKE_STEP`, draws `2t` and `2t + 1`). A STRUCK bet reads table 0's strike and a STORM bet table 1's; a CALM bet reads neither. A bet "wins" for lightning when it returns more than its stake (`rules::wins`); a losing bet is not helped.

**Pays.** So that a tempered bet costs what a calm one does, its pay is the calm pay divided by its table's `E`, rounded down to the hundredth: a side of `n` marks returns

> CALM `x_n = ⌊9800 / n⌋`, STRUCK `s_n = ⌊490000 / (57 n)⌋`, STORM `w_n = ⌊980000 / (119 n)⌋` hundredths of the stake,

and, struck at multiple `m`, `m` times that. Every stake is a whole number of 0.01 MINE, so every return, struck or not, is a whole number of units.

**Exact C (closed form).** The strike is independent of the mark, so a tempered side's return per unit is `(n / 100) × (h / 100) × E`, and

> STRUCK: **C = 1 − 57 n s_n / 500,000**; STORM: **C = 1 − 119 n w_n / 1,000,000**.

`chain/house/tests/par_vane.rs` proves every row two ways: by settling one MINE on each of the 100 marks under every strike of the bet's table through `round::settle_struck` (the function the chain pays by), and by the closed form; and it holds the catalogue's C, payout and temper to the row. It also settles a book of all three tempers on every mark and every strike of both tables together (100 × 5 × 5 outcomes) and finds the sum of its bets' C.

**Ids.** A bet's id is `200 × temper + its calm id`: UNDER `t` is `t`, `200 + t`, `400 + t` and OVER `t` is `100 + t`, `300 + t`, `500 + t` for CALM, STRUCK and STORM (`vane::kind_of`, `vane::bet_of`). So `temper = id div 200` and the calm id is `id mod 200`. No other id is a bet (300 itself is not: OVER 0 has no marks).

**Which sides each temper has.**

- *The top of the dial.* A side whose tempered pay is ×1.00 or less returns no more than its stake when it wins: it is not a win, no strike helps it, and its C would be what a ×0.99 pays. So STRUCK stops at **85 marks** (×1.01; 86 marks would be ×0.99) and STORM at **81 marks** (×1.01; 82 marks would be ×1.00).
- *The cap, checked first.* A bet's top return after its largest multiple is at most 1,000 times its stake (`rules::top_struck`: `(pays + 1) × largest`, where `pays` is the whole part of the profit rounded up). STORM's largest multiple is ×50, so a STORM side may pay at most ×20.00: one of 4 marks would pay ×20.58 (×1,029 struck) and is refused. STORM starts at **5 marks** (×16.47, ×823.50 at ×50; `(16 + 1) × 50 = 850`). STRUCK's largest is ×5, so even one mark (×85.96, ×429.80 at ×5) is inside it: STRUCK starts at **1 mark**.
- *Long shots.* A bet is a long shot by its struck top (above 100 times): **STRUCK sides of 1 to 4 marks** (×85.96 to ×21.49 unstruck, ×429.80 to ×107.45 at ×5) and **STORM sides of 5 to 40 marks** (×16.47 to ×2.05, ×823.50 to ×102.50 at ×50). A book holding one is held to A1 at 0.5%. A STORM side of 41 marks pays ×2.00, ×100.00 at ×50: not above 100, so not a long shot. No CALM side is one.

So the catalogue has 194 CALM bets, 170 STRUCK (UNDER 1 to 85, OVER 14 to 98) and 154 STORM (UNDER 5 to 81, OVER 18 to 94): **518**. No bet's C is above 5% of its stake: STRUCK runs from 2.0056% (1, 2 and 4 marks) to 2.7808% (82 marks), STORM from 2.0035% (5 marks) to 2.8960% (80 marks).

**The worst case.** The quote reserves every winning tempered bet struck at its table's largest multiple at once (`round::struck_worst`, over the 100 marks, sides netted): STORM UNDER 5 at 1 MINE reserves 822.50 MINE; CALM UNDER 50, STRUCK OVER 49 and STORM UNDER 50 at 1 MINE each reserve 80.96 MINE (marks 0 to 49: ×1.96 and ×1.64 × 50, less the three staked).

### STRUCK

<!-- par:vane:struck:start -->
| Marks n | UNDER | OVER | Returns × | Struck returns × | Wins with chance | Return per unit | C per unit | C |
| ---: | --- | --- | ---: | --- | --- | --- | --- | ---: |
| 1 | UNDER 1 STRUCK | OVER 98 STRUCK | 85.96 | 171.92, 257.88, 343.84, 429.80 | 1/100 | 122493/125000 | 2507/125000 | 2.0056% |
| 2 | UNDER 2 STRUCK | OVER 97 STRUCK | 42.98 | 85.96, 128.94, 171.92, 214.90 | 2/100 | 122493/125000 | 2507/125000 | 2.0056% |
| 3 | UNDER 3 STRUCK | OVER 96 STRUCK | 28.65 | 57.30, 85.95, 114.60, 143.25 | 3/100 | 97983/100000 | 2017/100000 | 2.0170% |
| 4 | UNDER 4 STRUCK | OVER 95 STRUCK | 21.49 | 42.98, 64.47, 85.96, 107.45 | 4/100 | 122493/125000 | 2507/125000 | 2.0056% |
| 5 | UNDER 5 STRUCK | OVER 94 STRUCK | 17.19 | 34.38, 51.57, 68.76, 85.95 | 5/100 | 97983/100000 | 2017/100000 | 2.0170% |
| 6 | UNDER 6 STRUCK | OVER 93 STRUCK | 14.32 | 28.64, 42.96, 57.28, 71.60 | 6/100 | 30609/31250 | 641/31250 | 2.0512% |
| 7 | UNDER 7 STRUCK | OVER 92 STRUCK | 12.28 | 24.56, 36.84, 49.12, 61.40 | 7/100 | 122493/125000 | 2507/125000 | 2.0056% |
| 8 | UNDER 8 STRUCK | OVER 91 STRUCK | 10.74 | 21.48, 32.22, 42.96, 53.70 | 8/100 | 30609/31250 | 641/31250 | 2.0512% |
| 9 | UNDER 9 STRUCK | OVER 90 STRUCK | 9.55 | 19.10, 28.65, 38.20, 47.75 | 9/100 | 97983/100000 | 2017/100000 | 2.0170% |
| 10 | UNDER 10 STRUCK | OVER 89 STRUCK | 8.59 | 17.18, 25.77, 34.36, 42.95 | 10/100 | 48963/50000 | 1037/50000 | 2.0740% |
| 11 | UNDER 11 STRUCK | OVER 88 STRUCK | 7.81 | 15.62, 23.43, 31.24, 39.05 | 11/100 | 489687/500000 | 10313/500000 | 2.0626% |
| 12 | UNDER 12 STRUCK | OVER 87 STRUCK | 7.16 | 14.32, 21.48, 28.64, 35.80 | 12/100 | 30609/31250 | 641/31250 | 2.0512% |
| 13 | UNDER 13 STRUCK | OVER 86 STRUCK | 6.61 | 13.22, 19.83, 26.44, 33.05 | 13/100 | 489801/500000 | 10199/500000 | 2.0398% |
| 14 | UNDER 14 STRUCK | OVER 85 STRUCK | 6.14 | 12.28, 18.42, 24.56, 30.70 | 14/100 | 122493/125000 | 2507/125000 | 2.0056% |
| 15 | UNDER 15 STRUCK | OVER 84 STRUCK | 5.73 | 11.46, 17.19, 22.92, 28.65 | 15/100 | 97983/100000 | 2017/100000 | 2.0170% |
| 16 | UNDER 16 STRUCK | OVER 83 STRUCK | 5.37 | 10.74, 16.11, 21.48, 26.85 | 16/100 | 30609/31250 | 641/31250 | 2.0512% |
| 17 | UNDER 17 STRUCK | OVER 82 STRUCK | 5.05 | 10.10, 15.15, 20.20, 25.25 | 17/100 | 97869/100000 | 2131/100000 | 2.1310% |
| 18 | UNDER 18 STRUCK | OVER 81 STRUCK | 4.77 | 9.54, 14.31, 19.08, 23.85 | 18/100 | 244701/250000 | 5299/250000 | 2.1196% |
| 19 | UNDER 19 STRUCK | OVER 80 STRUCK | 4.52 | 9.04, 13.56, 18.08, 22.60 | 19/100 | 122379/125000 | 2621/125000 | 2.0968% |
| 20 | UNDER 20 STRUCK | OVER 79 STRUCK | 4.29 | 8.58, 12.87, 17.16, 21.45 | 20/100 | 24453/25000 | 547/25000 | 2.1880% |
| 21 | UNDER 21 STRUCK | OVER 78 STRUCK | 4.09 | 8.18, 12.27, 16.36, 20.45 | 21/100 | 489573/500000 | 10427/500000 | 2.0854% |
| 22 | UNDER 22 STRUCK | OVER 77 STRUCK | 3.90 | 7.80, 11.70, 15.60, 19.50 | 22/100 | 24453/25000 | 547/25000 | 2.1880% |
| 23 | UNDER 23 STRUCK | OVER 76 STRUCK | 3.73 | 7.46, 11.19, 14.92, 18.65 | 23/100 | 489003/500000 | 10997/500000 | 2.1994% |
| 24 | UNDER 24 STRUCK | OVER 75 STRUCK | 3.58 | 7.16, 10.74, 14.32, 17.90 | 24/100 | 30609/31250 | 641/31250 | 2.0512% |
| 25 | UNDER 25 STRUCK | OVER 74 STRUCK | 3.43 | 6.86, 10.29, 13.72, 17.15 | 25/100 | 19551/20000 | 449/20000 | 2.2450% |
| 26 | UNDER 26 STRUCK | OVER 73 STRUCK | 3.30 | 6.60, 9.90, 13.20, 16.50 | 26/100 | 24453/25000 | 547/25000 | 2.1880% |
| 27 | UNDER 27 STRUCK | OVER 72 STRUCK | 3.18 | 6.36, 9.54, 12.72, 15.90 | 27/100 | 244701/250000 | 5299/250000 | 2.1196% |
| 28 | UNDER 28 STRUCK | OVER 71 STRUCK | 3.07 | 6.14, 9.21, 12.28, 15.35 | 28/100 | 122493/125000 | 2507/125000 | 2.0056% |
| 29 | UNDER 29 STRUCK | OVER 70 STRUCK | 2.96 | 5.92, 8.88, 11.84, 14.80 | 29/100 | 61161/62500 | 1339/62500 | 2.1424% |
| 30 | UNDER 30 STRUCK | OVER 69 STRUCK | 2.86 | 5.72, 8.58, 11.44, 14.30 | 30/100 | 24453/25000 | 547/25000 | 2.1880% |
| 31 | UNDER 31 STRUCK | OVER 68 STRUCK | 2.77 | 5.54, 8.31, 11.08, 13.85 | 31/100 | 489459/500000 | 10541/500000 | 2.1082% |
| 32 | UNDER 32 STRUCK | OVER 67 STRUCK | 2.68 | 5.36, 8.04, 10.72, 13.40 | 32/100 | 15276/15625 | 349/15625 | 2.2336% |
| 33 | UNDER 33 STRUCK | OVER 66 STRUCK | 2.60 | 5.20, 7.80, 10.40, 13.00 | 33/100 | 24453/25000 | 547/25000 | 2.1880% |
| 34 | UNDER 34 STRUCK | OVER 65 STRUCK | 2.52 | 5.04, 7.56, 10.08, 12.60 | 34/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 35 | UNDER 35 STRUCK | OVER 64 STRUCK | 2.45 | 4.90, 7.35, 9.80, 12.25 | 35/100 | 19551/20000 | 449/20000 | 2.2450% |
| 36 | UNDER 36 STRUCK | OVER 63 STRUCK | 2.38 | 4.76, 7.14, 9.52, 11.90 | 36/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 37 | UNDER 37 STRUCK | OVER 62 STRUCK | 2.32 | 4.64, 6.96, 9.28, 11.60 | 37/100 | 61161/62500 | 1339/62500 | 2.1424% |
| 38 | UNDER 38 STRUCK | OVER 61 STRUCK | 2.26 | 4.52, 6.78, 9.04, 11.30 | 38/100 | 122379/125000 | 2621/125000 | 2.0968% |
| 39 | UNDER 39 STRUCK | OVER 60 STRUCK | 2.20 | 4.40, 6.60, 8.80, 11.00 | 39/100 | 24453/25000 | 547/25000 | 2.1880% |
| 40 | UNDER 40 STRUCK | OVER 59 STRUCK | 2.14 | 4.28, 6.42, 8.56, 10.70 | 40/100 | 6099/6250 | 151/6250 | 2.4160% |
| 41 | UNDER 41 STRUCK | OVER 58 STRUCK | 2.09 | 4.18, 6.27, 8.36, 10.45 | 41/100 | 488433/500000 | 11567/500000 | 2.3134% |
| 42 | UNDER 42 STRUCK | OVER 57 STRUCK | 2.04 | 4.08, 6.12, 8.16, 10.20 | 42/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 43 | UNDER 43 STRUCK | OVER 56 STRUCK | 1.99 | 3.98, 5.97, 7.96, 9.95 | 43/100 | 487749/500000 | 12251/500000 | 2.4502% |
| 44 | UNDER 44 STRUCK | OVER 55 STRUCK | 1.95 | 3.90, 5.85, 7.80, 9.75 | 44/100 | 24453/25000 | 547/25000 | 2.1880% |
| 45 | UNDER 45 STRUCK | OVER 54 STRUCK | 1.91 | 3.82, 5.73, 7.64, 9.55 | 45/100 | 97983/100000 | 2017/100000 | 2.0170% |
| 46 | UNDER 46 STRUCK | OVER 53 STRUCK | 1.86 | 3.72, 5.58, 7.44, 9.30 | 46/100 | 121923/125000 | 3077/125000 | 2.4616% |
| 47 | UNDER 47 STRUCK | OVER 52 STRUCK | 1.82 | 3.64, 5.46, 7.28, 9.10 | 47/100 | 243789/250000 | 6211/250000 | 2.4844% |
| 48 | UNDER 48 STRUCK | OVER 51 STRUCK | 1.79 | 3.58, 5.37, 7.16, 8.95 | 48/100 | 30609/31250 | 641/31250 | 2.0512% |
| 49 | UNDER 49 STRUCK | OVER 50 STRUCK | 1.75 | 3.50, 5.25, 7.00, 8.75 | 49/100 | 19551/20000 | 449/20000 | 2.2450% |
| 50 | UNDER 50 STRUCK | OVER 49 STRUCK | 1.71 | 3.42, 5.13, 6.84, 8.55 | 50/100 | 9747/10000 | 253/10000 | 2.5300% |
| 51 | UNDER 51 STRUCK | OVER 48 STRUCK | 1.68 | 3.36, 5.04, 6.72, 8.40 | 51/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 52 | UNDER 52 STRUCK | OVER 47 STRUCK | 1.65 | 3.30, 4.95, 6.60, 8.25 | 52/100 | 24453/25000 | 547/25000 | 2.1880% |
| 53 | UNDER 53 STRUCK | OVER 46 STRUCK | 1.62 | 3.24, 4.86, 6.48, 8.10 | 53/100 | 244701/250000 | 5299/250000 | 2.1196% |
| 54 | UNDER 54 STRUCK | OVER 45 STRUCK | 1.59 | 3.18, 4.77, 6.36, 7.95 | 54/100 | 244701/250000 | 5299/250000 | 2.1196% |
| 55 | UNDER 55 STRUCK | OVER 44 STRUCK | 1.56 | 3.12, 4.68, 6.24, 7.80 | 55/100 | 24453/25000 | 547/25000 | 2.1880% |
| 56 | UNDER 56 STRUCK | OVER 43 STRUCK | 1.53 | 3.06, 4.59, 6.12, 7.65 | 56/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 57 | UNDER 57 STRUCK | OVER 42 STRUCK | 1.50 | 3.00, 4.50, 6.00, 7.50 | 57/100 | 9747/10000 | 253/10000 | 2.5300% |
| 58 | UNDER 58 STRUCK | OVER 41 STRUCK | 1.48 | 2.96, 4.44, 5.92, 7.40 | 58/100 | 61161/62500 | 1339/62500 | 2.1424% |
| 59 | UNDER 59 STRUCK | OVER 40 STRUCK | 1.45 | 2.90, 4.35, 5.80, 7.25 | 59/100 | 97527/100000 | 2473/100000 | 2.4730% |
| 60 | UNDER 60 STRUCK | OVER 39 STRUCK | 1.43 | 2.86, 4.29, 5.72, 7.15 | 60/100 | 24453/25000 | 547/25000 | 2.1880% |
| 61 | UNDER 61 STRUCK | OVER 38 STRUCK | 1.40 | 2.80, 4.20, 5.60, 7.00 | 61/100 | 24339/25000 | 661/25000 | 2.6440% |
| 62 | UNDER 62 STRUCK | OVER 37 STRUCK | 1.38 | 2.76, 4.14, 5.52, 6.90 | 62/100 | 121923/125000 | 3077/125000 | 2.4616% |
| 63 | UNDER 63 STRUCK | OVER 36 STRUCK | 1.36 | 2.72, 4.08, 5.44, 6.80 | 63/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 64 | UNDER 64 STRUCK | OVER 35 STRUCK | 1.34 | 2.68, 4.02, 5.36, 6.70 | 64/100 | 15276/15625 | 349/15625 | 2.2336% |
| 65 | UNDER 65 STRUCK | OVER 34 STRUCK | 1.32 | 2.64, 3.96, 5.28, 6.60 | 65/100 | 24453/25000 | 547/25000 | 2.1880% |
| 66 | UNDER 66 STRUCK | OVER 33 STRUCK | 1.30 | 2.60, 3.90, 5.20, 6.50 | 66/100 | 24453/25000 | 547/25000 | 2.1880% |
| 67 | UNDER 67 STRUCK | OVER 32 STRUCK | 1.28 | 2.56, 3.84, 5.12, 6.40 | 67/100 | 15276/15625 | 349/15625 | 2.2336% |
| 68 | UNDER 68 STRUCK | OVER 31 STRUCK | 1.26 | 2.52, 3.78, 5.04, 6.30 | 68/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 69 | UNDER 69 STRUCK | OVER 30 STRUCK | 1.24 | 2.48, 3.72, 4.96, 6.20 | 69/100 | 121923/125000 | 3077/125000 | 2.4616% |
| 70 | UNDER 70 STRUCK | OVER 29 STRUCK | 1.22 | 2.44, 3.66, 4.88, 6.10 | 70/100 | 24339/25000 | 661/25000 | 2.6440% |
| 71 | UNDER 71 STRUCK | OVER 28 STRUCK | 1.21 | 2.42, 3.63, 4.84, 6.05 | 71/100 | 489687/500000 | 10313/500000 | 2.0626% |
| 72 | UNDER 72 STRUCK | OVER 27 STRUCK | 1.19 | 2.38, 3.57, 4.76, 5.95 | 72/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 73 | UNDER 73 STRUCK | OVER 26 STRUCK | 1.17 | 2.34, 3.51, 4.68, 5.85 | 73/100 | 486837/500000 | 13163/500000 | 2.6326% |
| 74 | UNDER 74 STRUCK | OVER 25 STRUCK | 1.16 | 2.32, 3.48, 4.64, 5.80 | 74/100 | 61161/62500 | 1339/62500 | 2.1424% |
| 75 | UNDER 75 STRUCK | OVER 24 STRUCK | 1.14 | 2.28, 3.42, 4.56, 5.70 | 75/100 | 9747/10000 | 253/10000 | 2.5300% |
| 76 | UNDER 76 STRUCK | OVER 23 STRUCK | 1.13 | 2.26, 3.39, 4.52, 5.65 | 76/100 | 122379/125000 | 2621/125000 | 2.0968% |
| 77 | UNDER 77 STRUCK | OVER 22 STRUCK | 1.11 | 2.22, 3.33, 4.44, 5.55 | 77/100 | 487179/500000 | 12821/500000 | 2.5642% |
| 78 | UNDER 78 STRUCK | OVER 21 STRUCK | 1.10 | 2.20, 3.30, 4.40, 5.50 | 78/100 | 24453/25000 | 547/25000 | 2.1880% |
| 79 | UNDER 79 STRUCK | OVER 20 STRUCK | 1.08 | 2.16, 3.24, 4.32, 5.40 | 79/100 | 121581/125000 | 3419/125000 | 2.7352% |
| 80 | UNDER 80 STRUCK | OVER 19 STRUCK | 1.07 | 2.14, 3.21, 4.28, 5.35 | 80/100 | 6099/6250 | 151/6250 | 2.4160% |
| 81 | UNDER 81 STRUCK | OVER 18 STRUCK | 1.06 | 2.12, 3.18, 4.24, 5.30 | 81/100 | 244701/250000 | 5299/250000 | 2.1196% |
| 82 | UNDER 82 STRUCK | OVER 17 STRUCK | 1.04 | 2.08, 3.12, 4.16, 5.20 | 82/100 | 30381/31250 | 869/31250 | 2.7808% |
| 83 | UNDER 83 STRUCK | OVER 16 STRUCK | 1.03 | 2.06, 3.09, 4.12, 5.15 | 83/100 | 487293/500000 | 12707/500000 | 2.5414% |
| 84 | UNDER 84 STRUCK | OVER 15 STRUCK | 1.02 | 2.04, 3.06, 4.08, 5.10 | 84/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 85 | UNDER 85 STRUCK | OVER 14 STRUCK | 1.01 | 2.02, 3.03, 4.04, 5.05 | 85/100 | 97869/100000 | 2131/100000 | 2.1310% |
<!-- par:vane:struck:end -->

### STORM

<!-- par:vane:storm:start -->
| Marks n | UNDER | OVER | Returns × | Struck returns × | Wins with chance | Return per unit | C per unit | C |
| ---: | --- | --- | ---: | --- | --- | --- | --- | ---: |
| 5 | UNDER 5 STORM | OVER 94 STORM | 16.47 | 82.35, 164.70, 411.75, 823.50 | 5/100 | 195993/200000 | 4007/200000 | 2.0035% |
| 6 | UNDER 6 STORM | OVER 93 STORM | 13.72 | 68.60, 137.20, 343.00, 686.00 | 6/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 7 | UNDER 7 STORM | OVER 92 STORM | 11.76 | 58.80, 117.60, 294.00, 588.00 | 7/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 8 | UNDER 8 STORM | OVER 91 STORM | 10.29 | 51.45, 102.90, 257.25, 514.50 | 8/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 9 | UNDER 9 STORM | OVER 90 STORM | 9.15 | 45.75, 91.50, 228.75, 457.50 | 9/100 | 195993/200000 | 4007/200000 | 2.0035% |
| 10 | UNDER 10 STORM | OVER 89 STORM | 8.23 | 41.15, 82.30, 205.75, 411.50 | 10/100 | 97937/100000 | 2063/100000 | 2.0630% |
| 11 | UNDER 11 STORM | OVER 88 STORM | 7.48 | 37.40, 74.80, 187.00, 374.00 | 11/100 | 244783/250000 | 5217/250000 | 2.0868% |
| 12 | UNDER 12 STORM | OVER 87 STORM | 6.86 | 34.30, 68.60, 171.50, 343.00 | 12/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 13 | UNDER 13 STORM | OVER 86 STORM | 6.33 | 31.65, 63.30, 158.25, 316.50 | 13/100 | 979251/1000000 | 20749/1000000 | 2.0749% |
| 14 | UNDER 14 STORM | OVER 85 STORM | 5.88 | 29.40, 58.80, 147.00, 294.00 | 14/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 15 | UNDER 15 STORM | OVER 84 STORM | 5.49 | 27.45, 54.90, 137.25, 274.50 | 15/100 | 195993/200000 | 4007/200000 | 2.0035% |
| 16 | UNDER 16 STORM | OVER 83 STORM | 5.14 | 25.70, 51.40, 128.50, 257.00 | 16/100 | 30583/31250 | 667/31250 | 2.1344% |
| 17 | UNDER 17 STORM | OVER 82 STORM | 4.84 | 24.20, 48.40, 121.00, 242.00 | 17/100 | 244783/250000 | 5217/250000 | 2.0868% |
| 18 | UNDER 18 STORM | OVER 81 STORM | 4.57 | 22.85, 45.70, 114.25, 228.50 | 18/100 | 489447/500000 | 10553/500000 | 2.1106% |
| 19 | UNDER 19 STORM | OVER 80 STORM | 4.33 | 21.65, 43.30, 108.25, 216.50 | 19/100 | 979013/1000000 | 20987/1000000 | 2.0987% |
| 20 | UNDER 20 STORM | OVER 79 STORM | 4.11 | 20.55, 41.10, 102.75, 205.50 | 20/100 | 48909/50000 | 1091/50000 | 2.1820% |
| 21 | UNDER 21 STORM | OVER 78 STORM | 3.92 | 19.60, 39.20, 98.00, 196.00 | 21/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 22 | UNDER 22 STORM | OVER 77 STORM | 3.74 | 18.70, 37.40, 93.50, 187.00 | 22/100 | 244783/250000 | 5217/250000 | 2.0868% |
| 23 | UNDER 23 STORM | OVER 76 STORM | 3.58 | 17.90, 35.80, 89.50, 179.00 | 23/100 | 489923/500000 | 10077/500000 | 2.0154% |
| 24 | UNDER 24 STORM | OVER 75 STORM | 3.43 | 17.15, 34.30, 85.75, 171.50 | 24/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 25 | UNDER 25 STORM | OVER 74 STORM | 3.29 | 16.45, 32.90, 82.25, 164.50 | 25/100 | 39151/40000 | 849/40000 | 2.1225% |
| 26 | UNDER 26 STORM | OVER 73 STORM | 3.16 | 15.80, 31.60, 79.00, 158.00 | 26/100 | 122213/125000 | 2787/125000 | 2.2296% |
| 27 | UNDER 27 STORM | OVER 72 STORM | 3.05 | 15.25, 30.50, 76.25, 152.50 | 27/100 | 195993/200000 | 4007/200000 | 2.0035% |
| 28 | UNDER 28 STORM | OVER 71 STORM | 2.94 | 14.70, 29.40, 73.50, 147.00 | 28/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 29 | UNDER 29 STORM | OVER 70 STORM | 2.83 | 14.15, 28.30, 70.75, 141.50 | 29/100 | 976633/1000000 | 23367/1000000 | 2.3367% |
| 30 | UNDER 30 STORM | OVER 69 STORM | 2.74 | 13.70, 27.40, 68.50, 137.00 | 30/100 | 48909/50000 | 1091/50000 | 2.1820% |
| 31 | UNDER 31 STORM | OVER 68 STORM | 2.65 | 13.25, 26.50, 66.25, 132.50 | 31/100 | 195517/200000 | 4483/200000 | 2.2415% |
| 32 | UNDER 32 STORM | OVER 67 STORM | 2.57 | 12.85, 25.70, 64.25, 128.50 | 32/100 | 30583/31250 | 667/31250 | 2.1344% |
| 33 | UNDER 33 STORM | OVER 66 STORM | 2.49 | 12.45, 24.90, 62.25, 124.50 | 33/100 | 977823/1000000 | 22177/1000000 | 2.2177% |
| 34 | UNDER 34 STORM | OVER 65 STORM | 2.42 | 12.10, 24.20, 60.50, 121.00 | 34/100 | 244783/250000 | 5217/250000 | 2.0868% |
| 35 | UNDER 35 STORM | OVER 64 STORM | 2.35 | 11.75, 23.50, 58.75, 117.50 | 35/100 | 39151/40000 | 849/40000 | 2.1225% |
| 36 | UNDER 36 STORM | OVER 63 STORM | 2.28 | 11.40, 22.80, 57.00, 114.00 | 36/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 37 | UNDER 37 STORM | OVER 62 STORM | 2.22 | 11.10, 22.20, 55.50, 111.00 | 37/100 | 488733/500000 | 11267/500000 | 2.2534% |
| 38 | UNDER 38 STORM | OVER 61 STORM | 2.16 | 10.80, 21.60, 54.00, 108.00 | 38/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 39 | UNDER 39 STORM | OVER 60 STORM | 2.11 | 10.55, 21.10, 52.75, 105.50 | 39/100 | 979251/1000000 | 20749/1000000 | 2.0749% |
| 40 | UNDER 40 STORM | OVER 59 STORM | 2.05 | 10.25, 20.50, 51.25, 102.50 | 40/100 | 4879/5000 | 121/5000 | 2.4200% |
| 41 | UNDER 41 STORM | OVER 58 STORM | 2.00 | 10.00, 20.00, 50.00, 100.00 | 41/100 | 4879/5000 | 121/5000 | 2.4200% |
| 42 | UNDER 42 STORM | OVER 57 STORM | 1.96 | 9.80, 19.60, 49.00, 98.00 | 42/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 43 | UNDER 43 STORM | OVER 56 STORM | 1.91 | 9.55, 19.10, 47.75, 95.50 | 43/100 | 977347/1000000 | 22653/1000000 | 2.2653% |
| 44 | UNDER 44 STORM | OVER 55 STORM | 1.87 | 9.35, 18.70, 46.75, 93.50 | 44/100 | 244783/250000 | 5217/250000 | 2.0868% |
| 45 | UNDER 45 STORM | OVER 54 STORM | 1.83 | 9.15, 18.30, 45.75, 91.50 | 45/100 | 195993/200000 | 4007/200000 | 2.0035% |
| 46 | UNDER 46 STORM | OVER 53 STORM | 1.79 | 8.95, 17.90, 44.75, 89.50 | 46/100 | 489923/500000 | 10077/500000 | 2.0154% |
| 47 | UNDER 47 STORM | OVER 52 STORM | 1.75 | 8.75, 17.50, 43.75, 87.50 | 47/100 | 39151/40000 | 849/40000 | 2.1225% |
| 48 | UNDER 48 STORM | OVER 51 STORM | 1.71 | 8.55, 17.10, 42.75, 85.50 | 48/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 49 | UNDER 49 STORM | OVER 50 STORM | 1.68 | 8.40, 16.80, 42.00, 84.00 | 49/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 50 | UNDER 50 STORM | OVER 49 STORM | 1.64 | 8.20, 16.40, 41.00, 82.00 | 50/100 | 4879/5000 | 121/5000 | 2.4200% |
| 51 | UNDER 51 STORM | OVER 48 STORM | 1.61 | 8.05, 16.10, 40.25, 80.50 | 51/100 | 977109/1000000 | 22891/1000000 | 2.2891% |
| 52 | UNDER 52 STORM | OVER 47 STORM | 1.58 | 7.90, 15.80, 39.50, 79.00 | 52/100 | 122213/125000 | 2787/125000 | 2.2296% |
| 53 | UNDER 53 STORM | OVER 46 STORM | 1.55 | 7.75, 15.50, 38.75, 77.50 | 53/100 | 195517/200000 | 4483/200000 | 2.2415% |
| 54 | UNDER 54 STORM | OVER 45 STORM | 1.52 | 7.60, 15.20, 38.00, 76.00 | 54/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 55 | UNDER 55 STORM | OVER 44 STORM | 1.49 | 7.45, 14.90, 37.25, 74.50 | 55/100 | 195041/200000 | 4959/200000 | 2.4795% |
| 56 | UNDER 56 STORM | OVER 43 STORM | 1.47 | 7.35, 14.70, 36.75, 73.50 | 56/100 | 122451/125000 | 2549/125000 | 2.0392% |
| 57 | UNDER 57 STORM | OVER 42 STORM | 1.44 | 7.20, 14.40, 36.00, 72.00 | 57/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 58 | UNDER 58 STORM | OVER 41 STORM | 1.41 | 7.05, 14.10, 35.25, 70.50 | 58/100 | 486591/500000 | 13409/500000 | 2.6818% |
| 59 | UNDER 59 STORM | OVER 40 STORM | 1.39 | 6.95, 13.90, 34.75, 69.50 | 59/100 | 975919/1000000 | 24081/1000000 | 2.4081% |
| 60 | UNDER 60 STORM | OVER 39 STORM | 1.37 | 6.85, 13.70, 34.25, 68.50 | 60/100 | 48909/50000 | 1091/50000 | 2.1820% |
| 61 | UNDER 61 STORM | OVER 38 STORM | 1.35 | 6.75, 13.50, 33.75, 67.50 | 61/100 | 195993/200000 | 4007/200000 | 2.0035% |
| 62 | UNDER 62 STORM | OVER 37 STORM | 1.32 | 6.60, 13.20, 33.00, 66.00 | 62/100 | 121737/125000 | 3263/125000 | 2.6104% |
| 63 | UNDER 63 STORM | OVER 36 STORM | 1.30 | 6.50, 13.00, 32.50, 65.00 | 63/100 | 97461/100000 | 2539/100000 | 2.5390% |
| 64 | UNDER 64 STORM | OVER 35 STORM | 1.28 | 6.40, 12.80, 32.00, 64.00 | 64/100 | 15232/15625 | 393/15625 | 2.5152% |
| 65 | UNDER 65 STORM | OVER 34 STORM | 1.26 | 6.30, 12.60, 31.50, 63.00 | 65/100 | 97461/100000 | 2539/100000 | 2.5390% |
| 66 | UNDER 66 STORM | OVER 33 STORM | 1.24 | 6.20, 12.40, 31.00, 62.00 | 66/100 | 121737/125000 | 3263/125000 | 2.6104% |
| 67 | UNDER 67 STORM | OVER 32 STORM | 1.22 | 6.10, 12.20, 30.50, 61.00 | 67/100 | 486353/500000 | 13647/500000 | 2.7294% |
| 68 | UNDER 68 STORM | OVER 31 STORM | 1.21 | 6.05, 12.10, 30.25, 60.50 | 68/100 | 244783/250000 | 5217/250000 | 2.0868% |
| 69 | UNDER 69 STORM | OVER 30 STORM | 1.19 | 5.95, 11.90, 29.75, 59.50 | 69/100 | 977109/1000000 | 22891/1000000 | 2.2891% |
| 70 | UNDER 70 STORM | OVER 29 STORM | 1.17 | 5.85, 11.70, 29.25, 58.50 | 70/100 | 97461/100000 | 2539/100000 | 2.5390% |
| 71 | UNDER 71 STORM | OVER 28 STORM | 1.15 | 5.75, 11.50, 28.75, 57.50 | 71/100 | 194327/200000 | 5673/200000 | 2.8365% |
| 72 | UNDER 72 STORM | OVER 27 STORM | 1.14 | 5.70, 11.40, 28.50, 57.00 | 72/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 73 | UNDER 73 STORM | OVER 26 STORM | 1.12 | 5.60, 11.20, 28.00, 56.00 | 73/100 | 60809/62500 | 1691/62500 | 2.7056% |
| 74 | UNDER 74 STORM | OVER 25 STORM | 1.11 | 5.55, 11.10, 27.75, 55.50 | 74/100 | 488733/500000 | 11267/500000 | 2.2534% |
| 75 | UNDER 75 STORM | OVER 24 STORM | 1.09 | 5.45, 10.90, 27.25, 54.50 | 75/100 | 38913/40000 | 1087/40000 | 2.7175% |
| 76 | UNDER 76 STORM | OVER 23 STORM | 1.08 | 5.40, 10.80, 27.00, 54.00 | 76/100 | 61047/62500 | 1453/62500 | 2.3248% |
| 77 | UNDER 77 STORM | OVER 22 STORM | 1.06 | 5.30, 10.60, 26.50, 53.00 | 77/100 | 485639/500000 | 14361/500000 | 2.8722% |
| 78 | UNDER 78 STORM | OVER 21 STORM | 1.05 | 5.25, 10.50, 26.25, 52.50 | 78/100 | 97461/100000 | 2539/100000 | 2.5390% |
| 79 | UNDER 79 STORM | OVER 20 STORM | 1.04 | 5.20, 10.40, 26.00, 52.00 | 79/100 | 122213/125000 | 2787/125000 | 2.2296% |
| 80 | UNDER 80 STORM | OVER 19 STORM | 1.02 | 5.10, 10.20, 25.50, 51.00 | 80/100 | 6069/6250 | 181/6250 | 2.8960% |
| 81 | UNDER 81 STORM | OVER 18 STORM | 1.01 | 5.05, 10.10, 25.25, 50.50 | 81/100 | 973539/1000000 | 26461/1000000 | 2.6461% |
<!-- par:vane:storm:end -->

## The spread (OFTEN; MECHANICS 3.9, rule 1)

OFTEN is not a new bet: it is a book of three CALM sides, **OVER 24, OVER 49 and OVER 74** (ids 124, 149, 174; `vane::SPREAD`), a third of the stake on each (`vane::spread`). Each third must be a whole number of 0.01 MINE from 0.1 MINE, so a spread's stake is a whole number of **0.03 MINE from 0.30 MINE**. Its rings stand at 24, 49 and 74 on the glass. On the 100 marks, in four runs of 25:

| Marks | Rings passed | Returns, of the whole stake | Chance |
| --- | --- | --- | --- |
| 0 to 24 | none | 0 | 25/100 |
| 25 to 49 | OVER 24 (×1.30) | 13/30 (0.43) | 25/100 |
| 50 to 74 | and OVER 49 (×1.96) | 163/150 (1.09) | 25/100 |
| 75 to 99 | and OVER 74 (×3.92) | 359/150 (2.39) | 25/100 |

<!-- par:vane:spread:start -->
| Book | Bets | C per unit | C |
| --- | --- | --- | ---: |
| OFTEN | OVER 24, OVER 49, OVER 74, a third each | 13/600 | 2.1667% |
<!-- par:vane:spread:end -->

C is the mean of its three bets' (1/40, 1/50, 1/50), 13/600. It returns something on 75 rounds in 100, and less than its stake on a third of those (marks 25 to 49): a Glow, not a win. Its worst case is ×2.39 less the stake, 1.3933 of the stake. The par test settles it on every mark and every strike of both tables (no strike moves it) and proves its C, and the node test plays it.

## One way to play (`lane/vane-simple`)

The screen offers no temper choice. The player sets the line and taps above or below it, and a tap writes the calm ids `U:t`, `O:t`. Now and then a round is the storm's — the sky announces it at rest, before the first stake — and that round's same taps write and settle on the STORM table (`mechanic/DESIGN.md`). STRUCK and OFTEN stay in the catalogue — the parent compares the proven catalogue whole — but the screen never offers them; they live in the mechanic behind `?temper=`, for drivers.

**How often the storm is on.** `STORM_EVERY = 8`: one round in eight on average. The flag cannot ride the round's own draw — on chain the bet kinds are committed before the record exists — so it is drawn at rest, before the round's first stake, from the frame's seeded stream at the round's index (`stormOn(seed, round)` in `mechanic/temperlaw.js`). Deterministic under `?seed=`; `check-law.mjs` counts it inside four standard errors of 1/8 over a hundred thousand rounds. Eight is pacing, not economics: the blend below is in the band at any rate, so the number is set where the storm stays rare enough to be the game's one event and often enough that a short sitting meets it.

**The blend stays inside the band.** A committed bet keeps its own table's C whatever the sky does, so the expected cost of a book is the stake-weighted mean of its bets' rows — for the same side taken in both weathers, `(7/8)·C_calm + (1/8)·C_storm`. Both tables already sit in the spec's band (0, 5%]: CALM 2.00% to 2.82%, STORM 2.0035% to 2.8960%, so the blend of any book does too. Worked example, OVER 62 (37 marks): `7/8 × 2.32% + 1/8 × 2.2534% = 2.3117%`.

## What differs from the study (MECHANICS 3.9)

Recomputed exactly here; the study's figures were its author's scripts.

| The study | Exactly | Why |
| --- | --- | --- |
| STRUCK and STORM pays `⌊490000/(57n)⌋`, `⌊980000/(119n)⌋` | The same | Kept |
| STRUCK one round in 12.5, ×2 to ×5 at 10, 6, 3, 1 of 20; STORM one in 50, ×5, ×10, ×25, ×50 at 12, 5, 2, 1 | The same | Kept |
| At the 50 line: ×1.71 (2.530%), ×1.64 (2.420%) | The same: 253/10,000 and 121/5,000 | Kept |
| STORM on "sides of 5 to 97 marks" | 5 to 81 | 82 to 97 marks would pay ×1.00 down to ×0.84 when they win: not a win, never struck, and a loss dressed as one. STRUCK likewise stops at 85 (86 to 97 would pay ×0.99 to ×0.88) |
| STRUCK C "2.006% to 2.940%" | 2.0056% to 2.7808% | The study's top, 2.940%, is the ×0.99 side of 86 marks, cut above |
| STORM C "2.004% to 3.039%" | 2.0035% to 2.8960% | The study's top, 3.039%, is the ×0.84 side of 97 marks, cut above |
| STORM's top return ×823.5 | ×823.50 (STORM UNDER 5, OVER 94) | Kept; a side of 4 marks would pass the cap |
| Long shots: STORM 40 marks or fewer, STRUCK 4 or fewer | The same | Kept |
| OFTEN returns 0, 0.43, 1.09, 2.39 at C 2.167% | 0, 13/30, 163/150, 359/150 at C 13/600 | Kept, exactly |
| Spread per round at the 50 line: 0.98, 1.17, 2.55 | 0.98, 1.17, 2.55 (standard deviations of 1.96 × Bernoulli(1/2); 1.71 × the STRUCK law; 1.64 × the STORM law) | Kept |

No pay moved from the study's formula, so the expected cost lands where the study's tuning table puts it; what moved is which sides each temper offers.

## What a client reads to stage a round

- **The catalogue** (`casinoCatalogue`, `describe`): each bet's `kind`, `label` (`Under 50 struck (×1.71)`), `mnemonic` (`u50`, `u50-struck`, `u50-storm`), `ratio` (the unstruck pay less the stake, in hundredths), `edge` (C with the strike) and, for a tempered bet only, `temper`: 0 for STRUCK, 1 for STORM (a CALM bet has none). The game's `lightning` lists its two tables in that order: `chance` `[2, 25]` and `[1, 50]`, `multiples` with their `weight` (the wheel's cells, in order: STRUCK's 20 cells are ten ×2, six ×3, three ×4 and one ×5), `largest` and `mean` (57/50, 119/100). A page decodes a bet as `temper = kind div 200`, `calm = kind mod 200`, then UNDER `calm` or OVER `calm − 100`.
- **The settled record** (`recent`, `houseAccount`): `outcome`, one byte, the mark 0 to 99; `strike`, `[STRUCK's multiple, STORM's multiple]`, 1 for a table that did not strike, and empty for a book of CALM bets only; `returns`, each bet's return with its strike already applied (a bet reads `strike[temper]`). The open round's leaf carries `strike` too once its seed is drawn. Both strikes are drawn whatever the book holds, so a STRUCK-only book's record still says whether STORM struck that round.
- **The order to show it in.** The strike first (the light climbs to the cap; the cap flares; the wheel of that table's multiples stops on the multiple), then the mark. Anyone holding the proven seed works out both again: `draw::strikes(seed, round, &vane::TEMPERS)` and `Draws::new(seed, round, 0).int(100)`. Where a wheel's band stops within its multiple's cells, and how far the light overshoots, move no money: they are the page's looks (`Draws::looks`, HOUSE-API section 5), not part of this sheet.

## What a book earns

EDGE is credited at one per MINE of C, win or lose, at acceptance (EDGE-1, κ = 1). A book's C is the sum of its bets' C, held in 10^-18 MINE and rounded down once (`round::cost_of`). For example UNDER 50 at 1 MINE (2%), OVER 75 at 1 MINE (24 marks, ×4.08, C 1 − 24 × 408/10,000 = 2.08%), UNDER 25 at 5 MINE (2%) and OVER 95 at 1 MINE (4 marks, ×24.50, 2%) earn 0.02 + 0.0208 + 0.10 + 0.02 = 0.1608 EDGE.

## The worst case

A book's most profit is its best over the 100 marks (`Game::outcomes`, the default `Game::worst`), its bets netted: UNDER 50 and OVER 49 never both win. The largest CALM return is ×98 (one mark), under the long-shot line of 100, so no book of CALM sides is held to the long-shot share of capacity. A tempered book's worst case is its struck one ("The tempers", above).

## How the screen shows the law

A half dial of 100 marks under the vane, 0 at the left foot and 99 at the right. The marker the player drags is the line; the side taken is lit, and its arc is its chance: an arc of `n` marks is `n` in 100 of the dial. The multiple written on the lit arc is `x_n`, read from the chain's catalogue in the page (each row's `ratio` is `x_n − 1`), and its chance is worked out from the same row (`(1 − C) / x_n`), so both are the chain's figures. A tempered side's `ratio` is its unstruck pay; its chance is `(1 − C) / (pay × E)`, with `E` the table's `mean`.

The screen's taps offer CALM at rest and STORM when the sky carries it ("One way to play"); STRUCK and OFTEN are the catalogue's, never the player's to choose.
