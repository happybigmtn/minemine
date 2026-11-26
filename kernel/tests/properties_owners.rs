//! Owners over long random sequences (`docs/build/WALLET.md`, "What is proven").
//!
//! The generator adds and removes owners, cancels waiting changes, asks for session keys at
//! once and after the wait, and signs through owners' proofs: the owner an account is named
//! by, added plain keys and passkeys, and owners that are not the account's at all. One
//! ordinary account is named by a passkey.
//!
//! Each generated block is applied one item a block, so that what changed in a block is what
//! its one item did.

use std::collections::BTreeSet;

use mine_kernel::invariants::{check_block, issued_mine, total_mine};
use mine_kernel::testkit::{block, home_of, named, quick_params, Script};
// (`strongest_ends_alone` plays a script whole, with `testkit::play`.)
use mine_kernel::{
    apply, AccountId, BlockInputs, Effect, Item, Owner, Params, Refusal, State, TxBody,
};
use proptest::collection::vec;
use proptest::prelude::*;

/// Who owns an account in the block at `height`: its written owners, or the one it is named by.
fn owners(s: &State, account: &AccountId, height: u64) -> Vec<Owner> {
    s.owner_set(account)
        .map_or_else(|| vec![named(*account)], |set| set.at(height))
}

/// What a run saw.
#[derive(Default, Debug)]
struct Seen {
    /// Owners' transactions carried out, and those of them a passkey signed.
    carried: u64,
    by_passkey: u64,
    /// Changes of owners that came to hold.
    landed: u64,
    /// Every refusal an owner's transaction met.
    refusals: BTreeSet<String>,
    /// An account with no owner, now or once its waiting change holds.
    ownerless: Option<(u64, AccountId)>,
    /// An item that was not the account's owner's and changed who owns it or what waits.
    changed_by_other: Option<u64>,
    /// A change that held sooner than the wait after it was asked for.
    early: Option<u64>,
    /// A transaction that was carried out for a signer that did not own the account.
    forged: Option<u64>,
    /// A passkey carried out something it may not sign, or a grant over a ceiling.
    overreach: Option<u64>,
    /// A block after which MINE in existence was not what was issued.
    unbalanced: Option<u64>,
}

