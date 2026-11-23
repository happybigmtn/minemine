# Pour: par sheet

Pour is the Adit's Sic Bo (`docs/design/CASINO-GAMES.md`, entry 7): game 107 on the chain (flag bit 7), a round of one draw. Its rules are `chain/house/src/games/pour.rs`. The mechanic follows bitino's `sic_bo` (bets set, then one roll of three dice, every bet settled on it); **the paytable is ours**, authored with a house edge on every bet, and bitino's payout grid and RNG are not used. `chain/house/tests/par_pour.rs` reads the table below and holds the chain to it.

## The round

Three basins each fill to a level from 1 to 6, in turn, and pour into one measuring column marked 3 to 18. Each level is one draw of the chain's draw interface (`Draws::int(6) + 1`: a 128-bit keccak word of the step's own seed with exact rejection), from the seed of the view after the block that accepted the book. All 6 × 6 × 6 = 216 ordered pours are equally likely. The record keeps the three levels in pour order (and, for a book with a BRIGHT TOTAL bet, the round's three bands after them: "Bright bands" below).

## The ways

| Total | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 | 16 | 17 | 18 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Ways in 216 | 1 | 3 | 6 | 10 | 15 | 21 | 25 | 27 | 27 | 25 | 21 | 15 | 10 | 6 | 3 | 1 |

The column's marks are drawn as wide as these ways. Of the 216 pours, 6 are triples (three basins alike); SMALL (4 to 10) and BIG (11 to 17) each win on 108 − 3 = 105, ODD and EVEN each on 108 − 3 = 105, because every triple loses them. A number `n` shows on exactly one basin in 3 × 25 = 75 pours, on exactly two in 3 × 5 = 15, on all three in 1, and on none in 125. A double of `n` (at least two basins at `n`) is 15 + 1 = 16 pours.

## Expected cost, exactly

C = 1 − return per unit, the return being each payout plus the stake times its chance in 216:

<!-- par:pour:start -->
| Bet on Pour | Kinds | Par row | Pays | Win in 216 | Return per unit | C per unit | C |
| --- | --- | --- | --- | --- | --- | --- | ---: |
| SMALL | 0 | pour.small | 1:1 | 105 | 35/36 | 1/36 | 2.778% |
| BIG | 1 | pour.big | 1:1 | 105 | 35/36 | 1/36 | 2.778% |
| ODD | 2 | pour.odd | 1:1 | 105 | 35/36 | 1/36 | 2.778% |
| EVEN | 3 | pour.even | 1:1 | 105 | 35/36 | 1/36 | 2.778% |
| TOTAL 4 | 4 | pour.total4 | 67:1 | 3 | 17/18 | 1/18 | 5.556% |
| TOTAL 5 | 5 | pour.total5 | 33:1 | 6 | 17/18 | 1/18 | 5.556% |
| TOTAL 6 | 6 | pour.total6 | 20:1 | 10 | 35/36 | 1/36 | 2.778% |
| TOTAL 7 | 7 | pour.total7 | 13:1 | 15 | 35/36 | 1/36 | 2.778% |
| TOTAL 8 | 8 | pour.total8 | 9:1 | 21 | 35/36 | 1/36 | 2.778% |
| TOTAL 9 | 9 | pour.total9 | 7:1 | 25 | 25/27 | 2/27 | 7.407% |
| TOTAL 10 | 10 | pour.total10 | 13:2 | 27 | 15/16 | 1/16 | 6.250% |
| TOTAL 11 | 11 | pour.total11 | 13:2 | 27 | 15/16 | 1/16 | 6.250% |
| TOTAL 12 | 12 | pour.total12 | 7:1 | 25 | 25/27 | 2/27 | 7.407% |
| TOTAL 13 | 13 | pour.total13 | 9:1 | 21 | 35/36 | 1/36 | 2.778% |
| TOTAL 14 | 14 | pour.total14 | 13:1 | 15 | 35/36 | 1/36 | 2.778% |
| TOTAL 15 | 15 | pour.total15 | 20:1 | 10 | 35/36 | 1/36 | 2.778% |
| TOTAL 16 | 16 | pour.total16 | 33:1 | 6 | 17/18 | 1/18 | 5.556% |
| TOTAL 17 | 17 | pour.total17 | 67:1 | 3 | 17/18 | 1/18 | 5.556% |
| ONE n (1 to 6) | 21-26 | pour.one | 1:1 one, 2:1 two, 10:1 three | 91 | 103/108 | 5/108 | 4.630% |
| DOUBLE n (1 to 6) | 31-36 | pour.double | 12:1 | 16 | 26/27 | 1/27 | 3.704% |
| ANY TRIPLE | 40 | pour.any-triple | 34:1 | 6 | 35/36 | 1/36 | 2.778% |
| TRIPLE n (1 to 6) | 41-46 | pour.triple | 200:1 | 1 | 67/72 | 5/72 | 6.944% |
<!-- par:pour:end -->

ONE n returns `(75 × 2 + 15 × 3 + 1 × 11) / 216 = 206/216 = 103/108`. A total of 3 or 18 is the triple of 1s or of 6s: on the column those two marks place TRIPLE 1 and TRIPLE 6.

**Bets above 5% of their stake** (Revision 3 lists them by name): **TOTAL 4, 5, 16 and 17**, 1/18 = 5.556%; **TOTAL 9 and 12**, 2/27 = 7.407%; **TOTAL 10 and 11**, 1/16 = 6.250%; **TRIPLE n**, 5/72 = 6.944%. Every other bet costs under 5%. No bet's C is zero.

The test proves every row three ways: the catalogue's payout and edge are the row's; enumeration of all 216 ordered pours through the chain's own rules module (`Game::settle`) returns exactly the row's return; and each row's law (`pour::LAWS`, which the catalogue serves to the page as each bet's chances) is the enumeration's, outcome by outcome.

