# Mist: par sheet

Mist is the Adit's Dragon Tiger (`docs/design/CASINO-GAMES.md`, entry 11): the chain's game 101, its rules the EDGE engine's (`chain/edge-rules/src/dragon_tiger.rs`, vendored from rsociety-company `products/edge` at `ac167797`; `chain/house/src/games/dragon_tiger.rs`). Its par sheet is EDGE's (rows `dragon-tiger.*` of `research/economics/model/inputs/wager-params-v2.json`), unchanged, restated here with each bet's place in the mist. LEFT is the engine's Dragon and RIGHT its Tiger. The chain's figures are held to this file by `chain/house/tests/par_mist.rs`, which reads the table below. Mist's own depth bets, LOW, FOOT and SUMMIT (kinds 5 to 7, MECHANICS 3.2), are not the engine's; they have their own section and table, "The depth bets".

## The law

Two cards from a fresh shoe of eight decks (416 cards, 32 of each rank, 8 of each rank and suit), LEFT's first and then RIGHT's, each drawn by the chain's draw interface (`Draws::card`: a uniform position among those not yet dealt, from a 128-bit keccak word with exact rejection) from the seed of the view after the block that accepted the book. Ace is low (1) and king high (13). Every one of the 416 × 415 ordered deals is equally likely. Nothing of the deal is in readable state before that block; the page learns it from the account's proven settled record.

- **LEFT higher** or **RIGHT higher**: for each of LEFT's cards, RIGHT's card is one of the 32 × (rank − 1) lower or 32 × (13 − rank) higher. Summed over the 13 ranks that is 32 × 78 = 2,496 of 13 × 415 = 5,395, so each side is higher with chance **192/415**.
- **Equal ranks** (a tie): 31 of the 415 cards left share LEFT's rank, **31/415**.
- **Equal ranks and suits** (a suited tie): 7 of the 415 share LEFT's rank and suit, **7/415**. A suited tie is also a tie.

## Expected cost, exactly

| | Pays | Returns per unit | |
| --- | --- | --- | --- |
| LEFT or RIGHT | 1:1; half back on a tie | 2 on its side higher, 1/2 on a tie | 2 × 192/415 + 1/2 × 31/415 = 799/830 |
| TIE | 11:1 | 12 on equal ranks | 12 × 31/415 = 372/415 |
| SUITED TIE | 50:1 | 51 on equal ranks and suits | 51 × 7/415 = 357/415 |

C = 1 − return:

<!-- par:mist:start -->
| Bet on Mist | Kind | Par row | Pays | Win in 415 | Return per unit | C per unit | C |
| --- | ---: | --- | --- | ---: | --- | --- | ---: |
| LEFT (Dragon) | 1 | dragon-tiger.main | 1:1 | 192 | 799/830 | 31/830 | 3.735% |
| RIGHT (Tiger) | 2 | dragon-tiger.main | 1:1 | 192 | 799/830 | 31/830 | 3.735% |
| TIE | 3 | dragon-tiger.tie | 11:1 | 31 | 372/415 | 43/415 | 10.361% |
| SUITED TIE | 4 | dragon-tiger.suited_tie | 50:1 | 7 | 357/415 | 58/415 | 13.976% |
<!-- par:mist:end -->

**Bets above 5% of their stake** (Revision 3 lists them by name): **TIE**, 43/415 = 10.361%, and **SUITED TIE**, 58/415 = 13.976%. LEFT and RIGHT cost 3.735%; the half back on a tie is what keeps them under 5%.

The test proves every row three ways: the catalogue's edge is the row's; enumeration of all 416 × 415 ordered deals through the chain's own rules module (`Game::settle`) returns exactly the row's return; and the engine's law row (`chain/edge-rules/src/law.rs`) says the same.

Suited Tie is new on the chain with Mist: G20 left it out, and Mist's entry in `CASINO-GAMES.md` lists it. Its law is the engine's own.

## The depth bets

Mist's own bets (`docs/design/MECHANICS.md` 3.2), new on the chain beside the four above, settled on the same two cards. They ask a second question of the deal: not which side is higher, but how high the deal climbs: its height is the higher of the two ranks. Ranks as above, ace 1 to king 13. They are Mist's, not the engine's: their rows are `mist.*`, their laws are in the rules module (`chain/house/src/games/dragon_tiger.rs`, `Depth`), and the four bets above keep their ids, pays and C exactly.

- **LOW** (kind 5): neither card is above 7. Both cards are among the 7 × 32 = 224 of ranks 1 to 7: 224 × 223 of the 416 × 415 ordered deals, **1561/5395**. Pays 23:10 (returns ×3.3).
- **FOOT** (kind 6): neither card is above 3. Both among the 96 of ranks 1 to 3: 96 × 95 of 416 × 415, **57/1079** (285 in 5,395). Pays 17:1 (returns ×18). A FOOT deal is also a LOW one.
- **SUMMIT** (kind 7): a king shows, on either side. Not both among the 384 cards below the king: 1 − 384 × 383 / (416 × 415), **799/5395**. Pays 109:20 (returns ×6.45). SUMMIT and LOW never both win.

Of the 416 × 415 = 172,640 ordered deals, 32 × 5,395; "win in 5395" is the winning deals over 32.

| | Pays | Returns per unit | |
| --- | --- | --- | --- |
| LOW | 23:10 | 33/10 on both ranks at most 7 | 33/10 × 1561/5395 = 51513/53950 |
| FOOT | 17:1 | 18 on both ranks at most 3 | 18 × 57/1079 = 1026/1079 |
| SUMMIT | 109:20 | 129/20 on a king | 129/20 × 799/5395 = 103071/107900 |

