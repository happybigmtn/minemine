# Formal Verification & Real-Magnitude Coverage (`chain/kernel/fv`)

This directory contains **bounded Kani checks of 18 helper functions** (`manifest.json`, `PROOFS.md`, `check_manifest.py`, `run-kani.sh`). Do **not** describe the kernel as wholly or unboundedly formally proved: Kani proves only helper functions under explicit input bounds and `-Z stubbing` substitutions, while full-magnitude entry points (`1e22`–`1e26` wei) are tested without stubs in `chain/kernel/tests/properties_real_magnitude.rs`.

- **Last verified commit:** `55e281d0964a6d40f5076663a8d080808d852c31`
- **Tooling:** Kani `0.68.0` / CBMC `6.11.0`

## Bounded Helper Harnesses (18 Total, `-Z stubbing`)

| Harness | Covered Helper Functions | Input Bounds | Stubs (`-Z stubbing`) |
|---|---|---|---|
| `mine_debit_credit_conserves_supply_and_unchecked_bounds` | `ledger::debit_account`, `State::credit`, `spendable_unchecked` | `<= ALL_MINE / 4` | — |
| `fee_waterfall_d495_zero_burn_exact_conservation` | `FeeWaterfall::compute`, `split_staker_fees`, `FEE_BURN_BPS` | `<= ALL_MINE`, `vault <= 50%`, `rebate <= 90%` | `checked_mul_div` (`bps_model`) |
| `fee_router_d495_50_50_conservation_and_alternating_parity` | `fee_router::route_pools` | `fee <= ALL_MINE / 4`, `stream <= 1_008` | — |
| `treasury_credit_shares_exact_conservation_no_overflow` | `mining::split_treasury_shares`, `Params::settled` | `<= ALL_MINE` | `checked_mul_div` (`treasury`) |
| `loss_claim_bitset_injective_and_rejects_overflow_index` | `apply::loss_claim_slot` | Symbolic `u32` | `FixedMap::CAPACITY = 4` |
| `loss_claim_eligibility_and_vesting_isolation` | `apply::verify_loss_claim_eligibility`, `apply_loss_claim_accounting`, `staking::apply_ve_lock_allocation` | `<= 2^32`, `claim <= 2^48`, `idx < 2^31` | `checked_mul_div` (`u64`), `CAPACITY = 4` |
| `insider_vesting_lockstep_pro_rata_bound` | `mining::vest_amount` | `total, cap <= 31` | `checked_mul_div` (`u16`) |
| `art_curve_monotonicity_mint_burn_and_no_arb` | `art::price_at`, `quote_mint_one`, `quote_burn_one`, `fee_split`, `fp_pow` | `max_active in 2..=3`, `p_cap <= 64` | `checked_mul_div` (`art_curve`), `unwind(4)` |
| `art_listing_fixed_and_curve_plus_settlement_conservation` | `art::effective_ask_price`, `current_curve_sell_bid`, `fee_split` | `p_cap <= 64`, `supply <= 8`, `buyer <= 128` | `checked_mul_div` (`u16`) |
| `custody_quorum_distinct_owners_and_vote_lifecycle` | `custody::Quorum::{valid,bit,met}`, `apply_approval`, `apply_withdraw` | 5-signer quorum | `FixedMap::CAPACITY = 4`, `unwind(8)` |
| `custody_rotate_48h_delay_expiry_window_and_2pct_daily_cap` | `custody::required_delay`, `validate_proposal_expiry`, `check_day_limit` | `amounts <= 2^18` | `checked_mul_div` (`u32`), `unwind(4)` |
| `custody_guardian_pause_only_and_terminal_proposal_no_revival` | `custody::{check_slot_action_permitted,check_proposal_live}`, `apply::{check_bridge_active,bridge_burn_accounting}` | `burn <= ALL_MINE / 4` | — |
| `house_and_vault_settlement_ceiling_and_fifo_conservation` | `house::check_settlement_ceiling`, `Vault::{settle_stake_first,conserved}` | `<= 2^48` (`returned <= 2^50`) | `FixedMap::CAPACITY = 4`, `unwind(2)` |
| `table_pool_division_exact_conservation` | `rules::{divide_pool,divide,rake_of}` | `pool <= 2^18`, `dust <= 16`, 8 seats | `checked_mul_div` (`u32`), `unwind(10)` |
| `quoting_vault_liquidity_cap_and_pnl_accounting` | `quoting_vault::{check_market_deploy,deploy_market_mine,apply_market_return}` | `<= ALL_MINE / 4` | — |
| `spot_genesis_1pct_depth_and_2pct_implied_mcap` | `spot::spot_price`, `Params::spot_genesis_total_mine`, `SpotAsset::GENESIS_ALL` | `(MINIMUM_LIQUIDITY, 2^62]` | `checked_mul_div` (`u128`) |
| `spot_swap_k_monotonicity_and_fee_conservation` | `spot::{quote_swap,split_mine_fee}` | `reserves, amount <= 64` | `checked_mul_div` (`u16`) |
| `spot_lp_add_remove_conservation_min_liquidity_and_anti_jit_warmup` | `spot::{compute_add_liquidity,apply_add_liquidity_pool,apply_mature_lp,apply_lp_fee_reward,apply_claim_lp_rewards,apply_remove_liquidity}` | `reserves <= 2_048`, `fee_mine <= 18` | `checked_mul_div` (`spot_lp`), `isqrt_product` (`unreachable!()`) |

## What Is NOT Covered by Kani (and What Covers It)

- `checked_mul_div` (`11/18` harnesses) and `isqrt_product` (`1/18`) are stubbed out under `-Z stubbing`, and `FixedMap::CAPACITY` drops from production scale to `4`.
- End-to-end block/transaction execution (`step_v1`), real `1e22`–`1e26` wei magnitudes, multi-epoch Q96 `VePool` settlement, `spot::clear` batch auctions, `tables::settle`, 128-era halving emission, D-432 faucet refills, and cryptographic hashing are outside CBMC scope.
- `chain/kernel/tests/properties_real_magnitude.rs` tests these real unstubbed entry points directly at `1e22`–`1e26` wei under `Params::settled` (and directly caught/fixed `mul_shift96_ceil_u128` in `staking::settle_epoch`).
- `python3 chain/kernel/fv/check_manifest.py` is enforced as a required gate in `.orc/repo.toml`.