## What a book earns

EDGE is credited at one per MINE of C, win or lose, at acceptance (EDGE-1, κ = 1). A book's C is the sum of its bets' C, held in 10^-18 MINE and rounded down once (`round::cost_of`). For example: SMALL, TOTAL 10, DOUBLE 3 and ANY TRIPLE at 1 MINE each earn 1/36 + 1/16 + 1/27 + 1/36 = 0.155093 EDGE.

## The worst case

A book's most profit is its best over the 56 pours up to their order (`Game::outcomes`, each also with its total lit at each multiple for the bright bets below: 272 classes), its bets netted (`Game::worst`): SMALL and BIG never both win, and a triple loses all four even-money bets. TRIPLE n's return of 201 per unit is above 100, so a book holding it is held to A1 at 0.5% of capacity.

## How the screen shows the law

The measuring column's sixteen marks are as wide as their ways in 216; the line at 10½ divides SMALL from BIG; the chances printed are the rows above, read from the chain's catalogue in the page (`law` in each catalogue row).

## Bright bands (MECHANICS 3.8)

`lane/rules-pour`, 2026-11-15: fourteen new bets, **BRIGHT TOTAL 4 to 17** (ids 104 to 117, `100 + t`), beside the plain totals. Every bet above keeps its id, its pay and its C exactly; the tests above run on them as before.

**The rule.** Each round, after the three levels, the same step's draws light three distinct totals of 4 to 17, each with a multiple: ×2 (10 in 20), ×3 (6 in 20), ×5 (3 in 20), ×10 (1 in 20). They are draws 3 to 8 of the round's first step, whatever the book holds: the first band's total among the fourteen (`Draws::int(14)`), its multiple (`int(20)`, in the runs 10, 6, 3, 1 of `pour::BANDS`), the second's among the thirteen left, its multiple, the third's among the twelve left, its multiple (`pour::bands_from`, `pour::draw_bands`). So they are independent of the levels and of the bets, and anyone holding the seed works them out (`pour::bands_from_seed`). A BRIGHT TOTAL bet returns the figure below when its total comes plain, and that figure times the multiple when it comes lit. A bright bet on any other total loses.