fn run(params: Params, data: &[u8], most_blocks: usize) -> Seen {
    let wait = params.owner_wait_blocks;
    let mut state = State::genesis(params).expect("the generator's parameters are valid");
    let mut g = Script::new(data);
    let mut seen = Seen::default();
    // The height each account's waiting change was first seen at.
    let mut asked: std::collections::BTreeMap<AccountId, (mine_kernel::Pending, u64)> =
        Default::default();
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
            let height = next.height;
            if total_mine(&next) != issued_mine(&next) {
                seen.unbalanced = Some(height);
            }
            let refused = effects.iter().find_map(|e| match e {
                Effect::Refused { why, .. } => Some(*why),
                _ => None,
            });
            // Who signed as an owner of which account, if the item is an owner's.
            let signed = match inputs.items.as_slice() {
                [Item::Tx(tx)] => Some((tx, Owner::Key(tx.signer.0), tx.signer)),
                [Item::Owner { by, home, tx }] => Some((tx, *by, *home)),
                _ => None,
            };
            if let Some((tx, by, home)) = signed {
                let was_owner = state.accounts.contains_key(&tx.signer)
                    && match state.owner_set(&tx.signer) {
                        None => home == tx.signer,
                        Some(set) => set.at(height).contains(&by),
                    };
                assert_eq!(home, home_of(&by), "the generator names an owner's home");
                match refused {
                    Some(why) => {
                        if matches!(inputs.items[0], Item::Owner { .. }) {
                            seen.refusals.insert(format!("{why:?}"));
                        }
                    }
                    None => {
                        if !was_owner {
                            seen.forged = Some(height);
                        }
                        if matches!(inputs.items[0], Item::Owner { .. }) {
                            seen.carried += 1;
                        }
                        if let Owner::Passkey(_) = by {
                            seen.by_passkey += 1;
                            let p = &state.params;
                            let lowest = state.buy_in(0).unwrap_or(0);
                            let fine = match &tx.body {
                                TxBody::Authorise { grant, .. } => {
                                    grant.limit <= lowest * u128::from(p.prompt_limit_buy_ins)
                                        && grant.tips <= lowest * u128::from(p.prompt_tips_buy_ins)
                                        && grant.expires <= height + p.prompt_life_blocks
                                }
                                TxBody::RevokeKey { .. }
                                | TxBody::AddOwner { .. }
                                | TxBody::RemoveOwner { .. }
                                | TxBody::CancelOwnerChange
                                | TxBody::AuthoriseLater { .. }
                                | TxBody::Stake { months: 0, .. }
                                | TxBody::Unstake { .. } => true,
                                _ => false,
                            };
                            if !fine {
                                seen.overreach = Some(height);
                            }
                        }
                    }
                }
            }
            // Only an owner's own transaction that spent the account's nonce changes an
            // account's owners or what waits. A session key's transaction may write down a waiting grant for that
            // key whose height has come, and nothing else.
            // (A transaction refused by its own rule has spent the account's nonce, and by then
            // has written down a waiting change whose height had come.)
            let nonce = |s: &State, who: &AccountId| s.accounts.get(who).map(|a| a.nonce);
            let actor = signed
                .map(|(tx, ..)| tx.signer)
                .filter(|who| nonce(&state, who) != nonce(&next, who));
            let session = match inputs.items.as_slice() {
                [Item::Session { tx, .. }] => Some(tx.signer),
                _ => None,
            };
            for account in next.keys.keys() {
                let (was, now) = (state.owner_set(account), next.owner_set(account));
                if was == now || actor == Some(*account) {
                    continue;
                }
                let only_a_due_grant = session == Some(*account)
                    && was.zip(now).is_some_and(|(was, now)| {
                        was.owners == now.owners
                            && now.pending.is_none()
                            && matches!(
                                was.pending,
                                Some(mine_kernel::Pending {
                                    change: mine_kernel::OwnerChange::Grant(_),
                                    lands,
                                    ..
                                }) if lands <= height
                            )
                    });
                if !only_a_due_grant {
                    seen.changed_by_other = Some(height);
                }
            }
            for account in next.accounts.keys() {
                // An owner now, and an owner once whatever waits has come to hold.
                if owners(&next, account, height).is_empty()
                    || owners(&next, account, u64::MAX).is_empty()
                {
                    seen.ownerless = Some((height, *account));
                }
                // Who owns the account changes only `wait` blocks after it was asked.
                if owners(&state, account, state.height) != owners(&next, account, height) {
                    seen.landed += 1;
                    let waited = asked
                        .get(account)
                        .is_some_and(|(_, at)| height >= at + wait);
                    if !waited {
                        seen.early = Some(height);
                    }
                }
                match next.owner_set(account).and_then(|set| set.pending) {
                    Some(pending) => {
                        let first = asked.get(account).is_none_or(|(p, _)| *p != pending);
                        if first {
                            asked.insert(*account, (pending, height));
                        }
                    }
                    None => {
                        asked.remove(account);
                    }
                }
            }
            state = next;
        }
    }
    seen
}

/// The generator's shortened parameters, with the wait lengthened to suit one item a block.
fn params() -> Params {
    let mut p = quick_params();
    p.key_day_blocks = 150;
    p.key_life_blocks = 3_000;
    p.owner_wait_blocks = 120;
    p.prompt_life_blocks = 600;
    p
}

