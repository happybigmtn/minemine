//! `apply_tracked` names the leaves a block changed, and they are exactly the leaves that differ
//! (`docs/build/NODE.md`, section 4: the node rehashes these and walks nothing).

use std::collections::BTreeSet;

use mine_kernel::store::Map;
use mine_kernel::testkit::{block, quick_params, Script};
use mine_kernel::{apply, apply_tracked, Effect, Key, State};

/// The keys at which two maps differ, found by walking both: the slow way the node used.
fn differing<K: Ord + Clone, V: Clone + PartialEq>(
    before: &Map<K, V>,
    after: &Map<K, V>,
    name: impl Fn(K) -> Key,
    into: &mut BTreeSet<Key>,
) {
    for (key, value) in before {
        if after.get(key) != Some(value) {
            into.insert(name(key.clone()));
        }
    }
    for (key, _) in after {
        if !before.contains_key(key) {
            into.insert(name(key.clone()));
        }
    }
}

/// Every leaf at which two states differ.
fn leaves_that_differ(before: &State, after: &State) -> BTreeSet<Key> {
    let mut keys = BTreeSet::new();
    differing(&before.accounts, &after.accounts, Key::Account, &mut keys);
    differing(&before.custody, &after.custody, Key::Custody, &mut keys);
    differing(
        &before.shares,
        &after.shares,
        |(epoch, id)| Key::Share(epoch, id),
        &mut keys,
    );
    differing(
        &before.holds,
        &after.holds,
        |(lobby, id)| Key::Hold(lobby, id),
        &mut keys,
    );
    differing(&before.tables, &after.tables, Key::Table, &mut keys);
    differing(&before.sessions, &after.sessions, Key::Session, &mut keys);
    differing(&before.keys, &after.keys, Key::Keys, &mut keys);
    differing(&before.stakes, &after.stakes, Key::Stake, &mut keys);
    differing(&before.waiting, &after.waiting, Key::Waiting, &mut keys);
    differing(
        &before.revenue.played_today,
        &after.revenue.played_today,
        Key::PlayedToday,
        &mut keys,
    );
    differing(
        &before.revenue.played_closed,
        &after.revenue.played_closed,
        Key::PlayedClosed,
        &mut keys,
    );
    differing(
        &before.positions,
        &after.positions,
        Key::Position,
        &mut keys,
    );
    differing(&before.settled, &after.settled, Key::Settled, &mut keys);
    differing(
        &before.fwd_queue,
        &after.fwd_queue,
        Key::FwdQueue,
        &mut keys,
    );
    differing(
        &before.fwd_obligations,
        &after.fwd_obligations,
        Key::FwdObligation,
        &mut keys,
    );
    // The forward and the rewards not yet paid are one leaf of their own.
    if (&before.forward, before.rewards) != (&after.forward, after.rewards) {
        keys.insert(Key::Forward);
    }
    // The house bank is a leaf of its own, and each entry of its keyed collections one.
    if before.house != after.house {
        keys.insert(Key::HouseBank);
    }
    differing(
        &before.house_rounds,
        &after.house_rounds,
        Key::HouseRound,
        &mut keys,
    );
    differing(
        &before.house_shared,
        &after.house_shared,
        Key::HouseShared,
        &mut keys,
    );
    differing(
        &before.house_queue,
        &after.house_queue,
        Key::HouseQueue,
        &mut keys,
    );
    differing(
        &before.house_tables,
        &after.house_tables,
        Key::HouseTable,
        &mut keys,
    );
    differing(
        &before.house_edge,
        &after.house_edge,
        Key::HouseEdge,
        &mut keys,
    );
    differing(
        &before.house_pending,
        &after.house_pending,
        Key::HousePending,
        &mut keys,
    );
    differing(
        &before.house_closes,
        &after.house_closes,
        Key::HouseClose,
        &mut keys,
    );
    differing(
        &before.house_pools,
        &after.house_pools,
        Key::HousePool,
        &mut keys,
    );
    differing(
        &before.house_days,
        &after.house_days,
        Key::HouseDay,
        &mut keys,
    );
    if before.hearth != after.hearth {
        keys.insert(Key::Hearth);
    }
    differing(&before.biz_pools, &after.biz_pools, Key::BizPool, &mut keys);
    differing(
        &before.biz_obligations,
        &after.biz_obligations,
        |(b, n)| Key::BizObligation(b, n),
        &mut keys,
    );
    differing(
        &before.biz_queue,
        &after.biz_queue,
        |(b, n)| Key::BizQueue(b, n),
        &mut keys,
    );
    differing(
        &before.biz_claims,
        &after.biz_claims,
        |(b, n)| Key::BizClaim(b, n),
        &mut keys,
    );
    differing(
        &before.biz_accounts,
        &after.biz_accounts,
        |(b, id)| Key::BizAccount(b, id),
        &mut keys,
    );
    differing(
        &before.biz_pending,
        &after.biz_pending,
        |(b, p)| Key::BizPending(b, p),
        &mut keys,
    );
    differing(
        &before.biz_closes,
        &after.biz_closes,
        |(b, p)| Key::BizClose(b, p),
        &mut keys,
    );
    differing(
        &before.biz_products,
        &after.biz_products,
        |(b, p)| Key::BizProduct(b, p),
        &mut keys,
    );
    differing(
        &before.biz_exposure,
        &after.biz_exposure,
        |(b, p)| Key::BizExposure(b, p),
        &mut keys,
    );
    differing(
        &before.biz_payables,
        &after.biz_payables,
        |(b, y)| Key::BizPayable(b, y),
        &mut keys,
    );
    differing(
        &before.biz_receipts,
        &after.biz_receipts,
        Key::BizReceipt,
        &mut keys,
    );
    differing(
        &before.biz_windows,
        &after.biz_windows,
        |(b, p, w)| Key::BizWindow(b, p, w),
        &mut keys,
    );
    differing(
        &before.perp_markets,
        &after.perp_markets,
        Key::PerpMarket,
        &mut keys,
    );
    differing(
        &before.perp_positions,
        &after.perp_positions,
        |(b, n)| Key::PerpPosition(b, n),
        &mut keys,
    );
    differing(
        &before.perp_open,
        &after.perp_open,
        |(m, c, sb, bound, n)| Key::PerpOpen(m, c, sb, bound, n),
        &mut keys,
    );
    differing(
        &before.biz_matches,
        &after.biz_matches,
        |(b, p, m)| Key::BizMatch(b, p, m),
        &mut keys,
    );
    differing(
        &before.meme_markets,
        &after.meme_markets,
        |_| Key::MemeMarket,
        &mut keys,
    );
    differing(
        &before.meme_holders,
        &after.meme_holders,
        Key::MemeHolder,
        &mut keys,
    );
    differing(
        &before.meme_auctions,
        &after.meme_auctions,
        Key::MemeAuction,
        &mut keys,
    );
    differing(
        &before.meme_tickers,
        &after.meme_tickers,
        Key::MemeTicker,
        &mut keys,
    );
    differing(
        &before.meme_ticker_holders,
        &after.meme_ticker_holders,
        |(t, id)| Key::MemeTickerHolder(t, id),
        &mut keys,
    );
    differing(
        &before.art_releases,
        &after.art_releases,
        Key::ArtRelease,
        &mut keys,
    );
    differing(
        &before.art_tokens,
        &after.art_tokens,
        |(r, s)| Key::ArtToken(r, s),
        &mut keys,
    );
    differing(
        &before.art_release_scripts,
        &after.art_release_scripts,
        Key::ArtReleaseScript,
        &mut keys,
    );
    differing(
        &before.art_release_script_chunks,
        &after.art_release_script_chunks,
        |(r, idx)| Key::ArtReleaseScriptChunk(r, idx),
        &mut keys,
    );
    differing(
        &before.art_dependencies,
        &after.art_dependencies,
        Key::ArtDependency,
        &mut keys,
    );
    differing(
        &before.art_dep_chunks,
        &after.art_dep_chunks,
        |(d, idx)| Key::ArtDependencyChunk(d, idx),
        &mut keys,
    );
    differing(
        &before.spot_pools,
        &after.spot_pools,
        Key::SpotPool,
        &mut keys,
    );
    differing(
        &before.spot_lp,
        &after.spot_lp,
        |(a, id)| Key::SpotLp(a, id),
        &mut keys,
    );
    differing(
        &before.spot_lp_rewards,
        &after.spot_lp_rewards,
        |(a, id)| Key::SpotLpReward(a, id),
        &mut keys,
    );
    differing(
        &before.spot_limits,
        &after.spot_limits,
        |(a, id)| Key::SpotLimit(a, id),
        &mut keys,
    );
    if before.mm_guard != after.mm_guard {
        keys.insert(Key::MmGuard);
    }
    differing(
        &before.external_balances,
        &after.external_balances,
        |(id, asset)| Key::ExternalBalance(id, asset),
        &mut keys,
    );
    if before.bridge != after.bridge {
        keys.insert(Key::Bridge);
    }
    differing(
        &before.validator_bonds,
        &after.validator_bonds,
        Key::ValidatorBond,
        &mut keys,
    );
    differing(
        &before.oracle_feeds,
        &after.oracle_feeds,
        Key::OracleFeed,
        &mut keys,
    );
    differing(
        &before.art_burn_bitmap,
        &after.art_burn_bitmap,
        |(r, w)| Key::ArtBurnBitmap(r, w),
        &mut keys,
    );
    differing(
        &before.loss_claim_nullifiers,
        &after.loss_claim_nullifiers,
        Key::LossClaimNullifier,
        &mut keys,
    );
    differing(&before.ve_pools, &after.ve_pools, Key::VePool, &mut keys);
    differing(
        &before.ve_locks,
        &after.ve_locks,
        |(t, id)| Key::VeLock(t, id),
        &mut keys,
    );
    differing(
        &before.ve_epoch_deltas,
        &after.ve_epoch_deltas,
        |(t, e)| Key::VeEpochDelta(t, e),
        &mut keys,
    );
    differing(
        &before.ve_epoch_snapshots,
        &after.ve_epoch_snapshots,
        |(t, e)| Key::VeEpochSnapshot(t, e),
        &mut keys,
    );
    if before.quoting_vault != after.quoting_vault {
        keys.insert(Key::QuotingVault);
    }
    differing(
        &before.vault_markets,
        &after.vault_markets,
        Key::VaultMarket,
        &mut keys,
    );
    differing(
        &before.fee_splits,
        &after.fee_splits,
        Key::FeeSplit,
        &mut keys,
    );
    differing(
        &before.spot_ladders,
        &after.spot_ladders,
        Key::SpotLadder,
        &mut keys,
    );
    differing(
        &before.spot_quotes,
        &after.spot_quotes,
        |(a, id)| Key::SpotQuote(a, id),
        &mut keys,
    );
    differing(
        &before.maker_scores,
        &after.maker_scores,
        Key::MakerScore,
        &mut keys,
    );
    if before.ndf_guard != after.ndf_guard {
        keys.insert(Key::NdfGuard);
    }
    differing(
        &before.odds_markets,
        &after.odds_markets,
        Key::OddsMarket,
        &mut keys,
    );
    differing(
        &before.odds_orders,
        &after.odds_orders,
        |(m, o)| Key::OddsOrder(m, o),
        &mut keys,
    );
    differing(
        &before.odds_positions,
        &after.odds_positions,
        |(m, id)| Key::OddsPosition(m, id),
        &mut keys,
    );
    differing(
        &before.odds_seasons,
        &after.odds_seasons,
        Key::OddsSeason,
        &mut keys,
    );
    // Everything not kept by key: the two states with their keyed collections made equal.
    let mut rest = after.clone();
    rest.accounts = before.accounts.clone();
    rest.custody = before.custody.clone();
    rest.shares = before.shares.clone();
    rest.holds = before.holds.clone();
    rest.tables = before.tables.clone();
    rest.sessions = before.sessions.clone();
    rest.stakes = before.stakes.clone();
    rest.waiting = before.waiting.clone();
    rest.revenue.played_today = before.revenue.played_today.clone();
    rest.revenue.played_closed = before.revenue.played_closed.clone();
    rest.positions = before.positions.clone();
    rest.settled = before.settled.clone();
    rest.fwd_queue = before.fwd_queue.clone();
    rest.fwd_obligations = before.fwd_obligations.clone();
    rest.forward = before.forward.clone();
    rest.rewards = before.rewards;
    rest.house = before.house;
    rest.house_rounds = before.house_rounds.clone();
    rest.house_shared = before.house_shared.clone();
    rest.house_queue = before.house_queue.clone();
    rest.house_tables = before.house_tables.clone();
    rest.house_edge = before.house_edge.clone();
    rest.house_pending = before.house_pending.clone();
    rest.house_closes = before.house_closes.clone();
    rest.house_pools = before.house_pools.clone();
    rest.house_days = before.house_days.clone();
    rest.hearth = before.hearth;
    rest.biz_pools = before.biz_pools.clone();
    rest.biz_obligations = before.biz_obligations.clone();
    rest.biz_queue = before.biz_queue.clone();
    rest.biz_claims = before.biz_claims.clone();
    rest.biz_accounts = before.biz_accounts.clone();
    rest.biz_pending = before.biz_pending.clone();
    rest.biz_closes = before.biz_closes.clone();
    rest.biz_products = before.biz_products.clone();
    rest.biz_exposure = before.biz_exposure.clone();
    rest.biz_payables = before.biz_payables.clone();
    rest.biz_receipts = before.biz_receipts.clone();
    rest.biz_windows = before.biz_windows.clone();
    rest.perp_markets = before.perp_markets.clone();
    rest.perp_positions = before.perp_positions.clone();
    rest.perp_open = before.perp_open.clone();
    rest.biz_matches = before.biz_matches.clone();
    rest.meme_markets = before.meme_markets.clone();
    rest.meme_holders = before.meme_holders.clone();
    rest.meme_auctions = before.meme_auctions.clone();
    rest.meme_tickers = before.meme_tickers.clone();
    rest.meme_ticker_holders = before.meme_ticker_holders.clone();
    rest.art_releases = before.art_releases.clone();
    rest.art_tokens = before.art_tokens.clone();
    rest.art_release_scripts = before.art_release_scripts.clone();
    rest.art_release_script_chunks = before.art_release_script_chunks.clone();
    rest.art_dependencies = before.art_dependencies.clone();
    rest.art_dep_chunks = before.art_dep_chunks.clone();
    rest.spot_pools = before.spot_pools.clone();
    rest.spot_lp = before.spot_lp.clone();
    rest.spot_lp_rewards = before.spot_lp_rewards.clone();
    rest.spot_lp_maturities = before.spot_lp_maturities.clone();
    rest.spot_limits = before.spot_limits.clone();
    rest.mm_guard = before.mm_guard.clone();
    rest.external_balances = before.external_balances.clone();
    rest.bridge = before.bridge;
    rest.validator_bonds = before.validator_bonds.clone();
    rest.oracle_feeds = before.oracle_feeds.clone();
    rest.art_burn_bitmap = before.art_burn_bitmap.clone();
    rest.loss_claim_nullifiers = before.loss_claim_nullifiers.clone();
    rest.ve_pools = before.ve_pools.clone();
    rest.ve_locks = before.ve_locks.clone();
    rest.ve_epoch_deltas = before.ve_epoch_deltas.clone();
    rest.ve_epoch_snapshots = before.ve_epoch_snapshots.clone();
    rest.quoting_vault = before.quoting_vault;
    rest.vault_markets = before.vault_markets.clone();
    rest.fee_splits = before.fee_splits.clone();
    rest.spot_ladders = before.spot_ladders.clone();
    rest.spot_quotes = before.spot_quotes.clone();
    rest.maker_scores = before.maker_scores.clone();
    rest.ndf_guard = before.ndf_guard.clone();
    rest.odds_markets = before.odds_markets.clone();
    rest.odds_orders = before.odds_orders.clone();
    rest.odds_positions = before.odds_positions.clone();
    rest.odds_seasons = before.odds_seasons.clone();
    if rest != *before {
        keys.insert(Key::Globals);
    }
    keys
}

