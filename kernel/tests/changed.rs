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
        &before.spot_limits,
        &after.spot_limits,
        |(a, id)| Key::SpotLimit(a, id),
        &mut keys,
    );
    if before.mm_guard != after.mm_guard {
        keys.insert(Key::MmGuard);
    }
    // Everything not kept by key: the two states with their keyed collections made equal.
    let mut rest = after.clone();
    rest.accounts = before.accounts.clone();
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
    rest.art_releases = before.art_releases.clone();
    rest.art_tokens = before.art_tokens.clone();
    rest.art_release_scripts = before.art_release_scripts.clone();
    rest.art_release_script_chunks = before.art_release_script_chunks.clone();
    rest.art_dependencies = before.art_dependencies.clone();
    rest.art_dep_chunks = before.art_dep_chunks.clone();
    rest.spot_pools = before.spot_pools.clone();
    rest.spot_lp = before.spot_lp.clone();
    rest.spot_limits = before.spot_limits.clone();
    rest.mm_guard = before.mm_guard.clone();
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
    let mut state = State::genesis(Params::settled(keys(), 0)).unwrap();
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
