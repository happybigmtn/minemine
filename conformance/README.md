# Conformance: the Rust core against the TypeScript engine

The Rust port in `chain/core`, `chain/roulette` and `chain/bots` is held to the TypeScript engine in `app/platform/core` and `app/games/roulette` by vectors. The TypeScript plays heats and records them. The Rust plays the same inputs and must show the same things.

## Run the check

```
cd chain
cargo test -p mine-conformance -- --nocapture
```

It needs no Node. The vectors are committed in `vectors/` (4.2 MB).

## Regenerate the vectors

```
cd chain/conformance/gen
npm install          # @noble/hashes only, inside this directory
npm run gen          # about 4 minutes, writes ../vectors/
```

The generator imports `app/platform/core/src` and `app/games/roulette/src` directly and runs on plain Node 22.18 or later. The repository root needs no install: `hooks.mjs` resolves `@noble/hashes` from this directory. `OUT=<dir>` writes somewhere else, and `MINE_VECTORS=<dir>` points the Rust tests at it. `HEATS`, `HIGH_CARD_HEATS`, `HIGHLOW_HEATS`, `CRAPS_HEATS`, `DT_HEATS`, `DC_HEATS` and `BOT_HEATS` set the counts. `FROM=<index>` writes only the heats from that index on (with `OUT`), to iterate on one game's port; the Rust test then checks just those with `MINE_VECTORS`.

Regenerate when `app/platform/core` or `app/games/roulette` change their rules (a new import of the app). A changed vector file is then the review: it shows the Rust must change too.

## The four skill tables

`gen/skill.ts` (`npm run skill`, about a minute) plays Roulette with lanterns, Dragon Tiger and Craps on the app's rules as they stand (`app/games/{roulette,dragon-tiger,craps}/src` and the kit, `app/platform/core/src/kit.ts`) and writes `vectors/skill.jsonl`, `skill-counts.json` and `skill-paid.json` in the same format; the older games' vectors are not touched, and `gen.ts`, which imports games the app no longer has, is not run. `tests/heats.rs`, `the_skill_tables_match_the_typescript_rules`, holds `chain/skill` to them: 400 heats (100 a table, Blackjack the fourth), 48,953 inputs, 44,544 events, 4,380 refusals and 362,995 views, byte for byte, 45 of them through a tie round. The heats vary seats (2 to 8), the rounds, antes, spark caps, finish weights and phase lengths (zero and odd ones), the tables' own presets dealt or mixed, staked heats, seats set away, late seeds and injected actions (unknown types, a used lantern, a card not held, a seat that does not exist, an undo with nothing to undo). `tests/paid.rs` holds each table's paid places.

The port is narrower than the TypeScript where a lever is not the table's rule: Roulette's opening ante is the whole ante, Dragon Tiger's Dragon card is never shown before the choice, Craps has no levers off its rule (its rolls go on to a 7), and Craps and Dragon Tiger keep 1 to 5 sparks while the TypeScript also takes 0 for measurement (`docs/build/CHAIN-TABLES.md`, section 13).

## The Well

`TABLE=the-well npm run skill` (about 15 s) plays The Well (`app/games/the-well/src`) and writes its own files, `vectors/well.jsonl`, `well-counts.json` and `well-paid.json`, so the four tables' vectors stay byte for byte as they were. `tests/heats.rs`, `the_well_matches_the_typescript_rules`, holds `chain/skill/src/well.rs` to them: 320 heats, 13,007 inputs, 14,175 events, 821 refusals and 71,744 views, 106 through a tie round. `every_mutation_of_the_wells_rules_is_caught` plays the same heats under nine deliberate rule mutations (`well::mutant`) and requires each to fail some of them. `WELL_HEATS` sets the count.

## What is compared

`tests/heats.rs`, against `vectors/heats.jsonl`: 1,760 bot-played heats, 640 of Roulette, 160 of High Card, and 240 each of High or Low, Social Craps, Dragon Tiger and Dream Catcher.

- The inputs are every call made on the TypeScript `Heat`, in order: joins (with refusals), `trim`, `start`, each `act` with its refusal, each `tick` that caused an event, `setLive`, and each seed handed in late.
- After every input the Rust heat must give the same events (cues included), the same game state, the same scores, the same view for every seat and for a spectator, and the same action cue for every viewer. Each is canonical JSON. For most heats the vector holds a hash of them, 3 bytes per input and a 32-byte rolling digest per heat. Six small heats hold the full text, so a mismatch can be read.
- At the end: scores, ranks, places, shares, the log hash, the scores hash, the settlement scores, and the payouts from a pool of the buy-ins less a 2% rake. Then the Rust replays its own log and must get the same round scores as the TypeScript replay.
- The heats vary seats (2 to 8), strategy fields (the house mix with the house timing, all twelve presets, random mixes), options (spins, multipliers, `share: none`, caps of one chip and of the whole hand, a 300-point chip, a 50-point chip, short phases, zero-length show phases), payout splits and schemes, staked heats with paid bot receipts and their refusals, trimmed tables, seats set away, seeds that arrive late, a clock that steps back, and injected illegal actions.
- High Card is the engine's own reference game (`platform/core/test/high-card.ts`), ported in `src/high_card.rs` as a fixture. It covers what Roulette does not: sealed phases, and phases that end early once every live seat is ready.