/// From the state a script leaves, the holder of an account's strongest owner removes every
/// other owner, while the others sign whatever `noise` makes of them after it in every block:
/// changes of owners, cancellings, and transfers that spend the account's shared allowance.
/// Returns the first account for which it did not end as the only owner within the bound:
/// for each other owner, the wait and one block, and two blocks more.
fn strongest_ends_alone(params: Params, data: &[u8], noise: &[u8]) -> Option<(AccountId, u64)> {
    use mine_kernel::testkit::{id, play};
    use mine_kernel::{OwnerChange, Tx};
    let wait = params.owner_wait_blocks;
    let most = u64::from(params.owners_most);
    let (start, _) = play(params, data, 400, |_, _, _, _| {}).unwrap_or_else(|f| panic!("{f:?}"));
    let accounts: Vec<AccountId> = start
        .keys
        .keys()
        .filter(|a| start.owner_set(a).is_some())
        .copied()
        .collect();
    for account in accounts {
        let mut state = start.clone();
        let mut g = Script::new(noise);
        let height = state.height + 1;
        let strongest = state.owner_set(&account)?.strongest(height)?;
        let bound = (most - 1) * (wait + 1) + 2;
        let mut alone = false;
        for _ in 0..=bound {
            let height = state.height + 1;
            let set = state.owner_set(&account).expect("owners stay written");
            let now = set.at(height);
            let others: Vec<Owner> = now.iter().copied().filter(|o| *o != strongest).collect();
            let waiting = set.pending.filter(|p| p.lands > height);
            if others.is_empty() && waiting.is_none() {
                alone = true;
                break;
            }
            // The strongest owner's one move: let its own removal wait; cancel anything else
            // of its own; put a removal in the place of anything a weaker owner asked for.
            let ask = match waiting {
                Some(p) if p.by == strongest => match p.change {
                    OwnerChange::Remove(target) if target != strongest => None,
                    _ => Some(TxBody::CancelOwnerChange),
                },
                _ => others.first().map(|o| TxBody::RemoveOwner { owner: *o }),
            };
            let mut nonce = state.accounts.get(&account).map_or(0, |a| a.nonce);
            let mut items = Vec::new();
            let mut sign = |by: Owner, body: TxBody, items: &mut Vec<Item>| {
                items.push(Item::Owner {
                    by,
                    home: home_of(&by),
                    tx: Tx {
                        signer: account,
                        nonce,
                        body,
                    },
                });
                nonce += 1;
            };
            if let Some(body) = ask {
                sign(strongest, body, &mut items);
            }
            // Whatever the weaker owners sign, after it.
            for _ in 0..g.below(6) {
                if others.is_empty() {
                    break;
                }
                let by = others[g.below(others.len())];
                let victim = now[g.below(now.len())];
                let body = match g.below(6) {
                    0 => TxBody::CancelOwnerChange,
                    1 => TxBody::RemoveOwner { owner: strongest },
                    2 => TxBody::RemoveOwner { owner: victim },
                    3 => TxBody::AddOwner {
                        owner: Owner::Key([90 + g.below(4) as u8; 32]),
                    },
                    4 => TxBody::AddOwner { owner: victim },
                    _ => TxBody::Transfer {
                        to: id(1 + g.below(8) as u8),
                        asset: mine_kernel::Asset::Mine,
                        amount: 1,
                        tag: 0,
                    },
                };
                sign(by, body, &mut items);
            }
            let inputs = BlockInputs {
                height,
                time_ms: state.time_ms,
                beacon: None,
                seed: [0; 32],
                items,
            };
            let (next, effects) = apply(&state, &inputs);
            check_block(&state, &next, &effects)
                .unwrap_or_else(|breach| panic!("{breach:?} at {}", inputs.height));
            state = next;
        }
        if !alone {
            return Some((account, state.height));
        }
    }
    None
}

