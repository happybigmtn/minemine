# minemine

`minemine` is an open-source, deterministic Rust Layer 1 and modular crate suite for open-economy games, built on **Commonware Simplex** for BFT finality and an overflow-checked application kernel for ledger transitions.

Run it as a standalone game chain—or embed individual crates for deterministic integer accounting, sequential-work (VDF) mining, provably fair randomness, mental-poker cryptography, pooled game tables, and house/escrow settlement directly inside your own games.

## Why minemine for Games

- **Deterministic, overflow-checked ledger (`mine-kernel`):** Exact integer accounting compiled with `overflow-checks = true` in release builds, designed for games and protocols where rounding drift or silent wraps are unacceptable.
- **Fast finality on Commonware Simplex (`node`, `node/validator`):** Clean separation between consensus (`commonware-consensus`) and the application state transition kernel.
- **Built-in game primitives as reusable crates:** Sequential-work VDF mining (`entropy`, `mining`), provably fair randomness (`fair`), mental-poker cryptography (`poker-crypto`, `poker`), pooled game-table division and escrow rules (`table`, `house`, `edge-rules`), and registry/settlement primitives (`registry`, `span-solver`).
- **Verifiable & testable:** Backed by committed cross-language conformance vectors (`conformance/`), full-magnitude property tests (`1e22`–`1e26` wei without stubs), **18 bounded Kani helper harnesses** (`kernel/fv/`), and proof trials (`proofs/`).
- **MIT-licensed & self-contained:** No proprietary coordinator, closed backend, or hosted lock-in.

## Modular Crate Architecture

| Path | Role |
| --- | --- |
| `core/` | Shared protocol types, identifiers, and core primitives (`mine-core`). |
| `kernel/` | Standalone deterministic ledger & state-transition workspace (`mine-kernel`). |
| `entropy/` & `mining/` | Sequential-work delay function (VDF) and mining verification workspace. |
| `fair/` | Provably fair randomness primitives (`mine-fair`). |
| `poker-crypto/` & `poker/` | Cryptographic shuffling/card primitives and poker state rules. |
| `table/`, `house/`, `edge-rules/` | Pooled game-table division, rake, and house/escrow settlement rules. |
| `registry/` & `span-solver/` | Game/module registry and settlement span solver. |
| `node/` & `node/validator/` | Validator node binary integrating Commonware Simplex with `mine-kernel`. |
| `gateway/`, `light/`, `web/` | Polite HTTP gateway, light client verification, and web client crates. |
| `skill/` | Reusable agent/game skill interface (`mine-skill`). |
| `conformance/` | Committed conformance vectors and TypeScript vector generator (`conformance/gen/`). |
| `kernel/fv/` & `proofs/` | Bounded Kani helper harnesses, proof manifests, and proof trial experiments. |
| `bench/` & `scripts/` | Benchmarks, localnet harness (`scripts/localnet.py`), and release verification scripts. |
| `site/` | Static protocol documentation site ([`site/index.html`](site/index.html)). |

## Quickstart: Build & Test

Install Rustup and the native compiler tools required by the locked dependencies. Rustup automatically picks up the pinned toolchain from `rust-toolchain.toml`.

```sh
cargo check --locked --workspace --all-targets
cargo test --locked --workspace
cargo test --locked --manifest-path kernel/Cargo.toml
cargo test --locked --manifest-path entropy/Cargo.toml --workspace
```

The committed conformance vectors let the full Rust test suite run standalone from a fresh clone; see [conformance/README.md](conformance/README.md) for vector format and regeneration details, and [bench/README.md](bench/README.md) for benchmarking.

To spin up a local test network, explore [scripts/localnet.py](scripts/localnet.py) and the [local node and verification guide](site/operate.html).

## Security, Formal Verification & Conformance

`minemine` favors strict integer determinism, explicit error bounds, and reproducible verification over implicit trust:

- **Arithmetic safety:** Release builds enable `overflow-checks = true` so ledger sums trap instead of wrapping.
- **Bounded Kani helper proofs (`kernel/fv/`):** **18 bounded Kani helper harnesses** verify core helpers (supply conservation, fee routing, vesting bounds, bonding curves, custody quorum/delay caps, settlement ceilings, and table pool division) under explicit input bounds and `-Z stubbing` substitutions. **The kernel is not claimed to be wholly or unboundedly formally proved**; full-magnitude entry points (`1e22`–`1e26` wei) are tested without stubs separately. See [kernel/fv/README.md](kernel/fv/README.md), [kernel/fv/PROOFS.md](kernel/fv/PROOFS.md), and the drift check in [`kernel/fv/check_manifest.py`](kernel/fv/check_manifest.py).
- **Proof trials (`proofs/`):** Additional experimental Kani and Bend harnesses documented in [proofs/README.md](proofs/README.md).
- **Conformance suite:** Deterministic vectors ensure external TypeScript/game clients and Rust consensus nodes agree on every state transition and edge case.

## Protocol Site & Specifications

Start with the [protocol site](site/index.html), the [Commonware comparison](site/commonware.html), and the [local node and verification guide](site/operate.html).

- **Architecture:** [KERNEL design](docs/build/KERNEL.md), [validator design](docs/build/VALIDATORS.md), [upgrade design](docs/build/UPGRADES.md)
- **Standards & rules:** [V2 economy](docs/economy/MINE-ECONOMY-V2.md), [V3 launch rules](docs/economy/MINE-EMISSION-V3.md), [token standard](docs/economy/MINE-TOKEN-STANDARD.md), [custody standard](docs/custody/CUSTODY-STANDARD.md)

The static site is ready to serve directly from `site/`. To publish it on GitHub Pages, select GitHub Actions as the Pages source and run the **Protocol docs** workflow ([`.github/workflows/pages.yml`](.github/workflows/pages.yml)).

## Contributing & Maintenance

Contributions, game integrations, and security reviews are welcome. Before submitting a pull request, run the locked workspace, `kernel`, and `entropy` test suites above.

High-impact areas for contributors and automated review/security workflows:

- **Security & cryptographic review:** Auditing `poker-crypto/`, `entropy/`, `fair/`, `gateway/`, custody quorum/delay enforcement, and transaction admission.
- **Formal verification expansion:** Growing bounded Kani coverage in `kernel/fv/` and closing gaps between stubbed helpers and full-magnitude entry points.
- **Consensus & gateway resilience:** Hardening Commonware Simplex validator operations, upgrade safety, and polite gateway rate-limiting.
- **Conformance & developer ergonomics:** Expanding vectors, standalone client bindings, and documentation for game studios integrating individual crates.

## License

[MIT](LICENSE). See [third-party notices](THIRD-PARTY.md) for attribution (including Commonware licenses).