`tests/direct.rs`, against `vectors/direct.json`: the generator's draws (seeded, from a seed, `int(n)` for twelve values of n), canonical JSON and keccak, 200 cases of ranking, shares, payouts and settlement hashes with ties and negative scores, local and derived seeds, and 17 tampered logs that the replay must refuse with the TypeScript's own reason.

`tests/bots.rs`, against `vectors/bots.json`: 300 heats where the Rust bots play from only a seed, a field and a timing, and must produce the TypeScript `playHeat`'s log hash, scores and length.

## Counts (2026-11-12, Roulette as the app draws it at 60919e6, High or Low, Craps, Dragon Tiger, Dream Catcher)

| What | Count |
|---|---|
| Heats driven input by input | 1,760 (640 Roulette, 160 High Card, 240 each of High or Low, Craps, Dragon Tiger, Dream Catcher) |
| Inputs compared | 205,027 (Craps 15,545; Dragon Tiger 16,179; Dream Catcher 12,797) |
| Events compared | 203,686 (15,843; 17,895; 14,013) |
| Refusals compared | 8,004 (1,047; 583; 468) |
| Views compared | 1,426,201 (111,272; 111,609; 91,392) |
| Heats played by Rust bots from a seed | 300 |
| Heats that differ | 0 |

The generator took about 9 min on a fleet build host (one core of a shared 12-core host); the Rust check
40 s. Re-checked on these vectors: a shared Roulette spot's split rounded up instead of down fails
313 of 640 Roulette heats and 167 of 300 bot heats; High or Low's pot split rounded up fails 84 of
its 240 heats.

High or Low (`app/platform/shell/src/games/highlow`, ported in `chain/highlow`) is the app's Play
Now game. Its heats vary seats (2 to 8), its options (rounds, phase lengths, the pot), its three
presets dealt to seats or mixed, staked heats, seats set away, late seeds and injected actions
(the double before a call, unknown types, extra parameters, a seat that does not exist). Its phase
is sealed, so these also hold the engine's sealed cues to the TypeScript's.

Social Craps (`app/games/craps/src`, ported in `chain/craps`) varies seats (2 to 8), every board
the simulation compared, one to three chips a roll, no carry, no solo bonus, set antes, zero-length
show phases and throw times whose 70% the TypeScript rounds as a float, its twelve presets dealt
or mixed (the house mix, the pair), staked heats, seats set away, late seeds and injected actions
(unknown types, a number off the board, a second chip, extra parameters, a seat that does not
exist). Adding it changed none of the earlier vectors: the first 1,040 lines, `direct.json` and
`bots.json` are byte for byte what they were. Re-checked: Craps's pot split rounded up fails 41 of
its 240 heats; the dice's flight time computed exactly (`(7 * throwMs + 5) / 10`) instead of as
the TypeScript's float fails 52.

Dragon Tiger (`chain/dragon-tiger`) and Dream Catcher (`chain/dream-catcher`) are sealed games,
so their heats also hold the sealed cues. Dragon Tiger's vary long shots paid more, a two-deck shoe
over 24 rounds, no deal again on a tie, other weights, zero and odd phase lengths; its winners'
split rounded up fails 146 of 240, its odds truncated instead of rounded all 240, Dragon as the
favourite on a level shoe changed to Tiger 49. Dream Catcher's vary the `alone` contest, other faces
and wheels, no multipliers, chains of four, no carry and other spin counts; a shared prize rounded
up fails 67, the wheel laid out without the TypeScript's `% 1` all 240. Adding each changed none of
the earlier vectors.

**A fraction.** The generator's `canon` writes a number that is not whole as `{"ppm": n}`, its
value in millionths rounded half up, which is how the Rust carries it (Craps's win `size`,
`chain/craps/src/lib.rs`, `ppm`). Before this lane it refused one; no earlier vector has one.

## The check bites

Each change below was made to the Rust alone, the tests run, and the change undone. The rows other than the split are from the earlier Roulette (2026-11-11); the split was re-checked on 2026-11-12 (above).

| Change | Result |
|---|---|
| A shared spot's split rounds to nearest instead of down | the heat test fails, and 129 of 300 bot heats differ |
| Tied seats are ordered by the higher seat first | the ranking test fails |
| No clamp when the clock steps back | 30 heats fail |
| A sealed action's cue is shown to every viewer | 129 heats fail |
| The generator rotates by 20 bits instead of 21 | every heat differs |
| The bots round a half down instead of up | nothing fails: no bot timing in these vectors lands on an exact half |

## Where the Rust is narrower than the TypeScript

- Numbers are whole. `Json` refuses a fraction or an exponent, and an action's parameter is a string, an i64 or a boolean. The TypeScript accepts a fractional amount and lets the game refuse it. On chain it never parses.
- A share of the pool is the exact pair (basis points, tie size), where the TypeScript holds a float. Payouts are u128 with the same rounding.
- Errors the TypeScript throws are `Result`s. A game that breaks its contract mid-heat (a bad score count, a heat that never ends) ends the heat with a `Fault` event and no result, where the TypeScript throws and leaves the heat stuck.
- `HeatEvent::Phase` carries `index`, the count of ended phases, which the TypeScript listener reads from the heat. It is not part of the event's JSON.
- The engine returns events from each call. It has no listeners, so nothing can act on a heat from inside an event.
- `decode_log` refuses a negative phase, seat or basis-point value outright. The TypeScript reads them and fails later in the replay.
- Strategy presets are not part of `GameModule`. They are off-chain and live in `mine-bots`.