C = 1 − return:

<!-- par:mist-depth:start -->
| Bet on Mist | Kind | Par row | Pays | Win in 5395 | Return per unit | C per unit | C |
| --- | ---: | --- | --- | ---: | --- | --- | ---: |
| LOW | 5 | mist.low | 23:10 | 1561 | 51513/53950 | 2437/53950 | 4.517% |
| FOOT | 6 | mist.foot | 17:1 | 285 | 1026/1079 | 53/1079 | 4.912% |
| SUMMIT | 7 | mist.summit | 109:20 | 799 | 103071/107900 | 4829/107900 | 4.475% |
<!-- par:mist-depth:end -->

**Against the study.** MECHANICS 3.2 gives LOW 1561/5395 at ×3.3, C 4.517%; FOOT 57/1079 at ×18, C 4.912%; SUMMIT 799/5395 at ×6.45, C 4.475%. Every chance and every C survives exact arithmetic and the house's limits unchanged, so the pays are the study's and nothing differs. The exact C are the fractions above.

**Bets above 5% of their stake.** None of the depth bets: the highest is FOOT at 4.912%. Mist's list stays TIE and SUITED TIE.

**The limits.** The top return is FOOT's ×18, so no depth bet is near the 1,000-times cap and none makes its book a long shot (above 100 times). The catalogue's `pays` is the best win per unit rounded up (LOW 3, FOOT 17, SUMMIT 6) and its `ratio` the exact pay (23:10, 109:20; FOOT is whole), as Zenith's Banker and Pour's fractional pays are: the largest stake is worked out from the rounded-up figure, so it never overstates the room. A stake is a whole number of 0.01 MINE, so every win (stake × 33/10, × 18, × 129/20) is a whole number of 10^-18 MINE: the rule rounds down and nothing is ever lost to rounding, which the test checks.

**The tuning row (MECHANICS 5), exactly.** OFTEN, LEFT with LOW in halves, returns something on 3571/5395 = 66.19% of rounds (the row's 66%), C 1113/26975 = 4.126%, spread 0.88 stakes; its returns are 1/4, 1, 33/20, 19/10 and 53/20 stakes. LOW comes on 28.93% of rounds, SUMMIT on 14.81%, FOOT on 1 in 18.9. FOOT's spread is 4.03 stakes (the row's BIG, 4.0).

### What the page reads to stage them

Nothing is added to the round. A book holding depth bets is a round of one draw like any other; its settled record's `outcome` is the same four bytes (LEFT's rank and suit, then RIGHT's), there is no strike and no multiple (`strike` is empty: Mist has no lightning), and `returns` holds each bet's return in the book's order. The page stages the three depth bets as heights climbed, from the two ranks: the deal climbs to its height, the higher of the two ranks (ace 1 to king 13). FOOT is won when the climb stops at the foot, height 3 or below (both ranks at most 3); LOW when it stops at height 7 or below (both at most 7), so a FOOT climb is also a LOW one; SUMMIT when it reaches the top, height 13 (a king shows). Rules and pays are as above; only the words of the staging changed (they were a cloud passing the 8 and the 4 and a drain, with the bets named DEEP and ABYSS). `games::dragon_tiger::depth_of(outcome)` returns the three answers, in id order, from the record alone; the page's own read must agree with it and with `returns`.

The catalogue row of each (`view::entry`) carries `kind`, `label` (Low, Foot, Summit), `mnemonic` (`lo`, `ft`, `su`), `wager` (`mist.low`, `mist.foot`, `mist.summit`), `pays` ("23 to 10", "17 to 1", "109 to 20"), `profitPerUnit` (3, 17, 6), `halfBackOnTie` false, `edge` as the fraction above, and `law`: the two outcomes (lose, and win at the net per unit) with their exact chances, so the plate's form is drawn from the chain's figures.

## What a book earns

EDGE is credited at one per MINE of C, win or lose, at acceptance (EDGE-1, κ = 1). A book's C is the sum of its bets' C, held in 10^-18 MINE and rounded down once (`round::cost_of`). For example: LEFT 5, TIE 1 and SUITED TIE 1 earn 5 × 31/830 + 43/415 + 58/415 = 0.186747 + 0.103614 + 0.139759 = 0.430120 EDGE.

## The worst case

A book's most profit is its best over every class of deal, its bets netted (`Game::worst`): LEFT and RIGHT together never both win, and a tie gives both half back. With the depth bets a class is more than the four of the mains (LEFT higher, RIGHT higher, a tie of two suits, of one suit): the ranks matter, so `Game::outcomes` lists the four classes and then every ordered pair of ranks of two suits and every rank twice in one suit, 184 deals in all. The worst over them is the worst over all 416 × 415 deals; the test holds the quote of every one of the 127 books of the seven kinds, at unequal stakes, to the best over every deal. For example FOOT, TIE and SUITED TIE together are reserved at a suited tie of two aces, 17 + 11 + 50 per unit, and LOW with SUMMIT at whichever is larger. The largest single return is SUITED TIE's 51 per unit, so no bet here is held to the long-shot share of capacity (above 100 per unit).

## How the screen shows the law

The scale of thirteen marks between the towers is the thirteen ranks, ace at the foot. The mist sinks from the king down, mark by mark; the first tower top to come out wins. The chances printed on the landings are the rows above, read from the chain's catalogue in the page (`law` in each catalogue row): LEFT 192 in 415, RIGHT 192 in 415, TIE 31 in 415, SUITED TIE 7 in 415.
