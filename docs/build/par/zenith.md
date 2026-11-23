# Zenith: par sheet

Zenith is the Adit's Baccarat (`docs/design/CASINO-GAMES.md`, entry 10): the chain's game 105, its rules the EDGE engine's (`chain/edge-rules/src/baccarat.rs`, vendored from rsociety-company `products/edge` at `ac167797`, `src/baccarat/rules.rs`; `chain/house/src/games/zenith.rs`). Its par sheet is EDGE's commission shoe (rows `baccarat.player`, `baccarat.banker_commission`, `baccarat.tie`, `baccarat.pair` of `research/economics/model/inputs/wager-params-v2.json`), unchanged. The pairs are Zenith's **twins**: a ring whose first two stones are of one rank. The chain's figures are held to this file by `chain/house/tests/par_zenith.rs`, which reads the table below.

## The law

A fresh shoe of eight decks (416 cards, 32 of each rank). Cards are dealt Player, Banker, Player, Banker. A hand's total is the sum of its cards' values modulo ten: ace 1, two to nine at face, ten and the court cards 0. Then, by the engine's rule, unchanged:

1. If either side has 8 or 9 on two cards (a natural), neither draws.
2. Otherwise Player draws a third card on 0 to 5 and stands on 6 or 7.
3. If Player stood, Banker draws on 0 to 5. If Player drew, Banker draws on 0 to 2; on 3 unless Player's third card is an 8; on 4 against 2 to 7; on 5 against 4 to 7; on 6 against 6 or 7; and stands on 7.
4. The total nearer nine wins; equal totals tie.

Each card is drawn by the chain's draw interface (`Draws::card`: a uniform position among those not yet dealt, from a 128-bit keccak word with exact rejection) from the seed of the view after the block that accepted the book, in the order above, and a third card is drawn only when the rule calls it. Nothing of the hand is in readable state before that block; the page learns it from the account's proven settled record (twelve bytes: Player's three cards, then Banker's, a card not dealt as zero).

## The enumeration

