# minemine

minemine is the Rust chain for MINE. It uses Commonware Simplex for finality and an application-defined kernel for ledger transitions.

Start with the [protocol site](site/index.html), [Commonware comparison](site/commonware.html) and [local node and verification guide](site/operate.html). The [KERNEL design](docs/build/KERNEL.md), [validator design](docs/build/VALIDATORS.md) and [upgrade design](docs/build/UPGRADES.md) explain the chain rules. The [V2 economy](docs/economy/MINE-ECONOMY-V2.md), [V3 launch rules](docs/economy/MINE-EMISSION-V3.md), [token standard](docs/economy/MINE-TOKEN-STANDARD.md) and [custody standard](docs/custody/CUSTODY-STANDARD.md) track proposed rules and their release status.

## Build

Install Rustup and the native compiler tools required by the locked dependencies. Rustup reads the repository's toolchain pin.

```sh
cargo check --locked --workspace --all-targets
cargo test --locked --workspace
cargo test --locked --manifest-path kernel/Cargo.toml
cargo test --locked --manifest-path entropy/Cargo.toml --workspace
```

The committed conformance vectors let the Rust tests run from this checkout. The TypeScript generator in `conformance/gen/` regenerates its vectors against the application source in the consuming repository. The indexer is a separate service there.

The static site is ready to serve from `site/`. To publish it, select GitHub Actions as the Pages source and run the **Protocol docs** workflow.

## License

[MIT](LICENSE). See [third-party notices](THIRD-PARTY.md) for attribution.
