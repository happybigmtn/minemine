# Equinox: par sheet

Equinox is the Adit's coin flip (`docs/design/CASINO-GAMES.md`, entry 4): the chain's game 109, flag bit 9, its rules module `chain/house/src/games/equinox.rs`. The mechanic is bitino's `coin_flip` (a side, a flip: its state machine only); the ladder, the ride and every payout are ours. The chain's figures are held to this file by `chain/house/tests/par_equinox.rs`, which reads the tables below.

## The law

A stone disc stands on its edge, one face DAY and one face NIGHT. Each flip is drawn by the chain's draw interface (`Draws::int(2)`: 0 DAY, 1 NIGHT, a 128-bit keccak word with exact rejection, so each face has chance exactly 1/2) from the seed of the view after the block of the step that shows it: the first flip from the block that accepted the book, a flip after TAKE from the block of the TAKE, a ridden flip from the block after the ride. Flips that follow one another with no choice between them are drawn in one step, in order. No flip is in readable state before its step; the round's only state is what it has shown (one byte a flip, one a choice), and a settled record's outcome is that, then `0xFF`.

**The ladder.** Rung `k`, 1 to 10, is worth **`m_k = ⌊196^k / 100^(k−1)⌋` hundredths** of the stake: 1.96^k to the hundredth, rounded down. A stake reaches rung `k` by `k` flips of its face in a row, with chance `1/2^k`. Rung 10, ×836.68, is the top: within the 1,000-times return.

**Bets.** DAY to rung `k` (bet id `k`) and NIGHT to rung `k` (bet id `10 + k`). A bet rides by itself on its face: it loses on the first flip of the other face, and at its rung it has reached `m_k`.

**Let it ride.** When a flip brings bets to their rung and the rung is below the top, the round waits for the player for twelve seconds: **TAKE** (`houseAct` 0) keeps what they reached; **RIDE DAY** (1) or **RIDE NIGHT** (2) puts the whole of every bet just reached on the next flip, on the face named, one rung higher. The next flip is the timeout rule's (`houseAct` 3), made in the next block. A choice not made in time is TAKE. A bet at the top is taken there. Bets still riding to a higher rung of their own ride on while the player chooses for the others.

## Expected cost, exactly (closed form)

**A bet to rung `k`** returns `m_k/100` with chance `1/2^k` and nothing otherwise:

> **C per unit = 1 − m_k / (100 · 2^k)**, credited at acceptance.

**A ride from rung `j`** stakes what the bet is worth, `m_j/100` per unit of its stake, on one flip that returns `m_{j+1}/100` with chance 1/2:

> **C of a ride per unit staked = m_j/100 − m_{j+1}/200 = (2 m_j − m_{j+1}) / 200**, credited when the ride is taken, before its flip is drawn.

So at every step the value at risk equals what is expected back plus the C credited for it, and by induction over the flips **every way of playing, by hand or not, credits exactly its expected cost**: for any policy, E[returned] + E[C credited] = staked. `chain/house/tests/par_equinox.rs` proves it by solving the best and the worst policy exactly (every TAKE and every ride on either face at every choice, every flip both ways, through the rules module) for single bets at every rung and for mixed books, and finds both equal to the stake to the last unit.

<!-- par:equinox:start -->
| Bets | Kinds | Returns × | Reaches its rung with chance | Return per unit | C per unit | C |
| --- | --- | ---: | --- | --- | --- | ---: |
| DAY 1 · NIGHT 1 | 1 · 11 | 1.96 | 1/2 | 49/50 | 1/50 | 2.000% |
| DAY 2 · NIGHT 2 | 2 · 12 | 3.84 | 1/4 | 24/25 | 1/25 | 4.000% |
| DAY 3 · NIGHT 3 | 3 · 13 | 7.52 | 1/8 | 47/50 | 3/50 | 6.000% |
| DAY 4 · NIGHT 4 | 4 · 14 | 14.75 | 1/16 | 59/64 | 5/64 | 7.812% |
| DAY 5 · NIGHT 5 | 5 · 15 | 28.92 | 1/32 | 723/800 | 77/800 | 9.625% |
| DAY 6 · NIGHT 6 | 6 · 16 | 56.69 | 1/64 | 5669/6400 | 731/6400 | 11.422% |
| DAY 7 · NIGHT 7 | 7 · 17 | 111.12 | 1/128 | 1389/1600 | 211/1600 | 13.188% |
| DAY 8 · NIGHT 8 | 8 · 18 | 217.79 | 1/256 | 21779/25600 | 3821/25600 | 14.926% |
| DAY 9 · NIGHT 9 | 9 · 19 | 426.87 | 1/512 | 42687/51200 | 8513/51200 | 16.627% |
| DAY 10 · NIGHT 10 | 10 · 20 | 836.68 | 1/1024 | 20917/25600 | 4683/25600 | 18.293% |
<!-- par:equinox:end -->