Every ordered run of six ranks from the fresh shoe is weighed by the number of ordered six-card sequences of the 416 positions that show it (32 × 31 × … as ranks repeat). The total weight is 416 × 415 × 414 × 413 × 412 × 411 = 4,998,398,275,503,360. A hand uses four to six cards, so summing over six makes every hand's weight exact. `chain/edge-rules/tests/baccarat.rs` enumerates the 13^6 = 4,826,809 runs through the vendored rule, and `chain/house/tests/par_zenith.rs` does it again through the chain's game (`Game::settle` on each run's twelve bytes).

| Outcome | Weight in 4,998,398,275,503,360 | Chance | |
| --- | ---: | --- | ---: |
| Player nearer nine | 2,230,518,282,592,256 | 8712962041376/19524993263685 | 44.6247% |
| Banker nearer nine | 2,292,252,566,437,888 | 8954111587648/19524993263685 | 45.8597% |
| Equal totals | 475,627,426,473,216 | 619306544887/6508331087895 | 9.5156% |
| Player's first two of one rank | | 31/415 | 7.4699% |
| Banker's first two of one rank | | 31/415 | 7.4699% |

A twin's chance is the chance the second card dealt to its side shares the first's rank, 31/415, whatever else happens.

## Expected cost, exactly

- **PLAYER**, 1:1, a tie pushes: return 2 × P(Player) + 1 × P(tie). C = P(Banker) − P(Player).
- **BANKER**, 19:20, a tie pushes: return 39/20 × P(Banker) + P(tie). C = P(Player) − 19/20 × P(Banker).
- **TIE**, 8:1: return 9 × P(tie).
- **PLAYER TWIN**, **BANKER TWIN**, 11:1: return 12 × 31/415 = 372/415.

<!-- par:zenith:start -->
| Bet on Zenith | Kind | Par row | Pays | Wins with chance | Pushes with chance | C per unit | C |
| --- | ---: | --- | --- | --- | --- | --- | ---: |
| PLAYER | 1 | baccarat.player | 1:1 | 8712962041376/19524993263685 | 619306544887/6508331087895 | 241149546272/19524993263685 | 1.2351% |
| BANKER | 2 | baccarat.banker_commission | 19:20 | 8954111587648/19524993263685 | 619306544887/6508331087895 | 114753351728/10847218479825 | 1.0579% |
| TIE | 3 | baccarat.tie | 8:1 | 619306544887/6508331087895 | 0/1 | 103841353768/723147898655 | 14.3596% |
| PLAYER TWIN | 4 | baccarat.pair | 11:1 | 31/415 | 0/1 | 43/415 | 10.3614% |
| BANKER TWIN | 5 | baccarat.pair | 11:1 | 31/415 | 0/1 | 43/415 | 10.3614% |
<!-- par:zenith:end -->

**Bets above 5% of their stake** (Revision 3 lists them by name): **TIE**, 14.360%, and the two **TWINS**, 10.361% each. PLAYER and BANKER cost about 1.2% and 1.1%; the sky bets below, about 2.8% and 3.8%.

## The sky bets (MECHANICS 3.6)

Two bets the player opts into beside the five above, which keep their ids, pays and C exactly. Neither has lightning: Zenith declares no tempers, so its records' `strike` is empty and its catalogue carries no `lightning`.

- **OVER THE TOP** (kind 6, par row `zenith.over_the_top`): wins when either side's running total reaches ten or more as one of its cards is added; that is, when the sum of a side's card values (ace 1, two to nine at face, tens and courts 0), taken without the modulo, is 10 or more once its cards are dealt. A total that comes round past 9 to the foot of its ring is a body passing the keystone. It wins once however many times and on whichever side it happens; a ten or a court never carries a side over, since it adds nothing. It pays **21:25**: a win returns 46/25 = ×1.84 of its stake.
- **ZENITH** (kind 7, par row `zenith.zenith`): wins when the winning side wins with nine on its first two cards (a natural nine that is not tied). A nine against a nine is a tie and loses; a natural nine on the losing side cannot happen. It pays **23:5**: a win returns 28/5 = ×5.6 of its stake.

The same enumeration (every ordered run of six ranks from the fresh shoe, by weight in 4,998,398,275,503,360) gives:

| | Chance |
| --- | --- |
| Some side passes the keystone | 98268706885/185952316797 = 52.8462% |
| ... only with a third card (neither side passes on its first two) | 2225190224/33376056861 = 6.6670% |
| Player wins with a natural nine | 7926784/92244789 = 8.5932% |
| Banker wins with a natural nine | 7926784/92244789 = 8.5932% |

C per unit, exactly: **OVER THE TOP** C = 1 − 46/25 × 98268706885/185952316797; **ZENITH** C = 1 − 28/5 × 15853568/92244789.

<!-- par:zenith-sky:start -->
| Sky bet on Zenith | Kind | Par row | Pays | Wins with chance | C per unit | C |
| --- | ---: | --- | --- | --- | --- | ---: |
| OVER THE TOP | 6 | zenith.over_the_top | 21:25 | 98268706885/185952316797 | 1116933941/40424416695 | 2.7630% |
| ZENITH | 7 | zenith.zenith | 23:5 | 15853568/92244789 | 2474863/65889135 | 3.7561% |
<!-- par:zenith-sky:end -->

Neither is above 5% of its stake. The top return is ×1.84 and ×5.6, far under the 1,000x cap and under the long-shot line of 100.

**Against the study.** MECHANICS 3.6 gave OVER THE TOP 98268706885/185952316797, ×1.84, C 2.763%, and ZENITH 15853568/92244789, ×5.6, C 3.756%. Both chances survive the enumeration exactly, and both pays are readable as they stand (×1.84 is 21:25, ×5.6 is 23:5), so nothing is changed. The tuning table's Zenith row (section 5) checks too, exactly from the same enumeration:

| Tuning figure | The study | Exactly |
| --- | --- | --- |
| OFTEN, BANKER with OVER THE TOP at halves: hit frequency | 79% | 15431465834741/19524993263685 = 79.0344% |
| ... of all rounds, a return above nothing and below the stake (a Glow) | | 83185352344/166880284305 = 49.8473% (63% of its returning rounds) |
| ... its C | | 1.9105% (the halves' C, averaged) |
| BIG, ZENITH: hit frequency, and spread in stakes | 17%, 2.1 | 17.1864%, 2.1127 |
| STEADY, BANKER: spread | 0.93 | 0.9274 |
| Over the top | 53% | 52.8462% |

## Rounding of the sky bets

A win returns the stake and `⌊stake × 21 / 25⌋` or `⌊stake × 23 / 5⌋`, rounded down as BANKER is. Every stake on the chain is a whole number of 0.01 MINE (10^16 units, a multiple of 25), so nothing is ever rounded away: the chain's sky bets return exactly ×1.84 and ×5.6, and their C is exactly the rows'.

## What a client reads to stage them

The settled record (`Record`, read by `houseRecent` and proven by its leaf) carries the book's bets and each one's return, the book's C (`edge`), an empty `strike`, and the outcome's twelve bytes: Player's three cards, then Banker's, rank then suit, a card not dealt as `0, 0`. Those twelve bytes are the whole hand, and the sky is worked out from them by the chain's own pure function, `zenith::sky(&hand)` (`mine_house::games::zenith`; the page's WebAssembly settles the record through the same Rust with `casinoSettle`, and does not yet export `sky` by itself):

| Field of `Sky` | What it says | How the page stages it |
| --- | --- | --- |
| `player`, `banker` | `Some(i)`: the side's card (0 for its first, 1 its second, 2 its third) at which its running total first reached ten; `None`: that side never passed | The bead that crosses the keystone, and when: the card is dealt in the order Player 0, Banker 0, Player 1, Banker 1, Player 2, Banker 2 |
| `over()` | Either side passed: OVER THE TOP wins | The bead on the keystone lights |
| `zenith` | The winner won on a natural nine | The bead on the star above it lights |

The partial trigger (MECHANICS 2.3, rule 5) is in the same bytes: a side at 8 or 9 waiting on a third card, a body one value short of the keystone. The catalogue (`casinoCatalogue`, `describe`) carries each sky bet's kind, label (`Over the Top`, `Zenith`), short name (`ot`, `z`), `profitPerUnit` (1 and 5, its best win rounded up), its exact payout (`21 to 25`, `23 to 5`), its exact C and its `law`: each net per unit with its exact chance.

## Rounding

A win on BANKER returns the stake and `⌊stake × 95 / 100⌋`, the engine's rounding. Every stake on the chain is a whole number of 0.01 MINE (10^16 units), so 95% of it is a whole number of units and nothing is ever rounded away: the chain's BANKER returns exactly 39/20 of its stake, and its C is exactly the row's.

## What a book earns

EDGE is credited at one per MINE of C, win or lose, at acceptance (EDGE-1, κ = 1). A book's C is the sum of its bets' C, held in 10^-18 MINE and rounded down once (`round::cost_of`). For example, BANKER 5, TIE 1 and PLAYER TWIN 1 earn 5 × 1.0579% + 14.3596% + 10.3614% = 0.052895 + 0.143596 + 0.103614 = 0.300106 EDGE.

## The worst case

A book's most profit is its best over every class of hand a book's return depends on (`Game::outcomes`, `Game::worst`): who wins (Player, Banker, a tie), whether each side's first two are twins, whether a side passes the keystone, and whether the winner won on a natural nine. The enumeration reaches 32 such classes (a natural nine is never its own side's twins, since no rank doubled makes nine); the first twelve are the classes the five bets alone told apart, unchanged, and twenty more follow. `chain/house/tests/par_zenith.rs` settles a book of all seven bets on every run of the enumeration and on the 32, and holds the two sets of return vectors equal, so the worst case reserved is the true worst for every book. Its bets are netted: PLAYER and BANKER never both win, and both push on a tie. The largest single return is a twin's 12 per unit, so no bet here is held to the long-shot share of capacity.

## How the screen shows the law

Two rings of ten stations, 0 at the foot and 9 at the top, one for PLAYER and one for BANKER. A stone moves its ring's bead by its value; a bead that passes 9 comes round to the foot, which is "nine is best, ten is nothing". The chances on the landings are the rows above, read from the chain's catalogue in the page (`law` in each catalogue row): PLAYER 44.6 in 100, BANKER 45.9, TIE 9.5, each TWIN 7.5.