#[test]
fn the_changed_keys_of_a_block_are_exactly_the_leaves_that_differ() {
    let mut seed = 0x1357_9bdf_2468_ace0u64;
    let (mut blocks, mut leaves, mut most) = (0u64, 0u64, 0usize);
    let (mut touched_and_restored, mut refused_whole) = (0u64, 0u64);
    for _ in 0..40 {
        let data: Vec<u8> = (0..60_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        let mut state = State::genesis(quick_params()).unwrap();
        let mut g = Script::new(&data);
        while !g.done() {
            let inputs = block(&mut g, &state);
            let (expected, expected_effects) = apply(&state, &inputs);
            let mut after = state.clone();
            let (effects, changed) = apply_tracked(&mut after, &inputs);
            // The same block, the same state and effects, with or without the record.
            assert_eq!(after, expected);
            assert_eq!(effects, expected_effects);
            // In order, none twice.
            assert!(
                changed.windows(2).all(|pair| pair[0] < pair[1]),
                "{changed:?}"
            );
            let named: BTreeSet<Key> = changed.iter().copied().collect();
            let differ = leaves_that_differ(&state, &after);
            assert_eq!(
                named,
                differ,
                "at height {}: named and not different {:?}, different and not named {:?}",
                inputs.height,
                named.difference(&differ).collect::<Vec<_>>(),
                differ.difference(&named).collect::<Vec<_>>()
            );
            if matches!(effects.as_slice(), [Effect::BlockRefused(_)]) {
                assert!(changed.is_empty());
                refused_whole += 1;
            }
            // A table seated and paid in one block is made and removed: it is no leaf that changed.
            let paid_here = effects.iter().any(|e| {
                matches!(e, Effect::TablePaid { table, .. }
                    if !state.tables.contains_key(table) && !named.contains(&Key::Table(*table)))
            });
            touched_and_restored += paid_here as u64;
            blocks += 1;
            leaves += changed.len() as u64;
            most = most.max(changed.len());
            state = after;
        }
    }
    println!(
        "{blocks} blocks, {leaves} changed leaves, at most {most} in a block, \
         {touched_and_restored} blocks made and removed a table, {refused_whole} refused whole"
    );
    assert!(blocks > 20_000 && leaves > 3 * blocks && refused_whole > 100);
}

#[test]
fn a_block_names_the_accounts_of_a_transfer_and_the_globals_and_nothing_else() {
    use mine_kernel::testkit::{id, keys};
    use mine_kernel::{BlockInputs, Item, MinerShare, MiningClose, Params, Tx, TxBody, MINE};
    let mut p = Params::settled(keys(), 0);
    // Disable full_crowd so 50 miners credit the treasury > 1 MINE for the transfer check below.
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.treasury_equal_credit = true;
    p.loss_claim_mine = 0;
    p.season1_points_mine = 0;
    p.bots_genesis_mine = 0;
    p.treasury_genesis_mine = 0;
    p.investors_mine += 5_000_000 * MINE;
    p.spot_liquidity_mine = 10_000_000 * MINE;
    p.grad_treasury_mine -= p.spot_liquidity_mine;
    let mut state = State::genesis(p).unwrap();
    let mine = BlockInputs {
        height: 1,
        time_ms: 3 * 3_600_000,
        beacon: None,
        seed: [0; 32],
        items: vec![Item::Mining(MiningClose {
            epoch: 0,
            shares: (1..=50)
                .map(|n| MinerShare {
                    account: id(n),
                    minutes: 1,
                })
                .collect(),
        })],
    };
    let (_, changed) = apply_tracked(&mut state, &mine);
    // Fifty miners and the treasury's key, the globals, and the forward's leaf, whose first
    // contract's clock begins with the chain's first block.
    assert_eq!(changed.len(), 53);
    assert!(changed.contains(&Key::Forward));
    // The treasury sends one MINE to an account that exists: two accounts, and the globals.
    let send = BlockInputs {
        height: 2,
        time_ms: 3 * 3_600_000,
        beacon: None,
        seed: [0; 32],
        items: vec![Item::Tx(Tx {
            signer: id(100),
            nonce: 0,
            body: TxBody::Transfer {
                to: id(7),
                asset: mine_kernel::Asset::Mine,
                amount: MINE,
                tag: 0,
            },
        })],
    };
    let (effects, changed) = apply_tracked(&mut state, &send);
    assert_eq!(effects, vec![]);
    assert_eq!(
        changed,
        vec![Key::Account(id(7)), Key::Account(id(100)), Key::Globals]
    );
}
