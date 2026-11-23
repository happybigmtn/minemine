# Conformance: the Rust core against the TypeScript engine

The engine in `chain/core` and the skill tables in `chain/skill` are held to the TypeScript engine in `app/platform/core` and to the app's rules (`app/games/*`) by vectors. The TypeScript plays heats and records them. The Rust plays the same inputs and must show the same things.

## Run the check

```
cargo test -p mine-conformance -- --nocapture
```

It needs no Node. The vectors are committed in `vectors/`.

## Regenerate the vectors

Use the consuming application checkout to regenerate vectors against its TypeScript sources.

```
cd chain/conformance/gen
npm install          # @noble/hashes only, inside this directory
npm run skill        # writes the skill tables' vectors to ../vectors/
```

The generator imports `app/platform/core/src` and the games under `app/games/` directly and runs on plain Node 22.18 or later. The repository root needs no install: `hooks.mjs` resolves `@noble/hashes` from this directory. `OUT=<dir>` writes somewhere else, and `MINE_VECTORS=<dir>` points the Rust tests at it.

Regenerate when `app/platform/core` or a table's rules under `app/games/` change (a new import of the app). A changed vector file is then the review: it shows the Rust must change too.

## The four skill tables

`gen/skill.ts` (`npm run skill`, about a minute) plays Roulette with lanterns, Dragon Tiger and Craps on the app's rules as they stand (`app/games/{roulette,dragon-tiger,craps}/src` and the kit, `app/platform/core/src/kit.ts`) and writes `vectors/skill.jsonl`, `skill-counts.json` and `skill-paid.json` in the same format. `tests/heats.rs`, `the_skill_tables_match_the_typescript_rules`, holds `chain/skill` to them: 400 heats (100 a table, Blackjack the fourth), 48,686 inputs, 44,194 events, 4,438 refusals and 361,552 views, byte for byte, 49 of them through a tie round. The heats vary seats (2 to 8), the rounds, antes, spark caps, finish weights and phase lengths (zero and odd ones), the tables' own presets dealt or mixed, staked heats, seats set away, late seeds and injected actions (unknown types, a used lantern, a card not held, a seat that does not exist, an undo with nothing to undo). `tests/paid.rs` holds each table's paid places.

The port is narrower than the TypeScript where a lever is not the table's rule: Roulette's opening ante is the whole ante, Dragon Tiger's Dragon card is never shown before the choice, Craps has no levers off its rule (its rolls go on to a 7), and Craps and Dragon Tiger take 0 to 5 sparks on both sides, the recorded heats holding 0 too (`docs/build/CHAIN-TABLES.md`, section 16).

## The Well

`TABLE=the-well npm run skill` (about 15 s) plays The Well (`app/games/the-well/src`) and writes its own files, `vectors/well.jsonl`, `well-counts.json` and `well-paid.json`, so the four tables' vectors stay byte for byte as they were. `tests/heats.rs`, `the_well_matches_the_typescript_rules`, holds `chain/skill/src/well.rs` to them: 320 heats, 13,007 inputs, 14,175 events, 821 refusals and 71,744 views, 106 through a tie round. `every_mutation_of_the_wells_rules_is_caught` plays the same heats under nine deliberate rule mutations (`well::mutant`) and requires each to fail some of them. `WELL_HEATS` sets the count.

## The engine's own vectors

`tests/heats.rs`, `rust_heats_match_the_typescript_engine`, against `vectors/heats.jsonl`: 160 heats of High Card, the engine's own reference game (`platform/core/test/high-card.ts`, ported in `src/high_card.rs` as a fixture), driven input by input: 5,944 inputs, 5,860 events, 437 refusals and 40,702 views (`vectors/counts.json`). High Card covers sealed phases and phases that end early once every live seat is ready.

- The inputs are every call made on the TypeScript `Heat`, in order: joins (with refusals), `trim`, `start`, each `act` with its refusal, each `tick` that caused an event, `setLive`, and each seed handed in late.
- After every input the Rust heat must give the same events (cues included), the same game state, the same scores, the same view for every seat and for a spectator, and the same action cue for every viewer. Each is canonical JSON, held as a hash per input and a rolling digest per heat.
- At the end: scores, ranks, places, shares, the log hash, the scores hash, the settlement scores, and the payouts from a pool of the buy-ins less a 2% rake. Then the Rust replays its own log and must get the same round scores as the TypeScript replay.

`tests/direct.rs`, against `vectors/direct.json`: the generator's draws (seeded, from a seed, `int(n)` for twelve values of n), canonical JSON and keccak, 200 cases of ranking, shares, payouts and settlement hashes with ties and negative scores, and local and derived seeds. `a_tampered_log_is_refused_for_its_reason` plays the first High Card heat again, requires its log hash to be the TypeScript's, and refuses twelve tamperings of that log with the engine's reason.

`tests/paid.rs` holds each skill table's paid places to `skill-paid.json`, `sprint-paid.json` and `well-paid.json`.

**What went (2026-11-15, `docs/build/REMOVED.md`).** These vectors once held 1,760 heats: Roulette before the redesign, High or Low, Social Craps, Dragon Tiger and Dream Catcher besides High Card, with `bots.json` (300 heats of Classic Roulette's Rust bots), `paid.json` and `gen/gen.ts`, which wrote them. Those games, their crates and `chain/bots` were removed; the High Card heats were kept from the same file, and the tampered logs (Roulette logs) were replaced by the High Card check above. Git history holds the rest.

## Where the Rust is narrower than the TypeScript

- Numbers are whole. `Json` refuses a fraction or an exponent, and an action's parameter is a string, an i64 or a boolean. The TypeScript accepts a fractional amount and lets the game refuse it. On chain it never parses.
- A share of the pool is the exact pair (basis points, tie size), where the TypeScript holds a float. Payouts are u128 with the same rounding.
- Errors the TypeScript throws are `Result`s. A game that breaks its contract mid-heat (a bad score count, a heat that never ends) ends the heat with a `Fault` event and no result, where the TypeScript throws and leaves the heat stuck.
- `HeatEvent::Phase` carries `index`, the count of ended phases, which the TypeScript listener reads from the heat. It is not part of the event's JSON.
- The engine returns events from each call. It has no listeners, so nothing can act on a heat from inside an event.
- `decode_log` refuses a negative phase, seat or basis-point value outright. The TypeScript reads them and fails later in the replay.
- Strategy presets are not part of `GameModule`. A skill table's house strategy is the chain's own (`chain/skill/src/house.rs`), not held to the TypeScript's.
