# Upgrades without a regenesis

> Upgrade design and prototype notes. The activation machinery described here comes from a separate development line. The published workspace uses the original snapshot format. The V3 economy supersedes earlier launch-policy entries.

Status: the code is on `feat/chain-upgrade-path`. It does nothing on the chain that runs today and
takes effect at the next genesis, the same reset `chain-genesis-real-keys` needs (D-419). That
reset is meant to be the last.

**The live chain and this code.** A validator built from this branch cannot join today's chain:
its chain id is computed differently, its globals leaf has new tail fields, and its snapshots carry
a new header. It runs only from a new genesis. Do not deploy a validator build of main that contains
this branch to today's validators; deploy it only at the coordinated reset. Clients and the indexer
built from it still read today's chain: they take the chain id from the served anchor, and they read
`kg` by prefix, which is unchanged.

## 1. What the chain id hashes

`Genesis::chain_id` (`node/src/exec.rs`) hashes only what genesis fixes for the life of the
chain:

```text
keccak256("draupnir/chain/v2" || name || frozen_hash(params)
          || treasury || faucet_operator || bots[] || fleet[] || genesis_ms
          || operators (identity key, account, host, country, gateway)
          || term-0 key-ceremony output || bootstrap_ms)
```

`frozen_hash` is the hash of `describe::frozen`, the economics §10.6 freezes from the first block:
the supply split, the cap, the epoch pool, halvings and the frozen rake.

Before this lane the id also hashed `describe::rules_hash`. That covers the table rules, node rules,
wallet rules, game catalogue, casino engine commit and `games::ENGINE_SOURCE_HASH`, so any edit to a
game engine made a new chain. These items are now versioned by `rules_version` in state instead.
The test
`the_chain_id_names_what_genesis_fixes_and_ignores_what_a_rules_version_may_change`
(`node/tests/durable.rs`) checks both directions.

`Call::Enter` still pins `config.rules_hash`, the hash of the rules the table runs. That is a
buy-in's promise, not the chain's identity.

## 2. Where the current parameters live

| What | Where | How it changes |
|---|---|---|
| Name, operators, term-0 key, project keys, frozen economics | genesis, hashed into the id | regenesis only |
| `schema_version`, `rules_version`, `pending_upgrade` (at the tail of the globals leaf `kg`) | state, in `kg` | by a notice, at a height (section 3) |
| Notice-governed parameters (grants a day, daily lights, bot budget, rake split, credit keep, boost) | state | `Call::Notice`, after 7 or 30 days |
| `investors_vested_total`, `team_vested_total` | state, in `kg` | `vest_lockstep` each final epoch (section 6) |
| `upgrade_lead_blocks` and other genesis-time `Params` | the genesis `Params` | regenesis, or a rules version that moves the value into state |
| Table, node and wallet rules, catalogue, engines | the binary, selected by `rules_version` | a new rules version |

Every new field in `kg`, and every new leaf, goes through the shared codec `mine_node::kcodec`
(read by `services/chain-indexer`) and is pinned by `node/tests/leaves.rs` and
`node/tests/kcodec_uniqueness.rs`.

## 3. How a rules version activates

1. **Notice.** A seated operator sends
   `Call::Notice { change: RulesUpgrade { rules_version, height }, epoch }` (tag 6). In Home and
   Spread one operator may send it; from SharedKey on, notices need a vote, as all notices do. The
   kernel accepts it only if:
   - `rules_version == active + 1`, so that no notice can name a version that no binary will ever
     know;
   - `height >= current height + upgrade_lead_blocks` (3,024,000 blocks, about seven days at
     200 ms);
   - no other upgrade is waiting.

   It then writes `pending_upgrade` and reports `UpgradeScheduled`. A notice naming the version
   already active cancels the waiting upgrade (`UpgradeCancelled`). That is the way back from a bad
   schedule.
2. **Rollout, while height < H.** Operators install a binary that knows the new version. Old and
   new binaries must give identical results for every block below H. The new binary keeps the old
   version's handlers, `rules_hash` and leaf layout and dispatches on `rules_version`.
   `step_with_max_version` (`kernel/src/apply.rs`) holds that dispatch.
3. **Switch, at height H.** `apply` sets `rules_version`, sets `schema_version` from
   `RULES_SCHEMAS` (`kernel/src/state.rs`), clears `pending_upgrade`, reports
   `RulesActivated`, and runs the block under the new version. The switch depends only on state and
   height: never on the clock, the peers or a flag.
