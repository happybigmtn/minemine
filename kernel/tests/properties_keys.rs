//! Session keys over long random sequences (`docs/build/KEYS.md`, "What is proven").
//!
//! The generator authorises, re-authorises and revokes session keys among everything else it
//! does, and signs about a third of the transactions of an account that has keys with one of
//! them. Every key always has the limit and the tip allowance `testkit::limit_of` and `tips_of`
//! give it, so the bound can be stated whatever the script does.
//!
//! Each generated block is applied one item a block, so that what an account's own record lost
//! in a block that carried one transaction of one session key is what that transaction took.

use std::collections::BTreeMap;

use mine_kernel::invariants::{check_block, issued_mine, total_mine};
use mine_kernel::testkit::{block, limit_of, quick_params, tips_of, Script};
use mine_kernel::{apply, AccountId, Amount, BlockInputs, Effect, Item, Params, State};
use proptest::collection::vec;
use proptest::prelude::*;

/// All the MINE in an account's own record: ordinary, a grant's, mined and provisional.
fn held(s: &State, account: &AccountId) -> Amount {
    s.accounts
        .get(account)
        .map_or(0, |a| a.mine + a.bound + a.mined + a.fresh)
}

/// What a run saw.
#[derive(Default, Debug)]
struct Seen {
    /// Transactions of session keys carried out.
    carried: u64,
    /// The most any key took in one of its days, in thousandths of its limit and its tips.
    worst: u128,
    /// A key that took more than its limit and its tips in a day.
    broken: Option<(AccountId, AccountId, u64, Amount, Amount)>,
    /// A block that changed the account's nonce or allowance for a session key's transaction.
    touched: Option<u64>,
    /// A block after which MINE in existence was not what was issued.
    unbalanced: Option<u64>,
}

fn run(params: Params, data: &[u8], most_blocks: usize) -> Seen {
    let mut state = State::genesis(params).expect("the generator's parameters are valid");
    let mut g = Script::new(data);
    let mut seen = Seen::default();
    // What each key of each account has taken out of the account in each of its days.
    let mut taken: BTreeMap<(AccountId, AccountId, u64), Amount> = BTreeMap::new();
    let mut blocks = 0;
    while !g.done() && blocks < most_blocks {
        let made = block(&mut g, &state);
        blocks += 1;
        let mut beacon = made.beacon;
        let mut items: Vec<Option<Item>> = made.items.into_iter().map(Some).collect();
        if items.is_empty() {
            items.push(None);
        }
        for item in items {
            let inputs = BlockInputs {
                height: state.height + 1,
                time_ms: made.time_ms.max(state.time_ms),
                beacon: beacon.take(),
                seed: [0; 32],
                items: item.into_iter().collect(),
            };
            let (next, effects) = apply(&state, &inputs);
            check_block(&state, &next, &effects)
                .unwrap_or_else(|breach| panic!("{breach:?} at {}", inputs.height));
            if total_mine(&next) != issued_mine(&next) {
                seen.unbalanced = Some(next.height);
            }
            if let [Item::Session { key, tx }] = inputs.items.as_slice() {
                let account = tx.signer;
                let refused = effects.iter().any(|e| matches!(e, Effect::Refused { .. }));
                if !refused {
                    seen.carried += 1;
                }
                // The account's own nonce is never a session key's to spend. (Its allowance is
                // one count for the account and its keys: `State::allowance_of`.)
                let lane = |s: &State| s.accounts.get(&account).map(|a| a.nonce);
                if lane(&state) != lane(&next) {
                    seen.touched = Some(next.height);
                }
                let lost = held(&state, &account).saturating_sub(held(&next, &account));
                if refused && lost > 0 {
                    seen.broken = Some((account, *key, next.key_day(), lost, 0));
                }
                let all = taken.entry((account, *key, next.key_day())).or_default();
                *all += lost;
                let most = limit_of(*key) + tips_of(*key);
                if *all > most {
                    seen.broken = Some((account, *key, next.key_day(), *all, most));
                }
                if most > 0 {
                    seen.worst = seen.worst.max(*all / (most / 1_000));
                }
            }
            // A key the account's own key has revoked, or that expired and was pushed out, is
            // gone, and its tally with it: if its authoriser adds it again, that is a new grant,
            // by the authoriser's own act, and begins its counts again.
            taken.retain(|(account, key, _), _| {
                next.keys
                    .get(account)
                    .is_some_and(|ring| ring.get(key).is_some())
            });
            state = next;
        }
    }
    seen
}

/// The generator's shortened parameters, with a session key's day and life lengthened to suit
/// one item a block: a day of 150 blocks, and keys that live for up to twenty of them.
fn params() -> Params {
    let mut p = quick_params();
    p.key_day_blocks = 150;
    p.key_life_blocks = 3_000;
    p
}

fn scripts(most: usize) -> impl Strategy<Value = Vec<u8>> {
    vec(any::<u8>(), 0..most)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, max_shrink_iters: 2_000, failure_persistence: None,
        ..ProptestConfig::default() })]

    /// Through any sequence of its own transactions, among anything else the chain does, a
    /// session key takes out of its account in one of its days no more than its limit and its
    /// tip allowance, for as long as it stays authorised; a transaction of its that is refused takes nothing; and none of them
    /// moves the account's own nonce or allowance.
    #[test]
    fn a_session_key_never_takes_more_in_a_day_than_its_limit_and_its_tips(data in scripts(60_000)) {
        let seen = run(params(), &data, 20_000);
        prop_assert!(seen.broken.is_none(), "{:?}", seen.broken);
        prop_assert!(seen.touched.is_none(), "{:?}", seen.touched);
    }

    /// Conservation holds with session keys present: after every block, MINE in existence is
    /// what was issued less what was burned (`check_block` holds the rest of invariant 1).
    #[test]
    fn supply_is_conserved_with_session_keys_signing(data in scripts(30_000)) {
        let seen = run(params(), &data, 20_000);
        prop_assert!(seen.unbalanced.is_none(), "{:?}", seen.unbalanced);
    }
}

/// The property above is only worth its name if scripts make session keys spend: over seeded
/// scripts, thousands of their transactions are carried out, and some key comes to within a
/// buy-in of everything it may take in a day.
#[test]
fn the_scripts_drive_session_keys_to_their_limits() {
    let mut seed = 0x51ed_270b_9f3a_11c7u64;
    let (mut carried, mut closest) = (0, 0u128);
    // 300 scripts: on the forward's chain the generator's swaps of Embers are refused, so each
    // script carries out a little less than it did.
    for _ in 0..300 {
        let data: Vec<u8> = (0..60_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        let seen = run(params(), &data, 20_000);
        assert!(seen.broken.is_none(), "{:?}", seen.broken);
        assert!(seen.touched.is_none() && seen.unbalanced.is_none());
        carried += seen.carried;
        closest = closest.max(seen.worst);
    }
    println!("carried {carried}, closest {closest} per mille of a day's limit and tips");
    assert!(carried > 3_000, "{carried}");
    assert!(closest >= 750, "{closest}");
}