<!-- par:equinox-ride:start -->
| A ride from rung | Worth now × | Worth after × | C per unit staked | C of what rides |
| --- | ---: | ---: | --- | ---: |
| 1 to 2 | 1.96 | 3.84 | 1/25 | 2.041% |
| 2 to 3 | 3.84 | 7.52 | 2/25 | 2.083% |
| 3 to 4 | 7.52 | 14.75 | 29/200 | 1.928% |
| 4 to 5 | 14.75 | 28.92 | 29/100 | 1.966% |
| 5 to 6 | 28.92 | 56.69 | 23/40 | 1.988% |
| 6 to 7 | 56.69 | 111.12 | 113/100 | 1.993% |
| 7 to 8 | 111.12 | 217.79 | 89/40 | 2.002% |
| 8 to 9 | 217.79 | 426.87 | 871/200 | 2.000% |
| 9 to 10 | 426.87 | 836.68 | 853/100 | 1.998% |
<!-- par:equinox-ride:end -->

**Bets above 5% of their stake** (Revision 3 lists them by name): **DAY 3 to DAY 10 and NIGHT 3 to NIGHT 10**, 6.000% to 18.293%. Each is a run of flips at about 2% of what rides on each; a run of `k` costs `1 − m_k / 2^k`, which grows with `k`. DAY 1 and NIGHT 1 cost 2.000%, DAY 2 and NIGHT 2 4.000%. A ride costs 1.928% to 2.083% of what rides.

## The struck flip (MECHANICS 3.10)

Two kinds beside the ladder: **DAY STRUCK** (bet id 101) and **NIGHT STRUCK** (111). Each is one flip of its face that returns **×1.71**, under the game's one lightning table (`HOUSE-API.md` 5A; `equinox::TEMPERS`): **one round in 12.5 is struck** (chance 2/25), and a strike carries **×2, ×3, ×4 or ×5 with weights 10, 6, 3 and 1 of 20**. The strike is drawn by the house layer from the round's first seed, under its own step (`draw::STRIKE_STEP`), apart from the flip and whatever the book holds; the house multiplies the return of a struck bet that wins by it, and nothing else (`round::settle_struck`). The table's mean multiple over every round is **E = 23/25 + (2/25)(55/20) = 57/50**.

<!-- par:equinox-strike:start -->
| Multiple | Weight of 20 | Chance a round carries it | A win returns × |
| --- | ---: | --- | ---: |
| 1 (not struck) | | 23/25 | 1.71 |
| 2 | 10 | 1/25 | 3.42 |
| 3 | 6 | 3/125 | 5.13 |
| 4 | 3 | 3/250 | 6.84 |
| 5 | 1 | 1/250 | 8.55 |
<!-- par:equinox-strike:end -->

> **C per unit = 1 − (1/2) × (171/100) × (57/50) = 253/10,000**, credited at acceptance.

<!-- par:equinox-struck:start -->
| Bets | Kinds | Returns × | Wins with chance | Return per unit | C per unit | C |
| --- | --- | ---: | --- | --- | --- | ---: |
| DAY STRUCK · NIGHT STRUCK | 101 · 111 | 1.71 | 1/2 | 9747/10000 | 253/10000 | 2.530% |
<!-- par:equinox-struck:end -->