/// One passkey against one other owner that is awake. From the state a script leaves, for each
/// account with a passkey among two or more owners, the passkey's holder signs whatever `noise`
/// makes of it (owners of its own added, the others removed, cancellings, grants), several
/// transactions a block, and nothing else is signed but the defence of one other owner, last
/// in each block: it cancels what waits if it may, and otherwise asks for the passkey's
/// removal, which takes the waiting change's place if it is the stronger.
///
/// "Sole control" is every owner of the account being the passkey or an owner it added during
/// the attack. Returns a breach: sole control sooner than the wait after the attack began, or
/// at any time in four waits when the defender is the stronger of the two.
fn one_passkey_takes_over(params: Params, data: &[u8], noise: &[u8]) -> Option<String> {
    use mine_kernel::testkit::{passkey, play};
    use mine_kernel::Tx;
    let wait = params.owner_wait_blocks;
    let (start, _) = play(params, data, 400, |_, _, _, _| {}).unwrap_or_else(|f| panic!("{f:?}"));
    let accounts: Vec<AccountId> = start.keys.keys().copied().collect();
    for account in accounts {
        let Some(set) = start.owner_set(&account) else {
            continue;
        };
        let began = start.height;
        let now = set.at(began + 1);
        // Begin from rest: a change that already waits was not the attack's.
        if now.len() < 2 || set.pending.is_some_and(|p| p.lands > began + 1) {
            continue;
        }
        for thief in now
            .iter()
            .copied()
            .filter(|o| matches!(o, Owner::Passkey(_)))
        {
            for defender in now.iter().copied().filter(|o| *o != thief) {
                let stronger = set.rank(&defender) < set.rank(&thief);
                let mut state = start.clone();
                let mut g = Script::new(noise);
                // The thief's own: itself and whatever it adds.
                let mut theirs = vec![thief];
                for _ in 0..4 * wait {
                    let height = state.height + 1;
                    let mut nonce = state.accounts.get(&account).map_or(0, |a| a.nonce);
                    let mut items = Vec::new();
                    let mut sign = |by: Owner, body: TxBody, items: &mut Vec<Item>| {
                        items.push(Item::Owner {
                            by,
                            home: home_of(&by),
                            tx: Tx {
                                signer: account,
                                nonce,
                                body,
                            },
                        });
                        nonce += 1;
                    };
                    for _ in 0..g.below(4) {
                        let body = match g.below(6) {
                            0 | 1 => {
                                let own = if g.below(2) == 0 {
                                    Owner::Key([150 + g.below(3) as u8; 32])
                                } else {
                                    passkey(160 + g.below(3) as u8)
                                };
                                if !theirs.contains(&own) {
                                    theirs.push(own);
                                }
                                TxBody::AddOwner { owner: own }
                            }
                            2 | 3 => TxBody::RemoveOwner {
                                owner: now[g.below(now.len())],
                            },
                            4 => TxBody::RemoveOwner { owner: defender },
                            _ => TxBody::CancelOwnerChange,
                        };
                        sign(thief, body, &mut items);
                    }
                    // The defender, after everything the thief signed in this block. It reads
                    // the state before the block, so it answers a block late.
                    let waiting = state
                        .owner_set(&account)
                        .and_then(|set| set.pending)
                        .filter(|p| p.lands > height && p.by != defender);
                    if waiting.is_some() {
                        sign(defender, TxBody::CancelOwnerChange, &mut items);
                        sign(defender, TxBody::RemoveOwner { owner: thief }, &mut items);
                    }
                    let inputs = BlockInputs {
                        height,
                        time_ms: state.time_ms + 1_000,
                        beacon: None,
                        seed: [0; 32],
                        items,
                    };
                    let (next, effects) = apply(&state, &inputs);
                    check_block(&state, &next, &effects)
                        .unwrap_or_else(|breach| panic!("{breach:?} at {}", inputs.height));
                    state = next;
                    let owners = owners(&state, &account, state.height + 1);
                    let sole = owners.iter().all(|o| theirs.contains(o));
                    if sole && (stronger || state.height < began + wait) {
                        return Some(format!(
                            "{account:?}: {thief:?} alone at {} (began {began}, stronger defender: {stronger})",
                            state.height
                        ));
                    }
                    if sole || !owners.contains(&thief) {
                        break;
                    }
                }
            }
        }
    }
    None
}

