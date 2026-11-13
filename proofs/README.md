# Proofs of the money kernel

The harnesses of the proof trial that `docs/build/PROOF-TRIAL.md` defines. That document has the statements, the choice of tool and the plan; this file says how to run what exists and what each run showed. It is updated at the end of every day of the trial.

## What is here

| Path | What |
|---|---|
| `src/table.rs` | Invariant 7, the table pool, on `mine_kernel::rules::divide` and `divide_pool`. Four harnesses, all proven |
| `src/supply.rs` | Invariant 1, supply, on `mine_kernel::apply_in_place`. Twelve harnesses: a block with no item, which is proven; the store alone, which is proven; ten blocks with one item each, none proven. Two of the ten are the keys lane's: a session key's transfer, and an authorisation or revocation of one (`docs/build/KEYS.md`) |
| `src/forward.rs` | The forward (`docs/build/FORWARD-BUILD.md`): a share is never paid more than the MINE of its set, at any settlement price and whatever the division rounds to. Two harnesses, both proven (2026-11-13, Kani 0.68.0: 26.9 s and 837.6 s). What they cannot state, and why, is at the head of the file |
| `src/model.rs` | What the harnesses assume in place of 128-bit division, and why |
| `src/pool.rs` | Empty: the batch's quote is next |
| `bend/LAWS.bend`, `bend/PROOF.bend` | The smallest form of invariant 1 in Bend 2: a transfer conserves supply. Proven |
| `SURVEY.md` | The survey of tools behind the choice, with every source |

The harnesses call the kernel's own functions through its public interface. One thing differs from what validators compile: under `cfg(kani)` the kernel's state sits on a fixed array of four slots and not on the standard library's B-tree, behind the same interface (`mine_kernel::store`), and the record of what a block changed is left out. `docs/build/PROOF-TRIAL.md`, section 8, says why.

## Running them

Kani, once: `cargo install --locked kani-verifier && cargo kani setup`. It puts its own compiler and CBMC under `~/.kani` (about 2 GB with its toolchain).

```bash
cd chain/proofs
cargo kani -Z stubbing --harness a_table_pays_exactly_its_pool_less_the_rake
cargo kani -Z stubbing        # all of them; the eight in supply.rs that carry an item do not finish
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

## The second run, 2026-11-12

Machine: a 12-core AMD EPYC virtual machine, 47 GB, idle but for the runs. Kani 0.68.0, CBMC 6.11.0. The kernel is the one after decisions 49 to 71, with its state behind `mine_kernel::store`.

| Harness | Result | Bounds | Time |
|---|---|---|---|
| `supply::supply_is_conserved_by_an_empty_block` | SUCCESSFUL | The smallest chain, the treasury holding any amount, a block with no item at the first block's time; `mul_div` modelled; loops unwound to 11; the fixed store | 53.9 s, 1.1 GB |
| `supply::two_accounts_in_the_store_sum_to_what_they_hold` | SUCCESSFUL | Two accounts, the fixed store | 3.4 s, 0.28 GB |
| The same over a sorted vector of entries | Killed by the machine at 47 GB | | 2 min 48 s |
| `table::a_table_pays_exactly_its_pool_less_the_rake` | SUCCESSFUL | 2 to 8 seats, every value | 165.1 s |
| `table::an_exact_division_is_always_accepted` | SUCCESSFUL | the same | 105.7 s |
| `table::a_division_that_does_not_add_up_is_always_refused` | SUCCESSFUL | the same | 107.8 s |
| `table::a_table_pays_exactly_its_pool_whatever_the_rakes_rounding` | SUCCESSFUL | the same, with division modelled | 124.5 s |
| `supply::supply_is_conserved_by_a_transfer` | Not finished: stopped by its limit after 14 minutes, at 4.4 GB, still in symbolic execution | the smallest chain, any balance, any amount, to an account that does not exist | |
| The other seven harnesses of `supply.rs` | Not run | | |

The last lines of the first:

```
VERIFICATION:- SUCCESSFUL
Verification Time: 53.868782s
```

## The keys lane, 2026-11-12

The kernel's state gained the session keys' rings (`State::keys`). On a machine at load 8:

| Harness | Result | Bounds | Time |
|---|---|---|---|
| `supply::supply_is_conserved_by_an_empty_block` | SUCCESSFUL | As in the second run, on the state with the rings | 129.2 s |
| `supply::supply_is_conserved_by_authorising_and_revoking_a_session_key` | Not finished: stopped by its limit after 9 minutes | One holder with one session key on any terms; an authorisation of any key on any terms or a revocation, signed by the account's key or by the session key | |
| `supply::supply_is_conserved_by_a_session_keys_transfer` | Not run | One holder with one session key on any terms and counts; a transfer of any amount | |

The compiler crash of item 1 below was met again: the cost of a session key's transaction was first an enum with a 128-bit amount in two of its variants, returned inside a `Result`, and no map was involved. The amount now sits beside the kind (`keys::Cost`). So the rule is wider than item 1 states it: keep 128-bit numbers out of enums the rules pass around.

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
6. **A vector of large entries is as bad as the B-tree, later.** The checker gets through a sorted `Vec` of accounts in seconds of symbolic execution and then runs out of memory turning it into a formula: growing a vector and inserting into it move memory, which is modelled byte by byte. Two accounts cost 47 GB. A fixed array whose entries move by assignment costs 0.3 GB and three seconds.
7. **Reading a block's item costs more than the rules it triggers.** With no item, `apply_in_place` is checked in 54 seconds. With one transfer, with every value in it fixed, symbolic execution did not end in seven minutes, and the log shows loops being unwound in rules the block cannot reach. Passing the items as a slice did not help and slowed the empty block.
8. **Use `kani::unwind` no lower than the longest fixed loop.** `total_mine` walks the nine rule-bound accounts: at a bound of 6 every harness that calls it fails an unwinding assertion and proves nothing.