**The price.** A given total is lit 3 rounds in 14, and a lit total's mean multiple is (10 × 2 + 6 × 3 + 3 × 5 + 1 × 10) / 20 = 63/20, so a total's mean multiple over every round is 11/14 + 3/14 × 63/20 = **409/280**. Each plain figure is the plain TOTAL's return divided by 409/280 and floored to the hundredth: 68 × 280/409 = 46.5525… → ×46.55, and so on. C = 1 − (ways/216) × figure × 409/280. Every figure, chance and C here is the study's (MECHANICS 3.8), recomputed exactly; each survives (the floors leave each C a little above its plain TOTAL's, by 0.005 to 0.115 points). No pay was changed.

<!-- par:pour-bright:start -->
| Bet on Pour | Kind | Par row | Plain returns | Lit ×10 returns | Win in 216 | Return per unit | C per unit | C | Long shot |
| --- | --- | --- | ---: | ---: | --- | --- | --- | ---: | --- |
| BRIGHT TOTAL 4 | 104 | pour.bright4 | ×46.55 | ×465.5 | 3 | 54397/57600 | 3203/57600 | 5.561% | yes |
| BRIGHT TOTAL 5 | 105 | pour.bright5 | ×23.27 | ×232.7 | 6 | 951743/1008000 | 56257/1008000 | 5.581% | yes |
| BRIGHT TOTAL 6 | 106 | pour.bright6 | ×14.37 | ×143.7 | 10 | 195911/201600 | 5689/201600 | 2.822% | yes |
| BRIGHT TOTAL 7 | 107 | pour.bright7 | ×9.58 | ×95.8 | 15 | 195911/201600 | 5689/201600 | 2.822% | no |
| BRIGHT TOTAL 8 | 108 | pour.bright8 | ×6.84 | ×68.4 | 21 | 7771/8000 | 229/8000 | 2.863% | no |
| BRIGHT TOTAL 9 | 109 | pour.bright9 | ×5.47 | ×54.7 | 25 | 223723/241920 | 18197/241920 | 7.522% | no |
| BRIGHT TOTAL 10 | 110 | pour.bright10 | ×5.13 | ×51.3 | 27 | 209817/224000 | 14183/224000 | 6.332% | no |
| BRIGHT TOTAL 11 | 111 | pour.bright11 | ×5.13 | ×51.3 | 27 | 209817/224000 | 14183/224000 | 6.332% | no |
| BRIGHT TOTAL 12 | 112 | pour.bright12 | ×5.47 | ×54.7 | 25 | 223723/241920 | 18197/241920 | 7.522% | no |
| BRIGHT TOTAL 13 | 113 | pour.bright13 | ×6.84 | ×68.4 | 21 | 7771/8000 | 229/8000 | 2.863% | no |
| BRIGHT TOTAL 14 | 114 | pour.bright14 | ×9.58 | ×95.8 | 15 | 195911/201600 | 5689/201600 | 2.822% | no |
| BRIGHT TOTAL 15 | 115 | pour.bright15 | ×14.37 | ×143.7 | 10 | 195911/201600 | 5689/201600 | 2.822% | yes |
| BRIGHT TOTAL 16 | 116 | pour.bright16 | ×23.27 | ×232.7 | 6 | 951743/1008000 | 56257/1008000 | 5.581% | yes |
| BRIGHT TOTAL 17 | 117 | pour.bright17 | ×46.55 | ×465.5 | 3 | 54397/57600 | 3203/57600 | 5.561% | yes |
<!-- par:pour-bright:end -->

"Returns" include the stake. At ×2, ×3 and ×5 a lit total returns that multiple of its plain figure: BRIGHT TOTAL 10 lit returns ×10.26, ×15.39, ×25.65, ×51.3. Each bet's law (`pour::LAWS`, served in the catalogue as `law`) lists, in this order, its net when plain (chance ways/216 × 11/14), lit at ×2 (× 3/28), ×3 (× 9/140), ×5 (× 9/280), ×10 (× 3/280), and its loss (1 − ways/216).

**Bets above 5% of their stake**, by name: **BRIGHT TOTAL 4 and 17**, 3203/57600 = 5.561%; **BRIGHT TOTAL 5 and 16**, 56257/1008000 = 5.581%; **BRIGHT TOTAL 9 and 12**, 18197/241920 = 7.522%; **BRIGHT TOTAL 10 and 11**, 14183/224000 = 6.332%. The others cost under 5%.

**The limits.** A bet's top return is its total lit at ×10, the catalogue's `pays` (465 for 4 and 17, rounded up from 464.5) and `ratio` (`929 to 2`): at most 465.5 times the stake, under the 1,000 times of `house::TOP_RETURN`. **BRIGHT TOTAL 4 to 6 and 15 to 17** return above 100 times at ×10, so a book holding one is a long shot, held to A1 at 0.5%; 7 to 14 are not. The quote reserves the worst case at ×10: `Game::outcomes` gives each of the 56 pours up to their order with its total plain, and each of the 54 whose total is 4 to 17 lit at each multiple (272 classes), so a book's most profit counts its bright bets struck at the largest multiple and nets its other bets on the same pour. Every return is exact: a stake is whole hundredths of a MINE, and each figure is in hundredths.

**How often.** The level ends in a lit band on 210/216 × 3/14 = **5 rounds in 24**, about one in five. BRIGHT TOTAL 10 wins on 12.5% of rounds (27/216); its own total is lit and hit on 27/216 × 3/14 = 1 round in 37.3; a lit hit is at ×10 one time in 20. Its spread is 3.34 stakes. Of its return, 220/409 = 54% comes in its plain pay (×5.13) and 46% lit (×10.26 and up), as MECHANICS 5 has it.

**The proof** (`chain/house/tests/par_pour.rs`): `the_bands_are_drawn_exactly` runs the bands' map over its whole domain of 14 × 20 × 13 × 20 × 12 × 20 = 17,472,000 equally likely draws and finds each set of three lit totals with each assignment of multiples exactly as often as the law says (6 × the product of the weights, 364 × 64 classes). `the_bright_sheet_is_the_chains_catalogue_and_its_enumeration` holds this table to the catalogue and settles every ordered pour with every lit set and every multiple, weighted (216 × 17,472,000 equally likely cases), through `Game::settle`: each row's wins, return and C are the table's, and its law is the enumeration's outcome by outcome. `a_bright_book_reserves_its_worst_case_and_earns_its_c` holds the quote's most profit to a brute force over every case and the C to the rows', and the returns exact at 0.1, 0.11 and 0.37 MINE. `the_seeds_bands_have_the_sheets_chances_and_are_apart_from_the_book` draws the bands from 140,000 seeds and shows that a book's levels are the same whatever it holds.

## The record and the catalogue, for the page

- **The outcome** (`Record::outcome`, `round::Settled::outcome`): the three levels in pour order, one byte each, as always; and **for a book holding any BRIGHT TOTAL bet**, then the three bands in the order they were lit: total, multiple, total, multiple, total, multiple (nine bytes: `[a, b, c, t1, m1, t2, m2, t3, m3]`, each `t` 4 to 17 and distinct, each `m` 2, 3, 5 or 10). A book of only the plain bets keeps its three bytes, so the page's reading of them and every record before this build stand. `pour::read` reads either.
- **The bands of any round**, a plain book's included: `pour::bands_from_seed(seed, round)` from the seed of the view after the book's block, the same three a bright book's record carries. Nothing else is lit and nothing moves money but the levels and, for a bright bet, its own total's band.
- **Whether the bands could still be reached** is the levels so far: a band whose total is out of reach of the basins still to pour goes dark (MECHANICS 3.8, the stage). That is the page's arithmetic on the record; the chain does not send it.
- **The catalogue** (`casinoCatalogue`): each BRIGHT TOTAL row has `kind` 104 to 117, `label` "Bright total t", `mnemonic` `bt{t}`, `wager` `pour.bright{t}`, `pays` its ×10 top (`929 to 2` for 4 and 17), `profitPerUnit` that top rounded up (for the largest stake), `edge` its exact C, and `law`: the six nets per unit in the order above, each with its exact chance. The plain figure is the first net plus one. The multiples and their weights are `pour::BANDS`; the catalogue has no field of its own for them (the game interface has none, and `view.rs` is not this game's to change), so the page reads them from the law's nets or from this sheet.
- **`strike`** is empty: bright bands are not lightning (they light totals, not every winning bet of a table), so no `lightning` table is in Pour's catalogue.