**It rides.** A struck bet that wins waits, as any win does, for TAKE or a ride; RIDE DAY and RIDE NIGHT ride it with every other bet just reached. It climbs its own ladder: rung 1 is ×1.71 and each rung is **`s_{k+1} = ⌊1.96 × s_k⌋` hundredths, before the strike**; a struck round returns its multiple times that. Its top is **rung 8, ×189.57**, which ×5 makes **×947.85**: the last within 1,000 times the stake. There it is taken by itself. A ride from rung `j` in a round struck with `m` (1 for not struck) stakes `m × s_j/100` per unit on one flip that returns `m × s_{j+1}/100` with chance 1/2:

> **C of a ride per unit staked = m × (2 s_j − s_{j+1}) / 200**, credited when the ride is taken, before its flip; `m` is the round's strike (`Draws::strikes` in `Game::act`).

<!-- par:equinox-struck-ride:start -->
| A ride from rung | Worth now × | Worth after × | C per unit staked, not struck | C of what rides | Worth after at ×5 |
| --- | ---: | ---: | --- | ---: | ---: |
| 1 to 2 | 1.71 | 3.35 | 7/200 | 2.047% | 16.75 |
| 2 to 3 | 3.35 | 6.56 | 7/100 | 2.090% | 32.80 |
| 3 to 4 | 6.56 | 12.85 | 27/200 | 2.058% | 64.25 |
| 4 to 5 | 12.85 | 25.18 | 13/50 | 2.023% | 125.90 |
| 5 to 6 | 25.18 | 49.35 | 101/200 | 2.006% | 246.75 |
| 6 to 7 | 49.35 | 96.72 | 99/100 | 2.006% | 483.60 |
| 7 to 8 | 96.72 | 189.57 | 387/200 | 2.001% | 947.85 |
<!-- par:equinox-struck-ride:end -->

The C of what rides is the same at every multiple: the multiple scales the worth at risk and the ride's C alike. So, as for the ladder, at every step the value at risk equals what is expected back plus the C credited for it, and **every way of playing a struck bet credits exactly its expected cost**, summed over the strike law: the player sees the strike before choosing, so the best and the worst policy may differ by multiple, and E[returned] + E[C credited] = staked holds over every multiple together. `chain/house/tests/par_equinox.rs` solves both policies for every multiple through `Game::act` (each ride's charges with the strike in its draws) and `round::settle_struck`, in big rationals, for single struck bets and for books that mix them with the ladder, and finds both equal to the stake.