/// One passkey and the session keys it grants, against the account it names. From a funded
/// account whose only owner is a passkey, `noise` signs any sequence of the passkey's grants (at
/// the ceilings, under them and over them), its revocations, and the session keys' tips, sales
/// and buy-ins, a few a block, across several of a key's days. Returns a breach: the account
/// held less at the end of one of its days than at that day's start by more than the two
/// ceilings together.
fn a_passkey_and_its_keys_drain(noise: &[u8]) -> (u128, Option<String>) {
    use mine_kernel::testkit::{id, passkey};
    use mine_kernel::{Asset, Authority, KeyGrant, Lobby, MinerShare, MiningClose, Tx, MINE};
    let mut params = quick_params();
    params.full_crowd = 0;
    params.mining_daily_cap = 0;
    params.key_day_blocks = 25;
    params.key_life_blocks = 400;
    params.prompt_life_blocks = 200;
    // The ceiling the scripts can reach in a few hundred blocks: what is tested is that no day
    // passes it, whatever it is (the settled 10,000 buy-ins would leave the scripts far below).
    params.prompt_limit_buy_ins = 100;
    // The forward's pool at its settled depth.
    params.forward.depth_least = 1_000_000 * MINE;
    params.forward.depth_most = 5_000_000 * MINE;
    let mut state = State::genesis(params).expect("the parameters begin a chain");
    let hour = state.params.epoch_ms;
    let (who, payer) = (id(8), id(1));
    let _ = hour;
    let owner = passkey(8);
    let next = |state: &State, time: u64, items: Vec<Item>| {
        let inputs = BlockInputs {
            height: state.height + 1,
            time_ms: time,
            beacon: None,
            seed: [0; 32],
            items,
        };
        let (after, effects) = apply(state, &inputs);
        check_block(state, &after, &effects).unwrap_or_else(|b| panic!("{b:?}"));
        after
    };
    // The fleet mines until the tables are open; then the account mines an hour's first
    // minutes itself. Mined MINE arrives bound, so it is freed by hand, as the rule tests do:
    // moved from one field of the account to the other, which changes no sum. It is far more
    // than a day's ceilings.
    let mine = |state: &State, who: AccountId, minutes: u64| {
        let p = &state.params;
        let epoch = state.mining.next_epoch;
        let ready = p.genesis_ms + (epoch + p.credit_after_epochs) * p.epoch_ms;
        let shares = vec![MinerShare {
            account: who,
            minutes,
        }];
        let item = Item::Mining(MiningClose { epoch, shares });
        next(state, state.time_ms.max(ready), vec![item])
    };
    let all_minutes = if state.params.minutes >= 64 {
        u64::MAX
    } else {
        (1u64 << state.params.minutes) - 1
    };
    let mut epochs = 0u32;
    while state.opened.tables_day == 0 || !state.opened.faucet {
        epochs += 1;
        assert!(
            epochs <= 500,
            "tables/faucet never opened after {epochs} epochs (minutes={}, all_minutes={all_minutes:#x})",
            state.params.minutes,
        );
        state = mine(&state, id(120), all_minutes);
    }
    state = mine(&state, who, all_minutes);
    let rich = state.accounts.get(&who).map_or(0, |a| a.mine);
    assert!(rich >= 1_000 * MINE, "the account holds {rich}");
    let held = |s: &State| s.accounts.get(&who).map_or(0, |a| a.mine + a.bound);
    let (limit, tips) = state.prompt_ceilings();
    let mut g = Script::new(noise);
    let mut day = state.key_day();
    let mut at_start = held(&state);
    // The most that left in one day, in thousandths of the two ceilings together.
    let mut worst = 0u128;
    while !g.done() && state.height < 400 {
        let mut items = Vec::new();
        let mut nonce = state.accounts.get(&who).unwrap().nonce;
        let mut key_nonces: std::collections::BTreeMap<u8, u64> = Default::default();
        for _ in 0..g.below(4) {
            let n = 60 + g.below(6) as u8;
            let key = id(n);
            let body = match g.below(10) {
                0..=2 => TxBody::Authorise {
                    by: Authority::AccountKey,
                    grant: KeyGrant {
                        key,
                        scope: 15,
                        limit: match g.below(4) {
                            0 => limit + 1,
                            1 => limit / 2,
                            _ => limit,
                        },
                        tips: if g.below(5) == 0 { tips + 1 } else { tips },
                        expires: state.height + 2 + g.below(150) as u64,
                    },
                },
                3 => TxBody::RevokeKey {
                    by: Authority::AccountKey,
                    key,
                },
                _ => {
                    // A session key's transaction, with that key's nonce.
                    let live = state
                        .keys
                        .get(&who)
                        .and_then(|r| r.get(&key))
                        .map(|k| k.nonce);
                    let at = key_nonces.entry(n).or_insert(live.unwrap_or(0));
                    let body = match g.below(4) {
                        0 => TxBody::Transfer {
                            to: payer,
                            asset: Asset::Mine,
                            amount: (1 + g.below(3) as u128) * MINE,
                            tag: 0,
                        },
                        1 => TxBody::Enter {
                            lobby: Lobby { tier: 0, room: 0 },
                        },
                        // A position in the forward, either side: the MINE offered counts.
                        _ => TxBody::FwdOpen {
                            side: if g.below(2) == 0 {
                                mine_kernel::Side::Buy
                            } else {
                                mine_kernel::Side::Sell
                            },
                            mine: (1 + g.below(60) as u128) * MINE,
                            least: 0,
                        },
                    };
                    items.push(Item::Session {
                        key,
                        tx: Tx {
                            signer: who,
                            nonce: *at,
                            body,
                        },
                    });
                    *at += 1;
                    continue;
                }
            };
            items.push(Item::Owner {
                by: owner,
                home: who,
                tx: Tx {
                    signer: who,
                    nonce,
                    body,
                },
            });
            nonce += 1;
        }
        let before = state.clone();
        state = next(&state, state.time_ms, items);
        if state.key_day() != day {
            // The day ended with the block before this one.
            let lost = at_start.saturating_sub(held(&before));
            worst = worst.max(lost * 1_000 / (limit + tips));
            if lost > limit + tips {
                let over = format!("day {day}: {lost} left the account, over {}", limit + tips);
                return (worst, Some(over));
            }
            day = state.key_day();
            at_start = held(&before);
        }
    }
    let lost = at_start.saturating_sub(held(&state));
    worst = worst.max(lost * 1_000 / (limit + tips));
    let breach = (lost > limit + tips)
        .then(|| format!("day {day}: {lost} left the account, over {}", limit + tips));
    (worst, breach)
}

