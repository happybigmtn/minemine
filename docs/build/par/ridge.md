# Ridge: par sheet

Ridge is the Adit's Craps (`docs/design/CASINO-GAMES.md`, entry 6): game 102 on the chain, a shooter's hand of many rolls that books join between rolls. The original rules and laws come from the EDGE engine (`chain/edge-rules/src/craps.rs`, vendored from rsociety-company `products/edge` at `ac167797`). Its twelve recorded fixtures replay in `chain/edge-rules/tests/craps.rs`. Ridge adds its own rows (`ridge.*`) for YES and NO on 2, 3, 11 and 12, NEXT on the six remaining totals, and five bonus bets. `chain/house/src/games/craps.rs` runs a round on the chain. `chain/house/tests/par_ridge.rs` checks this sheet against the rules.

## The law

Each roll is two dice, drawn by the chain's draw interface (`chain/house/src/draw.rs`: `Draws::int(36)`, a 128-bit keccak word with exact rejection, then `a = ⌊d/6⌋ + 1`, `b = d mod 6 + 1`) from the seed of the view after the block that carried the player's ROLL (the first roll: the block that accepted the book). Each of the 36 pairs has chance exactly 1/36; a total `t` has `w(t) = 6 − |7 − t|` ways. No roll exists in readable state before its block: the round's state is only what it has shown.

## The round

- A **book** opens a **hand** (a shooter's hand) with the bets set before its first roll: the come-out is drawn from the seed of the view after the book's block, and every later ROLL is the player's own choice (`houseAct`), with no time limit while a bet is up. **Later books of the same account join the hand between rolls** (`houseJoin`, `HOUSE-API.md` 4B): each is its own kernel book with its own reservation, and from then on every roll of the hand is drawn once and taken by every open book of it. A joining book may hold Come and Don't Come (they wait for the next roll, and walk if the puck is on), YES, YES PRESSING, NO, NEXT, the Field and the Hard ways at any time, and a Pass Line or Don't Pass only while the puck is off (their C is a life from a come-out; a Don't Pass set on a point would favour the player). It may not hold a bonus bet (`house/bonus-locked`): the bonus bets are priced from a fresh hand and ride it from its first roll, so they are taken only in the book that opens a hand.
- The **puck** starts off (a come-out roll) and moves by the engine's rule whatever is bet: a 4, 5, 6, 8, 9 or 10 turns it on at that total; that total or a 7 turns it off.
- **Pass Line** and **Don't Pass** work from the first roll and are locked from then on. **Come** and **Don't Come** wait at the near edge while the puck is off and work from the first roll made with it on; while they wait they may come down. **YES** and **NO** (the engine's Place to Win and Place to Lose) and the **Hard ways** work on every roll until decided, and may come down between rolls. The **Field** and **NEXT** on any total (one roll) are decided by the first roll.
- A round starts a **shooter's hand**: its first roll is a come-out with the puck off, and the hand ends at the **seven-out**, a 7 with the puck on. The **bonus bets** ride the hand from its first roll, cannot come down, and are decided by it: LOW STEPS, HIGH STEPS and WHOLE RIDGE light the levels a roll lands on (2 to 6, 8 to 12, or all ten) and win the moment the set is whole, or lose on any 7, a come-out 7 included; BEACONS lights a beacon for each different point made (the puck on at a total, then that total again before a 7) and pays at the seven-out by how many are lit, at once on the sixth; CAIRN lays a stone for each Pass Line win of the hand (a come-out 7 or 11, or a point made; the puck's, whatever is bet) and pays at the seven-out by how many stones stand, at once on the eleventh. A come-out 2, 3 or 12 is a Pass Line loss but does not end the hand. Their paytables are in the ladder below.
- **Odds** behind a contract with its own point: equal to the contract's stake (the engine's 1x), once, at true odds (2:1 on 4 and 10, 3:2 on 5 and 9, 6:5 on 6 and 8; laid 1:2, 2:3, 5:6 behind Don't Pass and Don't Come). Odds earn nothing (C = 0, CASINO-GRILL G18) and the screen says so.
- A bet is decided once: a YES that wins comes down with its winnings (the engine's rule; it does not stay up), unless it is a YES PRESSING that is pressed back up (see PRESS). The round settles when every bet is decided, in the block after the deciding roll (the game's timeout rule makes the last step at once; 3 s later if a YES PRESSING that just won may still be pressed), and pays every bet then. The hand goes on while any of its books is open, and for 30 s after the last settles, so that a book may join it; it ends at its seven-out, when every bet of every book is decided.
- Profits are rounded down to 10^-18 MINE, as the engine rounds its cents down. C below is the exact unrounded figure; rounding takes less than 10^-18 MINE from a winning bet, never from the house.