4. **An old binary stops at H − 1.** When a validator finalizes H − 1 and its
   `MAX_SUPPORTED_RULES_VERSION` is below the waiting version:
   - `App` writes a snapshot at H − 1, logs the version it needs, and stops proposing and voting.
     `validator::run` then exits.
   - `apply` itself refuses block H whole, with `UnsupportedRulesVersion`.
   - Restarting the old binary stops again during recovery. The new binary resumes from the
     snapshot at H − 1.

## 4. How a schema-N snapshot is read by a schema N+1 binary

A snapshot starts `DRPSNAP2 || schema_version: u32 || rules_version: u32`, followed by the block,
the certificate and the state, as before (`node/src/snapshot.rs`).

- A snapshot whose schema or rules version is newer than the binary is refused (`NewerSchema`,
  `UnsupportedRulesVersion`). The versions in the header must match those in the state's `kg`.
- The leaf layout is part of the state root, so a state keeps its schema until its rules version
  activates. A schema N+1 binary must therefore still read and write layout N below H. The two
  versions sit at the tail of `kg`, after every field today's readers know, so the prefix readers
  (`read_market`, `read_ladder`, the indexer's `decode_globals`) read old and new leaves alike. A
  new schema appends its fields after them, and the full reader `read_globals` picks the layout of
  that tail from `schema_version`.
- At H the new rules version rewrites what changes: it adds the field with its default, or builds
  the new leaf. That is the in-consensus migration.
- `snapshot::MIGRATIONS`, keyed by source schema, turns the bytes of an older snapshot into what
  the current decoder reads. It is empty today. The hooks must not change the root: the result is
  checked against the certified `state_root` like any snapshot.
  `a_v1_snapshot_loads_under_a_fake_v2_schema_with_one_added_defaulted_field` shows a v1 snapshot
  migrated by a hook and read under a fake v2 with one defaulted field, with the root intact.

## 5. What still needs a regenesis

1. A new network name, a new set of genesis operators, or a new term-0 key ceremony. After genesis
   the key moves by handoff, which needs no regenesis.
2. Any change to `describe::frozen`: the supply split, the cap, the epoch pool, halvings, or the
   frozen 2% rake with 1% burned. Adding a field to `frozen()` also changes the id: add one only at
   a regenesis.
3. A new treasury, faucet operator, bot or fleet key as the genesis names them. To rotate one
   without a reset, a rules version must first move the key from `Params` into state.
4. A change to the consensus primitives: block digest, signature schemes, the Merkle tree, or the
   snapshot envelope's magic.
5. Kernel arithmetic that cannot be gated on height, meaning a change that must apply to blocks
   already final. A height-gated change does not need a reset.

**A guard this gives up (open).** The old chain id caught drift in the compiled rules: a binary
with other defaults was another chain. Now such a binary joins and forks at the first block where
the rules differ, and the root check catches it only then. Genesis `Params` are still built from
`Params::settled` in code, so a changed default reaches every new binary. The candidate guard, not
built: a committed table of `rules_hash` per rules version, with a test that the binary's
`describe::rules_hash` for `MAX_SUPPORTED_RULES_VERSION` matches it, so that a rules edit without a
version bump fails CI.

These need no reset: MEME on the chain, RAKE real stakes, DeFi primitives (ODDS), new calls and
inputs gated on `rules_version`, new leaves and fields with a schema row, changes to notice
parameters, edits to game engines (as a new rules version), and changes to vesting payout instructions.

### 5.1 MINE V2 parameter classification (D-469 and D-486; `docs/economy/MINE-ECONOMY-V2.md` §7)

| Parameter / Rule | Value | Fixed at Genesis / Change / H3 Upgrade | Where |
|---|---|---|---|
| `epoch_pool`, `halving_epochs` | `1,250 MINE`, `60,000` (up to `62.5 MINE/min`, halving every 833.3 days) | **Genesis** (frozen in `describe::frozen` / chain id) | `params.rs`, `describe.rs` |
| `full_crowd` | `36,000` accounts (`minute_pool / max(n, full_crowd)`) | **Genesis** (frozen in `describe::frozen`) | `params.rs`, `mining.rs`, `describe.rs` |
| `fee_burn_bps` | `5,000` bps. Burns 50% of the ART pool fee and the NDF trade fee at settlement, and 50% of distributable EDGE and business holder earnings at close. | **Genesis** (frozen in `describe::frozen`) | `params.rs`, `house.rs`, `biz.rs`, `forward.rs` |
| `treasury_shares.held_back` / builders' remainder | `4,300` bps / `1,000` bps (10% liquid to builders) | **Genesis** (frozen in `describe::frozen`) | `params.rs`, `describe.rs` |
| `house.tier2_from`, `house.tier3_from` | `40,000,000 MINE`, `80,000,000 MINE` | **Genesis** (genesis `Params`) | `params.rs` |
| `faucet_reserve`, `faucet_opens_at`, `tables_open_at` | `21,600 MINE`, `200 MINE`, `250 MINE` | **Genesis** (`faucetReserve` frozen in `describe::frozen`) | `params.rs`, `state.rs`, `describe.rs` |
| `first_grant`, `daily_light`, `tiers` | `1 MINE`, `0.1 MINE`, `[0.1, 1, 10, 100] MINE` | **Genesis** (moves down by ladder formula thereafter) | `params.rs`, `day.rs` |
| `min_new_account`, `allowance_step` | `0.1 MINE`, `3 MINE` | **Genesis** (genesis `Params`) | `params.rs` |
| `receipts_non_transferable` | `true`. All supported spot pairs use book holder units, so `SpotCreatePool` refuses them. Business manifests must set `transferable: false`. | **Genesis** (frozen in `describe::frozen`) | `params.rs`, `spot.rs`, `biz.rs`, `perp.rs`, `house.rs` |
| Mining piece (`piece_squarings`) | `1,000,000` squarings target (real-phone measurement) | **Genesis** (owned by `sybil-hardening-mine-and-grant`) | `mining`, `NodeRules` |
| `bots_daily_budget`, `first_grants_a_day`, `daily_lights_a_day`, `credit_keep_ppb`, `boost_extra_bps`, unburned rake split | `1,800 MINE`, `500`, `2,200`, `998,102,795`, `10,000`, `50/50` | **Change** (`Call::Notice`, 7- or 30-day delay, no upgrade needed) | `input.rs`, `apply.rs` |
| Investor and team release | Each group releases `floor(allocation × supply.mined / mined_cap)` cumulatively as mining finalizes (D-486). | **Genesis** for the release formula and allocation. **Genesis integration (D-487)** for multisig beneficiary routing. | `mining.rs`, `state.rs`, `invariants.rs` |
| Receipt fading (`credit_keep_ppb` applied to EDGE/PERP/MYTH/RAKE units) | `998,102,795` ppb/day (half every 365 days). The notice-governed rate is published as `creditKeepPpb`. | **H3 Upgrade** | `house.rs`, `biz.rs` |
| Bound grant winnings graduation | Bound until verified mining/play graduation | **H3 Upgrade / Genesis** (owned by `sybil-hardening-mine-and-grant`) | `tables.rs`, `sybil.rs` |

### 5.2 D-495 final genesis

D-495 replaces the V2 genesis economy above. See the proposed [V3 allocations and rules](../economy/MINE-EMISSION-V3.md) and [MINE token standard](../economy/MINE-TOKEN-STANDARD.md).

| Rule | Activation and compatibility |
|---|---|
| Supply split, mining and faucet budgets, grant terms | Commit these values to the fresh genesis identity. Earlier networks replay with their own parameters. |
| No fee burn and 50/50 staking split | Freeze the genesis fee policy and commit the fee source mapping. The genesis state starts with empty fee queues and claim balances. |
| Vote escrow | Record token, principal, expiry or auto-extend, epoch weights and claim state in consensus leaves. A future upgrade needs versioned serialization and a deterministic state transition. |
| Issuance-linked release | Initialize cumulative public payout and release counters. Exclude prepaid faucet reserve from public payouts until credited to recipients. |
| Gateway and indexer | Publish stake and fee views from finalized state. Keep historical burn events available for earlier networks. |

## 6. Vesting and beneficiary payouts

Use a fresh genesis for D-486. The globals encoding drops the temporary D-469 burn snapshot field.

`vest_lockstep` (`kernel/src/mining.rs`) used to read "already vested" from the balance of
`InvestorsVested` and `TeamVested`. Any payout out of those accounts would then have been vested a
second time. Now:

- `investors_vested_total` and `team_vested_total` are cumulative counters in state. Each epoch
  vests `floor(total × mined / mined_cap) − counter`, and the counter grows by that amount.
  Only finalized public mining increases the release ceilings, starting with the first finalized epoch.
- `check_state` asserts, on every block:
  - `counter == floor(total × mined / mined_cap)`;
  - `locked + counter ≤ total`. No kernel path debits a locked account; test scripts fund from
    them;
  - `vested balance ≤ counter`.

  A withdrawal lowers the balance and never the counter.
- `lockstep_vesting_tracks_cumulative_counter_and_never_revests_withdrawn_mine`
  (`kernel/tests/rules_supply.rs`) withdraws from both vested accounts and shows that the
  next epoch vests only the curve's delta.

The stand-alone economy branch credits the vested rule accounts. D-487 assigns native
multisig beneficiaries and routing at final genesis to the custody lane. Moving released
MINE into custody must leave the cumulative counters intact. The genesis rehearsal checks
the combined economy and custody rules.
