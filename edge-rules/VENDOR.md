# Vendored: the EDGE engine's pure rules

This crate is a pinned copy of the pure rule and maths code of the EDGE engine, for the casino on the Draupnir chain (`docs/build/CASINO-SPEC.md`, "The engine"; grilling question G10). Nothing from the Solana programs, the terminal interface or a random-number library comes with it: every draw on the chain comes from the round's chain seed (`chain/house/src/draw.rs`).

| | |
|---|---|
| Repository | `happybigmtn/rsociety-company`, directory `products/edge` |
| Commit | `ac167797b18903b9ad1ae7cd03cc04279cb328df` (2026-11-14) |
| Copied | 2026-11-14, by the chain builder of the casino slice `roulette-dragon-tiger` |

## What was copied, and from where

| Here | Source | sha256 of the source at the commit |
|---|---|---|
| `src/american_roulette.rs` | `src/american_roulette/rules.rs` | `8cbd13f1aca6d38c8bb9b2ed6a6cd18af42dc4a68a470cef7b29ee93bb3299f2` |
| `src/dragon_tiger.rs` | `src/dragon_tiger/rules.rs` | `334890e0e62cec66e6207262acd44c6857677081e6b30e2e472dc624fbe9fae9` |
| `src/card.rs` | `src/baccarat/rules.rs` (`Card`) | `67d81de17d399a1ab726d36af3b7ba4c3efa9d558dc56a53c7965a40657108c6` |
| `src/law.rs` and `vendor/wager-params-v2.subset.json` | `research/economics/model/inputs/wager-params-v2.json`, the rows whose `game` is `american-roulette` or `dragon-tiger`, unchanged | `217195c580ccf406b8827781f8902798b4d5506e10b5f94121adbce3c2fc1c9a` |
| `src/craps.rs` | `src/craps/demo.rs` (`Bet`, its ratios and labels, `outcome`, `odds_ratio`, the removal rule and `DemoTable::roll`'s settlement and puck), and `src/craps/economy.rs` (`law_row`) | `284cbae557b01a4c9f10eb742af6bd44e85da07e4877fda8fee2dd6875c883d2` |
| `vendor/wager-params-v2.craps.json` (`craps::LAWS`) | `research/economics/model/inputs/wager-params-v2.json`, the rows whose `game` is `craps`, unchanged | as above |
| `src/baccarat.rs` | `src/baccarat/rules.rs` (`score`, `banker_draw`, `deal`, `payout` on the commission shoe, the targets Player, Banker, Tie, Player Pair and Banker Pair) | `67d81de17d399a1ab726d36af3b7ba4c3efa9d558dc56a53c7965a40657108c6` |
| `vendor/wager-params-v2.baccarat.json` (`baccarat::LAWS`) | `research/economics/model/inputs/wager-params-v2.json`, rows `baccarat.player`, `baccarat.banker_commission`, `baccarat.tie`, `baccarat.pair`, unchanged | as above |
| `vendor/fixtures/craps/*.json` | `games/craps/fixtures/*.json`, the twelve recorded fixtures, unchanged (copied 2026-11-15, lane/adit, for Ridge) | byte for byte equal to the commit's |
| `vendor/fixtures/american-roulette/*.json` | `games/american-roulette/fixtures/*.json`, unchanged | listed in `tests/fixtures.rs` |
| `vendor/fixtures/dragon-tiger/*.json` | `games/dragon-tiger/fixtures/*.json`, unchanged | listed in `tests/fixtures.rs` |
| `vendor/source/*.rules.rs` (Baccarat's added 2026-11-15), `vendor/source/craps.demo.rs` | the rules files above, byte for byte, kept to diff against | as above |

## What changed in the copy

The rules are the engine's; only what cannot run on a chain, or is not a rule, was taken out:

- **No `serde`, no `rand`.** The derives are gone, and so are the engine's `Table` (its balance, undo, rebet and `StdRng` demonstration wheel) and Dragon Tiger's shoe, deal and continuation: the chain deals a fresh 8-deck shoe each round from its seed (G19).
- **Stakes are `u128` units.** The engine settles `i64` cents; here a stake is units of 10^-18 MINE, and Dragon Tiger's `settlement` is public and takes a `u128`. The arithmetic is the same: a main bet's tie returns `stake / 2`, rounded down as the engine rounds it, and the chain only accepts stakes that halve exactly.
- **The engine's chip lists, quanta and per-target limits** stay as constants for reference; the chain's limits are its own (A1 to A4, `chain/kernel/src/house.rs`).
- **`law.rs`** holds each wager's exact law as `u128` fractions, copied from the subset file. `tests/laws.rs` checks every figure in it against that file and against an exact enumeration of the draw, and `tests/fixtures.rs` checks every settlement against the engine's recorded fixtures.

## Craps (added 2026-11-15)

Craps was copied from the same commit (`src/craps/demo.rs` is unchanged between `ac167797` and the engine's head on that day). The engine keeps its craps rules inside its demonstration table rather than a `rules.rs`; `src/craps.rs` takes the rules and leaves the table: no balance, undo, rebet, chip list or per-spot limit, and stakes are `u128` units. A roll's settlement is `craps::roll`, the engine's `DemoTable::roll` loop, with profits rounded down as the engine rounds its cents. The odds cap is the engine's 1x. `tests/craps.rs` replays every round of the twelve fixtures (26 rolls: each one's net, return, point and surviving contracts and board bets, and each component's return) and computes every law row from the rules over the dice. How the chain runs a Craps round (the book, the rolls, what earns EDGE when) is `mine-house`'s `games/craps.rs`, not the engine's.

## Baccarat (added 2026-11-15, for Zenith)

Copied from the same commit (`src/baccarat/rules.rs` is byte for byte the engine's head on that day). Only the commission shoe's five targets the chain offers are kept; the no-commission mode, Super Six, the two bonuses, Either Pair and Perfect Pair stay in the engine, and so do its `Table` (book, undo, rebet, betting policy, cut card and the `StdRng` shoe), `Coup` and the continuation. `score`, `banker_draw`, `deal` and `payout` are the engine's, unchanged but for the targets left out. A stake is `u128` units and a win's profit is `stake × n / d` rounded down, as the engine rounds cents; on the chain's 0.01 MINE quantum Banker's 95% is always whole. Banker's law keeps 1 as its `max_profit` above the row's 0.95. `tests/baccarat.rs` checks the third-card rule, the arithmetic, every law against the row, and every law against an exact enumeration of all 13^6 runs of ranks from a fresh 8-deck shoe. How the chain deals and settles a hand is `mine-house`'s `games/zenith.rs`.

## Updating

Copy again from a newer commit, rerun `cargo test -p mine-edge-rules`, and update the commit and the digests above. A change in a law or a fixture is a change in what the casino pays and what it earns EDGE on: it lands with the casino's review of the money path.

## Blackjack (added 2026-11-15, lane/adit, for Span)

`src/blackjack.rs` takes the engine's Blackjack rules from the same commit, by card value rather than card: `score` and the natural (`src/blackjack/rules.rs`, `score`, `hand_result`, `after_insurance`, `dealer_must_draw`, `decide`: double on two cards after a split too, split any two of one value to four hands, split aces one card each and stood), insurance at 2 to 1 on half the stake, and the declared basic strategy the engine prices its main bet by (`research/economics/model/experiments/c1-shoe-conditional/shoes.py`, `basic_action`: eight decks, S17, double after split, no surrender), unchanged. Both sources are byte for byte the same at the engine's head on 2026-11-15 (`rules.rs` sha256 `454b049d150f4a48e36f726e7e934968e422d27b67057c561f06d8daf8fb6701`, `shoes.py` `9a68d7fa4872be82da066f9268ad7f5e884e17eeb97f4dd3a902531f588762a6`). The engine's table, shoe, cut card, side bets and Cash Out stay behind. The engine prices the main bet by a Monte Carlo estimate (`blackjack.main.basic_strategy_estimate`, 0.4247%); the chain's figure is the exact solver's (`chain/span-solver`, `docs/build/par/span.md`: 0.43248% per main unit), inside the estimate's interval. How the chain runs a round is `mine-house`'s `games/span.rs`.
