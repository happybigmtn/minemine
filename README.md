# chain

The MINE app chain: the game core in Rust, the skill tables, the casino, and a local network on Commonware. The design is `docs/chain/ARCHITECTURE.md`, the build plan is `docs/chain/PLAN.md`, and what this lane did is `LANE-REPORT.md`.

| Crate | What it is |
|---|---|
| `core` | The heat engine, the action log and replay, ranking and payouts. A port of `platform/core`. Integers only |
| `skill` | The seven skill tables (`docs/build/CHAIN-TABLES.md`) and their house strategies. Ports of `app/games/*` on the shared kit |
| `table` | The table layer: lobbies, ticks, seating, heats on the engine, the catalogue of games |
| `conformance` | The vector generator (TypeScript) and the tests that hold the Rust to the TypeScript engine and the skill tables to the app's rules |
| `node` | A validator (Simplex with the threshold VRF scheme), the state machine, a gateway, and bots that play through it |

The five game crates of the rules before the redesign (`roulette`, `highlow`, `craps`, `dragon-tiger`, `dream-catcher`) and `bots` (Classic Roulette's strategies) were removed on 2026-11-15 (`docs/build/REMOVED.md`).

## Run

Rust 1.97.1 (`rust-toolchain.toml`), Node 22 or later for the generator, Python 3 for the launcher.

```sh
cargo test                                   # the core, the skill tables, conformance, the state machine
cargo build --release -p mine-node
python3 scripts/localnet.py --validators 10 --heats 2 --out evidence/n10-open.json
python3 scripts/localnet.py --validators 10 --heats 1 --sealed
python3 scripts/localnet.py --validators 10 --heats 2 --stop 3@40      # kill three validators after 40 s
python3 scripts/localnet.py --validators 10 --heats 2 --pause 4@40:20  # stop four for 20 s, then resume them
scripts/campaign.sh                           # every run behind the numbers in the docs
```

The launcher starts each validator as its own process on localhost, starts the bots, samples each validator's CPU and memory, and writes one JSON report. Set `MINE_NODE` to the binary and `MINE_RUN` to a scratch directory if the defaults do not suit.

To regenerate the conformance vectors, see `conformance/README.md`.

The local network's keys come from fixed seeds and a dealer. They are for testing on one machine and nothing else.