/// The property below is only worth its name if the scripts make the keys spend: over seeded
/// scripts some day comes to within a tenth of everything a prompt may grant.
#[test]
fn the_scripts_drive_a_passkeys_keys_to_the_ceilings() {
    let mut seed = 0x7c15_93a1_be02_d4e9u64;
    let mut closest = 0;
    for _ in 0..100 {
        let noise: Vec<u8> = (0..6_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        let (worst, breach) = a_passkey_and_its_keys_drain(&noise);
        assert!(breach.is_none(), "{breach:?}");
        closest = closest.max(worst);
    }
    println!("closest {closest} per mille of a day's ceilings");
    assert!((900..=1_000).contains(&closest), "{closest}");
}

fn scripts(most: usize) -> impl Strategy<Value = Vec<u8>> {
    vec(any::<u8>(), 0..most)
}

fn sound(seen: &Seen) -> Result<(), String> {
    let ok = seen.ownerless.is_none()
        && seen.changed_by_other.is_none()
        && seen.early.is_none()
        && seen.forged.is_none()
        && seen.overreach.is_none()
        && seen.unbalanced.is_none();
    if ok {
        Ok(())
    } else {
        Err(format!("{seen:?}"))
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, max_shrink_iters: 2_000, failure_persistence: None,
        ..ProptestConfig::default() })]

    /// Through any sequence of anything the chain does: every account has an owner, now and
    /// once its waiting change holds; nothing but a transaction of an account's own owner
    /// changes its owners or what waits, a session key's least of all; a change holds no sooner
    /// than the wait after it was asked for; nothing is carried out for a signer that does not
    /// own the account; a passkey carries out only what it may, inside the ceilings; and MINE in
    /// existence is what was issued less what was burned.
    #[test]
    fn owners_change_only_by_their_own_act_after_the_wait_and_never_to_none(data in scripts(60_000)) {
        let seen = run(params(), &data, 20_000);
        prop_assert!(sound(&seen).is_ok(), "{:?}", seen);
    }

    /// From any state a script reaches, whatever the weaker owners sign after it in each block,
    /// the holder of an account's strongest owner (a plain key before a passkey, the older
    /// before the newer) ends as its only owner within a bounded number of blocks: no owner
    /// can be made unremovable, cancel its own removal for ever, or keep the one waiting place.
    #[test]
    fn the_strongest_owner_can_always_end_as_the_only_one(
        data in scripts(12_000),
        noise in scripts(4_000),
    ) {
        let stuck = strongest_ends_alone(quick_params(), &data, &noise);
        prop_assert!(stuck.is_none(), "{:?}", stuck);
    }

    /// No sequence of transactions signed by a passkey and by the session keys it grants moves
    /// more out of an account in one of a key's days than the ceilings on one grant: its daily
    /// limit and its tip allowance. Revoking a key and granting another, new terms for a key,
    /// and several keys at once all count on the one sum.
    #[test]
    fn a_passkey_and_its_keys_never_take_more_in_a_day_than_one_prompt_may_grant(
        noise in scripts(6_000),
    ) {
        let (_, breach) = a_passkey_and_its_keys_drain(&noise);
        prop_assert!(breach.is_none(), "{:?}", breach);
    }

    /// No sequence of transactions signed by one passkey alone gives its holder sole control of
    /// an account sooner than the wait while another owner is awake; and none ever does while
    /// that other owner is the stronger and defends: it cancels what it may, and otherwise asks
    /// for the passkey's removal. This holds when the passkey asks to add a plain key of its
    /// own, which would outrank every passkey once it held: it never comes to hold.
    #[test]
    fn one_passkey_never_takes_an_account_from_an_owner_that_is_awake(
        data in scripts(12_000),
        noise in scripts(4_000),
    ) {
        let breach = one_passkey_takes_over(quick_params(), &data, &noise);
        prop_assert!(breach.is_none(), "{:?}", breach);
    }
}