**Its shape** (MECHANICS 5, Equinox's BIG): it wins on half of flips (and every multiple is on a win of a flip of even chance); a strike on 2/25 of rounds; spread of one flip taken at once, `sqrt(E[R²] − E[R]²)` with `E[R²] = (1/2)(1.71²)(E[m²])`, `E[m²] = 1.588`: **1.171** stakes. Its return arrives 80.7% in small pays (×1.71, not struck) and 19.3% in middle ones (×3.42 to ×8.55).

**What differs from the study, and why.**
- *Base pay, chance and C*: as the study: ×1.71, 1 in 12.5, 10/6/3/1, C 2.530% exactly (253/10,000; the study's figure survives exact arithmetic).
- *A ride's pay*: the study rides `⌊1.96 × what rides⌋` to the hundredth of the struck amount. The house layer applies the multiple to the round's final return (`HOUSE-API.md` 5A), so the floor is taken on the ladder before the strike: a struck ride returns `m × ⌊1.96 s_j⌋`, the same as the study's on the first ride and up to m − 1 hundredths less after (at ×5: 32.80 against the study's 32.83 on the second ride; 947.85 against 949.44 at the top). A ride's C of what rides is 2.001% to 2.090%, as the study's "2% (the floor adds at most a hundredth)".
- *Where a ride stops*: the study rides "while the result stays within 1,000 times the stake", which would let a flip not struck ride nine times, to ×728.23, and a ×2 eight times, to ×744.19 (×3, ×4 and ×5 ride seven times there too). The house holds a bet's catalogue top (`pays + 1`, 190) times its table's largest multiple (5) to 1,000 (`round::check`, `rules::lightning_ok`), one top for every multiple; so every struck bet stops at rung 8, seven rides, as the study's ×5 does ("from ×8.55 there are seven rides"). A ×1 struck bet's top is ×189.57, a ×2's ×379.14.

**Bets above 5% of their stake**: none of the struck kinds (2.530%); a ride of one costs 2.001% to 2.090% of what rides.

**The limits.** A struck bet's best win before the strike is rung 8, `pays` 189 (×189.57 rounded up, so 190 × 5 = 950 ≤ 1,000), so it is a long shot as every Equinox book is. The quote reserves the struck worst case as `round::struck_worst` gives it for a round of many steps: the largest multiple (5) times the most the book returns unstruck (`Game::worst`, one face's bets each at its own ladder's top), less the stake. For a book of struck bets alone that is exact: one face's struck bets at ×947.85. For a book that mixes the ladder and the struck kinds it multiplies the ladder's bets by 5 too, which they are never struck by, so it over-reserves; and a mix with a large calm part is refused `house/stake` by the kernel's 1,000-times bound on the whole book (DAY 1 beside DAY STRUCK at 1 MINE each: 5 × 1,026.25 − 2 > 999 × 2). A book of struck bets of both faces, or one with only a small calm part, is taken.

**What a client reads to stage it.**
- *The catalogue* (`casinoCatalogue(109)`, `describe`): `lightning`, the one table (chance `2/25`, multiples 2, 3, 4, 5 with weights 10, 6, 3, 1, its largest 5 and its mean `57/50`); each bet's `temper` (0 for 101 and 111, none for the ladder); the struck rows' `ratio` (71:100, the ×1.71 a win returns before the strike) and `edge` 253/10,000.
- *The open round* (leaf `B`+`r`): `strike`, one multiple (1 for not struck), drawn with its first flip: shown before the flip falls (the coin standing on its edge while the band of hours runs and slows). Its `shown`: one byte a flip (0, 1), one a choice (`0x10` + choice), as before.
- *The settled record* (leaf `B`+`l`): `strike`, the `outcome` (flips and choices, then `0xFF`), and `returns`, which already carry the multiple.
- *The replay*: `view::equinox_struck(bets, shown, strike)` (in `mine_house`): each lamp's `struck`, `worth`, `next` and `back` times the multiple, `rideEdge` at the multiple, the round's `strike` and `cost` with every struck ride's C. The page's `casinoEquinox(bets, shown)` is `view::equinox`, with no strike: a struck lamp's figures there are before the strike, and `cost` prices its rides unstruck. A page export taking the strike (`casinoEquinoxStruck`, `chain/web`) is the page lane's.
- *Looks* (`Draws::looks`): the lean of the coin and where the band of hours stops are not drawn by the chain; the page takes them from the round's seed by that rule.

## Rounding

`m_k` is a whole number of hundredths and every stake a whole number of 0.01 MINE (10^16 units), so a bet's return `stake × m_k / 100` is a whole number of units: nothing is rounded away. The C of a book at acceptance and of each ride is summed exactly by `round::cost_of` and rounded down once to 10^-18 of a unit.

## What a book earns

EDGE is credited at one per MINE of C, win or lose (EDGE-1, κ = 1): the bets' C at acceptance, and each ride's C when it is taken. For example DAY 1 at 1 MINE, NIGHT 1 at 1 MINE, DAY 3 at 1 MINE and NIGHT 2 at 1 MINE earn 0.02 + 0.02 + 0.06 + 0.04 = 0.14 EDGE at acceptance; a DAY 1 that wins and is ridden on to rung 2 earns 0.04 more.

## The worst case

Any bet may be ridden by hand to the top, so a book's most profit is the stake of the face with more on it at ×836.68, less the whole stake: the first flip loses every bet of the other face (`Game::worst`). The stake never grows (a ride stakes what the bet has won, not more MINE). Every bet's best win is the top rung's, above 100 times, so every Equinox book is a long shot, held to A1 at 0.5% of capacity, and its largest stake is the house's headroom over 835.68 per unit.

## How the screen shows the law

The disc and its two equal landings, DAY and NIGHT: equal landings, equal chance. Above it a ladder of ten lamps, each with its rung's true return and chance (1 in 2, 1 in 4 … 1 in 1,024), each a bet; the last twelve flips as beads of day and night. On a win the gold control becomes LET IT RIDE with what the next rung returns. Every figure is read from the chain's catalogue in the page (each row's `ratio` is `m_k − 1`, its `edge` the row's C) or replayed from the round by the chain's rules (`casinoEquinox`).
