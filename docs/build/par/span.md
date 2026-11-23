# Span: par sheet

Span is the Adit's Blackjack (`docs/design/CASINO-GAMES.md`, entry 9): game 104 on the chain, a round of many steps. Its rules are the EDGE engine's (`chain/edge-rules/src/blackjack.rs`, from rsociety-company `products/edge` at `ac167797`, `src/blackjack/rules.rs`; CASINO-GRILL G3). How a round runs on the chain is `chain/house/src/games/span.rs`. Its expected cost is the exact basic-strategy figure that CASINO-SPEC Revision 3 names as a deliverable ("Blackjack's C"). The solver that computes it is `chain/span-solver`, and its result is `docs/build/par/span-solver.json`.

## The rules

- **Shoe.** Eight decks (416 cards), fresh every round (G19).
- **Payouts.** A win pays 1 to 1 and a natural pays 3 to 2. A natural against the dealer's natural is a push.
- **Dealer.** Stands on all 17s, soft 17 included. Peeks under an ace or a ten: a dealer's natural ends the round before any choice, and takes the stake (or pushes a natural).
- **Double.** On any two cards, after a split as well.
- **Split.** Any two cards of one value (a ten with a king included), to four hands; each new hand takes the stake again. Split aces take one card each and are never split again; 21 there pays 1 to 1.
- **Insurance.** Offered under an ace, before the peek: half the stake, pays 2 to 1 on the dealer's natural.
- **Choices.** Thirty seconds for each; when time runs out the hand stands and insurance is declined (G31).
- **Not taken.** The Pairs and 21+3 side bets (G3). No surrender.

## The draws

Every card is drawn by the chain's draw interface at the step that shows it (`chain/house/src/draw.rs`: a 128-bit keccak word with exact rejection), from the seed of the view after the block that carried the choice. A card is a position among the 416 not yet shown. Nothing not yet shown is in the round's state.

- **The opening step** deals the player's first card, the up card and the player's second, each uniform among the positions not shown.
- **The peek** under a ten (or under an ace, after the insurance choice) is a draw of one position among the `n` not shown. If its card makes the dealer's natural (a ten under an ace, an ace under a ten), it is the hidden card and is shown, with chance exactly `t/n` (`t` the cards not shown that make it). Otherwise nothing of it is kept, and the round records only that the dealer has no natural.
- **After a clear peek**, every card is drawn from a shoe that holds one unknown card that cannot make the natural. A card that could make it weighs `n − t` and any other `n − t − 1`, out of `(n − t)(n − 1)`. That is the chance of the card when the unknown card is uniform among those that cannot make the natural. `par_span.rs` enumerates every value of the draw and checks each position's count against this weight.
- **The dealer's hidden card** is drawn when the dealer plays: uniform among the cards not shown, and among those that cannot make the natural where the dealer peeked. The dealer then draws, uniform among the cards not shown, while some hand can still win and its total is below 17.

## Expected cost, exactly

**The main bet.** One unit staked on the main bet, played by the engine's declared basic strategy with insurance declined, against a fresh eight-deck shoe:

| Figure | Exact | Decimal |
| --- | --- | --- |
| Expected net per unit | −100434720809535673480804234420345364348536957633 / 23223096779137014173037683050061666913138787090125 | −0.0043247772579479339774… |
| House edge (per unit of the main bet) | its negation | **0.43248%** |
| Expected stake per unit (doubles and splits included) | 35601746632616089 / 31446601156262565 | 1.1321333728788693007… |
| **C per unit staked** (the house edge over the expected stake) | 100434720809535673480804234420345364348536957633 / 26291642885256793933271676578718254048786872137825 | **0.0038200245320483598359…** (0.38200%) |