/// The property is only worth its name if scripts make owners act: over seeded scripts,
/// thousands of owners' transactions are carried out, passkeys' among them, changes of owners
/// come to hold, and every refusal an owner can meet is met.
#[test]
fn the_scripts_drive_owners_through_every_rule() {
    let mut seed = 0x0a17_c3e5_44d2_9b61u64;
    let mut all = Seen::default();
    for _ in 0..200 {
        let data: Vec<u8> = (0..60_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        let seen = run(params(), &data, 20_000);
        sound(&seen).unwrap();
        all.carried += seen.carried;
        all.by_passkey += seen.by_passkey;
        all.landed += seen.landed;
        all.refusals.extend(seen.refusals);
    }
    println!(
        "carried {}, by a passkey {}, changes that came to hold {}, refusals {:?}",
        all.carried, all.by_passkey, all.landed, all.refusals
    );
    assert!(all.carried > 3_000 && all.by_passkey > 300 && all.landed > 300);
    for why in [
        Refusal::NotOwner,
        Refusal::BadNonce,
        Refusal::OverCeiling,
        Refusal::NeedsKey,
        Refusal::OwnerPending,
        Refusal::OwnerExists,
        Refusal::NoSuchOwner,
        Refusal::OwnersFull,
        Refusal::LastOwner,
        Refusal::NothingPending,
        Refusal::BadKey,
    ] {
        assert!(
            all.refusals.contains(&format!("{why:?}")),
            "no owner's transaction was refused with {why:?}"
        );
    }
}
