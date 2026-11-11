# Proofs of the money kernel

The harnesses of the proof trial that `docs/build/PROOF-TRIAL.md` defines. That document has the statements, the choice of tool and the plan; this file says how to run what exists and what each run showed. It is updated at the end of every day of the trial.

## What is here

| Path | What |
|---|---|
| `src/table.rs` | Invariant 7, the table pool, on `mine_kernel::rules::divide` and `divide_pool`. Four harnesses, all proven |
| `src/supply.rs` | Invariant 1, supply, on `mine_kernel::apply_in_place`. Two harnesses, neither finished |
| `src/model.rs` | What the harnesses assume in place of 128-bit division, and why |
| `src/pool.rs` | Empty: the batch's quote is next |
| `bend/LAWS.bend`, `bend/PROOF.bend` | The smallest form of invariant 1 in Bend 2: a transfer conserves supply. Proven |
| `SURVEY.md` | The survey of tools behind the choice, with every source |

Nothing in `chain/kernel` is rewritten for the proofs. The harnesses call the kernel as the validators compile it, through its public interface.

## Running them

Kani, once: `cargo install --locked kani-verifier && cargo kani setup`. It puts its own compiler and CBMC under `~/.kani` (about 2 GB with its toolchain).

```bash
cd chain/proofs
cargo kani -Z stubbing --harness a_table_pays_exactly_its_pool_less_the_rake
cargo kani -Z stubbing        # all of them; the two in supply.rs do not finish
```

Bend 2, once: read `https://bend-lang.com/install.sh`, then run it with `BEND_HOME` set to where it should go. It downloads one release archive and checks its sha256.

```bash
cd chain/proofs/bend
BEND_NO_TELEMETRY=1 bend PROOF.bend            # ALL PROOFS CHECK
BEND_NO_TELEMETRY=1 bend PROOF.bend --verdict  # needs Lean v4.34.0; not run yet
```

## Day 0, 2026-11-11

Machine: a shared 12-core AMD EPYC virtual machine, 47 GB, load 3 to 4. Kani 0.68.0, CBMC 6.11.0. Bend 2.0.40.

| Harness | Result | Bounds | Time |
|---|---|---|---|
| `table::a_table_pays_exactly_its_pool_less_the_rake` | SUCCESSFUL | 2 to 8 seats, every value | 211.8 s |
| `table::an_exact_division_is_always_accepted` | SUCCESSFUL | the same | 123.2 s |
| `table::a_division_that_does_not_add_up_is_always_refused` | SUCCESSFUL | the same | 131.6 s |
| `table::a_table_pays_exactly_its_pool_whatever_the_rakes_rounding` | SUCCESSFUL | the same, with division modelled | 147.4 s |
| `supply::supply_is_conserved_by_a_transfer` | No result: stopped at 10.6 GB | one treasury, one transfer, any amounts | over 23 min of CBMC |
| `supply::supply_is_conserved_by_an_empty_block` | No result: stopped at 9.1 GB | the smallest chain, no items | over 17 min of CBMC |
| Bend: `succ_add`, `transfer_conserves` | ALL PROOFS CHECK | two accounts, unbounded naturals, no `--verdict` | 0.33 s |

The last line of the first harness's output:

```
VERIFICATION:- SUCCESSFUL
Verification Time: 211.7959s
```

## What was learned about the tool

1. **A compiler crash.** Kani 0.68.0 panics with `TryFromIntError(PosOverflow)` at `kani-compiler/src/codegen_cprover_gotoc/codegen/rvalue.rs:1009` when an enum that carries a `u128` is the value, or inside the value, of a `BTreeMap` that is inserted into. Ten lines reproduce it:

   ```rust
   #[derive(Clone, Copy, Default)]
   pub enum R { #[default] Hold, Swap, SwapAt(u128) }
   #[derive(Clone, Default)]
   pub struct A { pub mine: u128, pub r: R }
   #[kani::proof]
   #[kani::unwind(4)]
   fn p() { let mut m: BTreeMap<u8, A> = BTreeMap::new(); m.insert(1, A::default()); assert!(m.len() == 1); }
   ```

   The same with `r: bool`, or with `Option<[u8; 32]>`, verifies. The kernel's one such enum was changed. Not yet reported to the project: this lane publishes nothing.
2. **128-bit division does not finish.** A harness that asserted `burned == pool / 100` and `places == pool / 200` against `divide_pool` was stopped after ten minutes of solving. Keep division out of what is asserted: prove the rule for any value the ratio could take (`model.rs`), and prove the ratio itself separately.
3. **`apply` over the standard library's maps does not finish**, even on the smallest state. See the two rows above. Day 1 of the plan replaces the map with a sorted vector behind `cfg(kani)`.
4. **Loops in comparisons count.** A derived `Ord` on a 32-byte key is a 32-step loop the checker unwinds at every comparison. `AccountId` now compares as two 128-bit halves.
5. **Each harness takes two to four minutes for what is, by hand, a few lines of algebra.** Where the time goes was not measured. It is fast enough to run on every change and too slow to iterate on carelessly.