**Why C is per unit staked.** G16 says the main bet earns a fixed C, and doubles and splits add C on their extra stake at that rate. For a round played by basic strategy to earn in expectation exactly what the house expects to win from it (the owner's test 4), the rate must be the expected loss divided by the expected stake. The house edge per unit of the main bet (0.43248%) would credit 13% too much, because doubles and splits add stake. So every MINE staked, whether on the deal, a double or a split, earns 0.38200…% of a MINE as EDGE, and a round played by basic strategy earns 0.43248% of its main stake in expectation.

A player who plays worse than basic strategy earns the same EDGE per MINE staked (CASINO-SPEC user story 43).

**Insurance.** Its exact C is taken from the shoe at the offer: `1 − 3t/n` of its stake, with `n` = 413 cards not shown and `t` the tens among them. Insurance is above 5% of its stake, so it is listed here by name.

| Player's two cards hold | t | C of insurance | |
| --- | --- | --- | --- |
| no ten | 128 | 29/413 | 7.022% |
| one ten | 127 | 32/413 | 7.748% |
| two tens | 126 | 5/59 | 8.475% |

**How EDGE is credited.** The main bet's C is credited on its stake when the book is accepted. A double's or split's C is credited on its stake at the step that deals its cards. Insurance's C is credited at the step that peeks. The C has a 165-bit denominator, so it does not fit the chain's `Frac`. `games/span.rs` `cost_parts` credits it exactly: stake times numerator over denominator, by 384-bit long division, to whole units and 10^-18 of a unit, both rounded down, as `round::cost_of` does for every other game. The catalogue shows the nearest fraction with a 64-bit denominator, 16948257161066653 / 4436688041890327707, which is within 1.1 × 10^-38 of C.

A choice that adds stake and ends the players' play has its C credited before the round ends. Such a choice is a last double or split, or insurance when the peek finds a natural or the player's natural ends the round. The round stays open for one step that the timeout rule makes at once (`Game::wait_ms` of 1 ms). The dealer's cards are drawn there.

## Worst case

A book of stake `s` reserves its most stake, `8.5 s`: four hands, each doubled, plus insurance. It also reserves its most profit, `8 s`: four doubled hands won. Insured, a dealer's natural ends the round with at most `+s` net. The top return is 9 times the stake, inside the 1,000× cap and not a long shot.

## The solver

`chain/span-solver` (`span-solve part` and `combine`) computes the figures above exactly. It is composition-dependent: every card comes from the shoe as it stands once the cards before it are gone. Its arithmetic is exact: every value is kept as residues modulo ten 62-bit primes, beside a floating-point shadow. Every path's chance is a count over the falling count of cards left, so each figure times `2·(416)_27` is an integer (27 is the deepest path). The Chinese remainder theorem rebuilds that integer, which is reduced to lowest terms. The rebuild is checked two ways: every subset of nine lanes gives the same integer, and the fraction agrees with the shadow.

It uses three exact consequences of a path's chance depending only on the multiset of cards it draws:

1. **The hidden card is drawn last.** Each leaf is weighted by the chance that a card from the shoe as it then stands cannot make the natural.
2. **Splits are dealt first, then played.** Whether a split hand splits again depends only on its second card and the hand count, so second cards are drawn first, in the engine's order.
3. **Each split hand is played alone.** The other hands' hits can be drawn after the dealer's cards, so they sum out.

`span-solver/src/brute.rs` enumerates the engine's own procedure card by card: first card, up card, second card, hidden card, the peek, hands in the engine's order (a split deals the split hand's card and then the new hand's), and the dealer. It uses none of these shortcuts. On three small shoes it agrees with the solver exactly, residue by residue, in both the expected net and the expected stake. The shoes are chosen to reach four hands, split aces, and natural-finding peeks under both an ace and a ten.

**The run.** On a fleet build host (12 cores), from commit `4ec8e6c0` (sources shipped with `git archive`): 10 up cards in 20.2 s, 558,030 dealer shoes, deepest path 27 cards. Reproduced on the lane's workstation in 13.7 s with the same fractions. Each up card's contribution (net, extra stake) is in `span-solver.parts.jsonl`.

**Cross-checks.**

- The same solver gives 0.40592% at 6 decks and 0.19583% at 2 decks. Both agree with published tables for these rules, about 0.40% and 0.19%.
- The engine's own Monte Carlo estimate at these rules is 0.4247% ± 0.11 (`blackjack.main.basic_strategy_estimate`, 4,000,000 rounds).
- 200,000 rounds through the chain's rules module and draws, by basic strategy, agree with the exact mean net and mean stake within sampling error (`par_span.rs`).

## Tests

| Test | What it holds |
| --- | --- |
| `chain/span-solver` unit tests | The solver against plain enumeration on three shoes; the dealer's compositions; exact arithmetic |
| `chain/span-solver/tests/committed.rs` | The eight-deck shoe solved again equals the committed fractions, lane by lane |
| `chain/house/tests/par_span.rs` | The chain's constants equal the committed fractions. Quotes credit `cost_parts` exactly. Insurance's three costs. Every draw's law by enumeration. The engine's procedure: naturals, peeks, insurance, four-hand splits with doubles after them, split aces, refusals, timeouts. The Monte Carlo agreement. Every raise credits exactly its stake's C |
| `chain/node/tests/span.rs` | Through the node: acceptance reserves the worst case and credits the stake's exact C. Every double, split and insurance credits its own. The balance moves by the net. Records replay. A hand left alone stands after thirty seconds. Wrong choices are refused |