## Expected cost, exactly

A bet that stays up is a race between the totals that decide it; a roll that decides nothing leaves the table as it was. So a YES on `t` that pays `n:d` wins with chance `w(t)/(w(t) + 6)` and costs, over its life,

> C = 1 − (w(t)/(w(t) + 6))·(1 + n/d),

and on a single roll it works it costs

> c = (6 − w(t)·n/d)/36,

for an expected `36/(w(t) + 6)` working rolls. A NO is the same race with the sides swapped, a Hard way the race of its one double against its easy ways and the 7. The line bets' figures are the engine's exact life (come-out, then the race to the point); a one-roll bet's C is its one roll's: a NEXT on `t` paying `n:d` costs `1 − w(t)(1 + n/d)/36`.

The new YES and NO payouts are exact for every accepted stake. Their denominators 4, 5, 50 and 10 all divide the stake quantum of 0.01 MINE, so none of their wins loses a unit to rounding.

A bonus bet's C is `1 − Σ chance × (pays + 1)` over its ladder, each chance the exact probability of a hand from a fresh come-out ending on that rung. The chances come from the hand's chain of states (the puck and the bet's progress); BEACONS' have denominators of up to 147 bits, so its C (148 bits) is held and credited as wide integers (`chain/house/src/wide.rs`). The catalogue shows the nearest fraction with a 63-bit denominator, within 1.6 × 10^-38.

**How EDGE is credited** (CASINO-SPEC G17): each roll's step credits C on what was at risk on that roll, and only once the roll is drawn: a line contract's and a bonus bet's whole C on its first working roll (from then it cannot come down, so its life is its own; a bonus bet's as whole units and the rest in 10^-18 of a unit, rounded down once, so a roll's charges always sum over a small common denominator); a YES, NO or Hard way's `c` on every roll it works; a one-roll bet's C on its roll; odds nothing. A bet taken down before a roll is never charged for that roll. So for any way of playing (any take-downs, any odds) the EDGE a round earns is its exact expected cost: `par_ridge.rs` proves it by solving the round's chain of states exactly through the rules module, in big rationals: every table a book can reach under a way of playing, all 36 rolls at each, the graph cut into strongly connected components (a bonus bet's state returns to itself when the puck goes on at a point already made and off again) and each solved as a linear system, the last first. It does so for every bet alone, every bet with odds taken as soon as allowed, every removable bet taken down after one roll, a Come taken down while it waits, and mixed books with odds and take-downs around bonus bets; in each the expected EDGE equals the expected loss, to the unit, or for a book with bonus bets to within 10^-18 of a unit for each (the one rounding down). It solves each bonus bet's chance of ending on each rung the same way, equal to the ladder below.

<!-- par:ridge:start -->
| Bet | Kinds | Par row | Pays | Decided by | C over its life | C per working roll | Working rolls, expected | C | Where on Ridge |
| --- | --- | --- | --- | --- | --- | --- | --- | ---: | --- |
| Pass Line | 0 | craps.pass_come | 1:1 | 7 or 11 wins, 2, 3, 12 lose; else its point before a 7 | 7/495 | none | 3.376 | 1.414% | PASS, the first row's left end |
| Come | 2 | craps.pass_come | 1:1 | as Pass Line, from the first roll with the puck on | 7/495 | none | 3.376 | 1.414% | COME, under PASS: grey until a point is on (one set in the book waits for it), then a lamp that walks to its level |
| Don't Pass | 1 | craps.dont_pass_come | 1:1 | 2 or 3 wins, 12 pushes, 7 or 11 loses; else a 7 before its point | 3/220 | none | 3.376 | 1.364% | DON'T PASS, the first row's right end |
| Don't Come | 3 | craps.dont_pass_come | 1:1 | as Don't Pass, from the first roll with the puck on | 3/220 | none | 3.376 | 1.364% | DON'T COME, under DON'T PASS: grey until a point is on, then a lamp that walks to its level |
| Field | 4 | craps.field | 2:1 | the next roll: 3, 4, 9, 10, 11 pay 1:1, 2 and 12 pay 2:1 | 1/18 | none | 1 | 5.556% | FIELD in the list under the rows |
| YES 4, YES 10 | 5, 10 | craps.place_win.4 | 9:5 | its total before a 7 | 1/15 | 1/60 | 4 | 6.667% | the warm wand on the 4 or 10 level |
| YES 5, YES 9 | 6, 9 | craps.place_win.5 | 7:5 | its total before a 7 | 1/25 | 1/90 | 3.6 | 4.000% | the warm wand on the 5 or 9 level |
| YES 6, YES 8 | 7, 8 | craps.place_win.6 | 7:6 | its total before a 7 | 1/66 | 1/216 | 36/11 | 1.515% | the warm wand on the 6 or 8 level |
| YES 2, YES 12 | 38, 41 | ridge.yes.2 | 23:4 | its total before a 7 | 1/28 | 1/144 | 36/7 | 3.571% | the warm wand on the 2 or 12 level |
| YES 3, YES 11 | 39, 40 | ridge.yes.3 | 14:5 | its total before a 7 | 1/20 | 1/90 | 9/2 | 5.000% | the warm wand on the 3 or 11 level |
| YES 4 PRESSING, YES 10 PRESSING | 46, 51 | craps.place_win.4 | 9:5 | its total before a 7; may be pressed after a win | 1/15 | 1/60 | 4 | 6.667% | the warm wand on the 4 or 10 level, then PRESS |
| YES 5 PRESSING, YES 9 PRESSING | 47, 50 | craps.place_win.5 | 7:5 | its total before a 7; may be pressed after a win | 1/25 | 1/90 | 3.6 | 4.000% | the warm wand on the 5 or 9 level, then PRESS |
| YES 6 PRESSING, YES 8 PRESSING | 48, 49 | craps.place_win.6 | 7:6 | its total before a 7; may be pressed after a win | 1/66 | 1/216 | 36/11 | 1.515% | the warm wand on the 6 or 8 level, then PRESS |
| YES 2 PRESSING, YES 12 PRESSING | 52, 55 | ridge.yes.2 | 23:4 | its total before a 7; may be pressed after a win | 1/28 | 1/144 | 36/7 | 3.571% | the warm wand on the 2 or 12 level, then PRESS |
| YES 3 PRESSING, YES 11 PRESSING | 53, 54 | ridge.yes.3 | 14:5 | its total before a 7; may be pressed after a win | 1/20 | 1/90 | 9/2 | 5.000% | the warm wand on the 3 or 11 level, then PRESS |
| NO 4, NO 10 | 11, 16 | craps.place_lose.4 | 5:11 | a 7 before its total | 1/33 | 1/132 | 4 | 3.030% | the cool wand on the 4 or 10 level |
| NO 5, NO 9 | 12, 15 | craps.place_lose.5 | 5:8 | a 7 before its total | 1/40 | 1/144 | 3.6 | 2.500% | the cool wand on the 5 or 9 level |
| NO 6, NO 8 | 13, 14 | craps.place_lose.6 | 4:5 | a 7 before its total | 1/55 | 1/180 | 36/11 | 1.818% | the cool wand on the 6 or 8 level |
| NO 2, NO 12 | 42, 45 | ridge.no.2 | 7:50 | a 7 before its total | 4/175 | 1/225 | 36/7 | 2.286% | the cool wand on the 2 or 12 level |
| NO 3, NO 11 | 43, 44 | ridge.no.3 | 3:10 | a 7 before its total | 1/40 | 1/180 | 9/2 | 2.500% | the cool wand on the 3 or 11 level |
| Hard 4, Hard 10 | 17, 20 | craps.hard.4 | 7:1 | its double before an easy way or a 7 | 1/9 | 1/36 | 4 | 11.111% | HARD 4 and HARD 10 in the list |
| Hard 6, Hard 8 | 18, 19 | craps.hard.6 | 9:1 | its double before an easy way or a 7 | 1/11 | 1/36 | 36/11 | 9.091% | HARD 6 and HARD 8 in the list |
| NEXT 2, NEXT 12 | 21, 25 | craps.two_twelve | 30:1 | the next roll | 5/36 | none | 1 | 13.889% | NEXT, then the 2 or 12 level |
| NEXT 3, NEXT 11 | 22, 24 | craps.three_eleven | 15:1 | the next roll | 1/9 | none | 1 | 11.111% | NEXT, then the 3 or 11 level |
| NEXT 7 | 23 | craps.seven | 4:1 | the next roll | 1/6 | none | 1 | 16.667% | NEXT, then the 7 level |
| NEXT 4, NEXT 10 | 26, 31 | ridge.next.4 | 19:2 | the next roll | 1/8 | none | 1 | 12.500% | NEXT, then the 4 or 10 level |
| NEXT 5, NEXT 9 | 27, 30 | ridge.next.5 | 7:1 | the next roll | 1/9 | none | 1 | 11.111% | NEXT, then the 5 or 9 level |
| NEXT 6, NEXT 8 | 28, 29 | ridge.next.6 | 11:2 | the next roll | 7/72 | none | 1 | 9.722% | NEXT, then the 6 or 8 level |
| Low steps | 33 | ridge.steps | 33:1 | every total from 2 to 6 before a 7 | 39547/380380 | none | 5.842 | 10.397% | LOW in BONUS |
| High steps | 34 | ridge.steps | 33:1 | every total from 8 to 12 before a 7 | 39547/380380 | none | 5.842 | 10.397% | HIGH in BONUS |
| Whole ridge | 35 | ridge.whole | 170:1 | every total but 7 before a 7 | 14205678341/140744203600 | none | 5.968 | 10.093% | WHOLE in BONUS |
| Beacons | 36 | ridge.beacons | 999:1 | different points made, paid at the seven-out (at once on the sixth) | 30348505164459050180506808061582201846680894/313236877218085136308247534650162082154042465 | none | 8.524 | 9.689% | BEACONS in BONUS |
| Cairn | 37 | ridge.cairn | 100:1 | Pass Line wins of the hand, paid at the seven-out (at once on the eleventh) | 13906138852966960791/142655835305500000000 | none | 8.513 | 9.748% | CAIRN in BONUS |
<!-- par:ridge:end -->

The catalogue's displayed cost differs from the exact cost above for one bet:

<!-- par:ridge-shown:start -->
| Bet | Catalogue C |
| --- | --- |
| Beacons | 535485415392054814/5526920630992672389 |
<!-- par:ridge-shown:end -->

Each bonus bet's ladder (`craps::ladder`; the catalogue carries it as `ladder`): what it pays once that many levels, beacons or stones are lit, and the exact chance that a hand from a fresh come-out ends there (for the top rung of BEACONS and CAIRN, that it reaches it: the bet is paid at once).

<!-- par:ridge-ladder:start -->
| Bet | Par row | Lit | Pays | Chance | About 1 in |
| --- | --- | ---: | --- | --- | ---: |
| Low steps, High steps | ridge.steps | 5 | 33:1 | 20049/760760 | 37.9 |
| Whole ridge | ridge.whole | 10 | 170:1 | 126538525259/24067258815600 | 190.2 |
| Beacons | ridge.beacons | 3 | 2:1 | 1308430294936495236340268/39134473632501557375602251 | 29.9 |
| Beacons | ridge.beacons | 4 | 25:1 | 397827275553303559561275300153332123/45217004661600798293395811871070645620 | 113.7 |
| Beacons | ridge.beacons | 5 | 250:1 | 205475014116867547145317940818694649261505/125294750887234054523299013860064832861616986 | 609.8 |
| Beacons | ridge.beacons | 6 | 999:1 | 3700403899126040038831518494284887738125/22780863797678919004236184338193605974839452 | 6,156.3 |
| Cairn | ridge.cairn | 3 | 1:1 | 11122069/146410000 | 13.2 |
| Cairn | ridge.cairn | 4 | 2:1 | 678446209/16105100000 | 23.7 |
| Cairn | ridge.cairn | 5 | 4:1 | 41385218749/1771561000000 | 42.8 |
| Cairn | ridge.cairn | 6 | 6:1 | 2524498343689/194871710000000 | 77.2 |
| Cairn | ridge.cairn | 7 | 10:1 | 153994398965029/21435888100000000 | 139.2 |
| Cairn | ridge.cairn | 8 | 15:1 | 9393658336866769/2357947691000000000 | 251.0 |
| Cairn | ridge.cairn | 9 | 25:1 | 573013158548872909/259374246010000000000 | 452.6 |
| Cairn | ridge.cairn | 10 | 50:1 | 34953802671481247449/28531167061100000000000 | 816.3 |
| Cairn | ridge.cairn | 11 | 100:1 | 43513917611435838661/28531167061100000000000 | 655.7 |
<!-- par:ridge-ladder:end -->

## PRESS

A **YES PRESSING** (ids 46 to 55) is a YES on its total, the same law, the same pay and the same C per working roll and over its life; it differs only in that it may be **pressed**. When it wins, for as long as its round has not rolled again (the screen shows PRESS for 1.2 s; the chain keeps the chance for `PRESS_MS`, 3 s, if nothing else is up, and until the next roll if something is), one `houseAct`, `PRESS + i` (176 + i), puts its stake and its winnings back up on its total: `min(stake + winnings, 4 × its first stake)`, down to a whole number of 0.01 MINE. What is not pressed is kept for it and paid when the round settles, whatever then becomes of the pressed bet (a loss, a take-down, another win). A bet that stands at four times its first stake cannot be pressed again, so every bet has a finite chain of presses: every win more than doubles what is up. A press takes no MINE from the account and adds nothing to the round's stake (the winnings were the house's to pay, and the round's worst case reserved them), so it counts nothing against a session key's day; like a raise, it is taken only from the key that sent the book or the account's own key.

**Its exact cost.** A pressed YES is a fresh race on its total with a larger stake: C per working roll on what is up, `c = (6 − w(t)·n/d)/36` of it, credited on each roll it works, as for any YES. So the EDGE a YES PRESSING earns is its exact expected cost however it is pressed: `par_ridge.rs` solves its chain of states exactly (never pressed, pressed every time, pressed once then taken down, and pressed beside a Pass Line with odds and a Hard way), and in each the expected EDGE equals the expected loss to the unit. Never pressed, it costs its par row, 1/66 of the stake on YES 6.

**What it reserves.** Its whole chain: the profit of a win at its first stake, then of a win at each pressed stake, up to a win at four times. `craps::press_chain` works it out with the payouts' own rounding; `par_ridge.rs` explores every path (every press, take-down and roll, all 36 dice each) and finds no path that wins more. For a stake that every pressed amount divides:

<!-- par:ridge-press:start -->
| Bet | Kinds | Presses to the cap | Most profit per unit staked | Top return |
| --- | --- | --- | --- | ---: |
| YES 4 PRESSING, YES 10 PRESSING | 46, 51 | 1 → 14/5 → 4 | 351/25 | 15.04 |
| YES 5 PRESSING, YES 9 PRESSING | 47, 50 | 1 → 12/5 → 4 | 259/25 | 11.36 |
| YES 6 PRESSING, YES 8 PRESSING | 48, 49 | 1 → 13/6 → 4 | 301/36 | 9.36 |
| YES 2 PRESSING, YES 12 PRESSING | 52, 55 | 1 → 4 | 115/4 | 29.75 |
| YES 3 PRESSING, YES 11 PRESSING | 53, 54 | 1 → 19/5 → 4 | 616/25 | 25.64 |
<!-- par:ridge-press:end -->

None is a long shot (no top return above 100 times). The plain YES (ids 5 to 10 and 38 to 41) is unchanged and reserves one win.

CAIRN's ladder is a geometric run: each Pass Line decision of the hand that is not a come-out craps is a win with chance 61/110 and the seven-out with 49/110, so `k` stones then the seven-out has chance (61/110)^k · 49/110, and eleven stones (61/110)^11.

**Where the bonus bets came from.** The mechanics are the ones our earlier craps work carried (bitino `crates/bitino-engine/src/games/craps.rs` at 74b9acec, its exact solves in `crates/bitino-monte-carlo/src/solve/catalog.rs`; gilt-solana-devnet `crates/gilt-games/src/craps.rs`; pinocchioCraps `src/domain/bonus_logic.rs` and ton-craps `docs/CRAPS_BET_TYPES_GUIDE.md`). Their paytables were either zero-edge figures rounded to five decimals (bitino) or casino paytables with published edges of 18% to 29% (ton-craps, gilt); none is used. The names, paytables and C here are Ridge's own; no trademarked side-bet name is in the product.

| Odds behind a contract on | Pays (Pass, Come) | Pays (Don't Pass, Don't Come) | Par rows | C |
| --- | --- | --- | --- | ---: |
| 4 or 10 | 2:1 | 1:2 | craps.take_odds.4, craps.lay_odds.4 | 0 |
| 5 or 9 | 3:2 | 2:3 | craps.take_odds.5, craps.lay_odds.5 | 0 |
| 6 or 8 | 6:5 | 5:6 | craps.take_odds.6, craps.lay_odds.6 | 0 |

55 bets, and odds behind any contract with a point (marked "earns 0 EDGE"). ID 32 is retired and cannot be booked. Old records at ID 32 still replay as Any Craps. A line contract's expected working rolls, 3.376 (557/165), is its come-out roll and then, with chance 2/3, the race to its point.

**Bets above 5% of their stake** (Revision 3 lists them by name): YES 4 and YES 10 (6.667%), and YES 4 PRESSING and YES 10 PRESSING (6.667% over a life unpressed; each press is a fresh race at the same C per roll), the Field (5.556%), the four Hard ways (11.111% on 4 and 10, 9.091% on 6 and 8), every NEXT (2 and 12 13.889%, 3 and 11 11.111%, 4 and 10 12.500%, 5 and 9 11.111%, 6 and 8 9.722%, 7 16.667%), and every bonus bet: Low steps and High steps (10.397%), Whole ridge (10.093%), Beacons (9.689%), Cairn (9.748%). YES 3 and YES 11, plain or PRESSING, cost exactly 5%, so they are not in this list.

**Not offered from the engine's catalogue:** Any Craps, C·E, and the engine's working and off switches (every bet works on every roll, the engine's default).

**Bets placed mid-hand, exactly.** A joining book's C is the same as an opening book's, bet by bet: a YES, NO, Hard way, Field or NEXT is priced per roll and the rolls are memoryless; a Come or Don't Come's whole life is credited on its first working roll, which is its own come-out wherever the puck stands; a Pass Line or Don't Pass is taken only on a come-out. `par_ridge.rs` proves it by solving, for every bet of the catalogue joined on a come-out and on each of the six points, the chain of states from the joined table exactly: the EDGE credited is the expected loss, to the unit, alone, with odds, and in a mixed book with odds, presses and take-downs. Every bonus bet and a Pass Line or Don't Pass on a point is refused.

**The hand's story** (`craps::story`, from its rolls alone; the hand's leaf and `casinoCraps` serve it): every roll in order, the point now and the roll that set it, the rolls that set and made points, how often each total came, the different points made and the Pass Line wins, and whether the hand ended at a seven-out. `par_ridge.rs` enumerates every run of six totals and holds the points made to BEACONS' beacons and the Pass Line wins to CAIRN's stones on every one, and the hand over exactly at the seven-out, when every bet is decided.

## What the chain reserves

At acceptance a book reserves its worst case: its stake plus 1x odds on each line contract (`mostStake`), and every bet's best win summed, odds included (`maxProfit`: 3× a Pass or Come, 1 + 5/6 of a Don't, 2× the Field, 9/5 of a YES 4, a YES PRESSING's whole chain of presses, and so on). A book that joins a hand reserves its own worst case the same way; A1 (and its 0.5% for a long shot) judges it together with the hand's other open books, which watch the same rolls. No bet's best win passes 1,000 times its stake: BEACONS' sixth beacon, 999:1, returns exactly 1,000 times, the most the house allows. A book holding BEACONS, CAIRN (100:1) or WHOLE RIDGE (170:1) is a long shot (a bet above 100 times), held to A1 at 0.5%.

## Worked example

A book of Pass Line 10, YES 6 10 and Hard 8 5 MINE. Come-out roll 3 + 3: the puck goes on at 6, the Pass Line travels to 6, YES 6 wins 11.66666… → 21.666666666666666666 back, Hard 8 stays. That roll credits 10·7/495 + 10·1/216 + 5·1/36 = 0.3265… EDGE. Odds 10 behind the Pass Line (credits nothing). Next roll 4 + 4: Hard 8 wins 45 → 50 back; it credits 5·1/36 (Pass Line, its life already credited, adds nothing). Next roll 2 + 4: the Pass Line wins 10 and its odds 12 → 42 back. The round settles in the next block: 25 + 10 staked, 113.666… back, EDGE 0.4654… in all.
