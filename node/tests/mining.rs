//! Mining is recomputed by every validator from the chain's state, and no transaction can
//! assert it (`docs/build/MINING-CHAIN.md`; `src/mining.rs`).
//!
//! A chain driven block by block. Scripted miners (the mining crate's `HourWork`) do real
//! pieces of work with the delay function at a test's size, claim each minute as a
//! transaction, are picked by the lot drawn from the hour's beacon, and answer with proofs.
//! The kernel is given a minute's list and an hour's check by execution alone.
use commonware_cryptography::{ed25519, Signer as _};
use draupnir_mining::{
    entropy::{beacon, vdf::Elem},
    miner::HourWork,
    minute, piece,
};
use mine_kernel::{AccountId, Change, Effect, MINE};
use mine_node::{
    exec::{Chain, Genesis, Note, Outcome},
    local::Local,
    mining::{claims_key, hour_key, opened_key, Claimed, Claims, Clock, Mining, Opened},
    sim::{Sim, TxOnly},
    types::{key_of, Block, Call, Key, Tx},
};
use mine_registry::registry::Stage;
use std::{cell::RefCell, collections::BTreeMap};

/// Squarings in a test's piece and beacon: more than 127, below which a proof proves nothing.
const PIECE: u64 = 136;
const BEACON: u64 = 150;
const SECOND: u64 = 1_000;
const MINUTE: u64 = 60_000;

fn world(change: impl FnOnce(&mut Genesis)) -> Sim {
    let local = Local {
        validators: 4,
        players: 200,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    };
    let mut genesis = local.genesis();
    genesis.node.piece_squarings = PIECE;
    genesis.node.beacon_squarings = BEACON;
    change(&mut genesis);
    let chain = genesis.build().expect("the genesis builds");
    let mut sim = Sim::on(local, chain);
    sim.check_root = true;
    sim
}

fn clock(sim: &Sim) -> Clock {
    Clock::of(&sim.chain.kernel.params)
}

/// The minute the chain's last block fell in.
fn minute_now(sim: &Sim) -> u64 {
    clock(sim).minute_at(sim.time_ms)
}

/// A block `dt` after the last with these calls, each signed by its key.
fn block(sim: &mut Sim, dt: u64, calls: Vec<(&ed25519::PrivateKey, Call)>) -> Outcome {
    let txs = sim.sign(calls);
    sim.block(dt, txs)
}

fn whys(outcome: &Outcome) -> Vec<&str> {
    outcome.receipts.iter().map(|r| r.why.as_str()).collect()
}

fn effects(outcome: &Outcome) -> Vec<&Effect> {
    outcome
        .notes
        .iter()
        .filter_map(|n| match n {
            Note::Kernel(e) => Some(e),
            _ => None,
        })
        .collect()
}

/// The minutes a block's execution landed: (hour, minute of the hour, accounts).
fn landed(outcome: &Outcome) -> Vec<(u64, u8, u32)> {
    effects(outcome)
        .into_iter()
        .filter_map(|e| match e {
            Effect::MinuteLanded {
                epoch,
                minute,
                shares,
                ..
            } => Some((*epoch, *minute, *shares)),
            _ => None,
        })
        .collect()
}

fn account<'a>(sim: &'a Sim, who: &Key) -> Option<&'a mine_kernel::Account> {
    sim.chain.kernel.accounts.get(&AccountId(*who))
}

/// A scripted device: a key, and the results of the pieces it did, by hour.
struct Miner {
    key: ed25519::PrivateKey,
    work: RefCell<BTreeMap<u64, HourWork>>,
}

impl Miner {
    fn new(key: ed25519::PrivateKey) -> Miner {
        Miner {
            key,
            work: RefCell::new(BTreeMap::new()),
        }
    }

    fn id(&self) -> Key {
        key_of(&self.key.public_key())
    }

    /// The input of this account's piece for a minute, read from the chain's state.
    fn input(&self, sim: &Sim, minute: u64) -> [u8; 32] {
        let leaf = sim
            .chain
            .leaf(&opened_key(minute))
            .expect("the minute opened");
        let opened = Opened::decode(&leaf).expect("the leaf is an opened minute");
        piece::input(
            &sim.chain.config.chain_id,
            &opened.seed,
            &opened.beacon,
            minute,
            &self.id(),
        )
    }

    /// Does the piece of `minute` and returns the claim to send.
    fn mine(&self, sim: &Sim, minute: u64) -> Call {
        let result = piece::work(&self.input(sim, minute), PIECE);
        let c = clock(sim);
        let hour = c.hour_of(minute);
        self.work
            .borrow_mut()
            .entry(hour)
            .or_insert_with(|| HourWork::new(hour))
            .record(c.in_hour(minute), result);
        Call::Claim {
            minute,
            commitment: minute::commitment(&result),
        }
    }

    /// Answers the account's lot for an hour: the picked pieces again, with their proofs.
    fn answer(&self, sim: &Sim, hour: u64) -> Call {
        let lot = sim
            .chain
            .mining
            .lot_of(&sim.chain.config.node, hour, &self.id())
            .expect("the hour's beacon landed and the account claimed");
        let first = hour * clock(sim).minutes;
        let proven = self.work.borrow()[&hour]
            .prove_lot(&lot, |m| {
                piece::work_with_proof(&self.input(sim, first + m as u64), PIECE, 1 << 16)
            })
            .expect("every picked piece was done");
        Call::Answer {
            hour,
            account: self.id(),
            proven,
        }
    }
}

/// The beacon that is due, computed as a standby machine computes it.
fn beacon_call(sim: &Sim) -> Call {
    let due = sim
        .chain
        .mining
        .due(&sim.chain.config.chain_id)
        .expect("a beacon is due");
    let made = beacon::compute(&due.seed, BEACON, 1 << 16);
    Call::Beacon {
        hour: due.hour,
        output: Box::new(made.y),
        proof: Box::new(made.proof),
    }
}

/// Blocks a second apart until the chain's last block is in `minute`.
fn run_to_minute(sim: &mut Sim, minute: u64) {
    while minute_now(sim) < minute {
        let dt = (clock(sim).end_of(minute - 1) - sim.time_ms).clamp(1, MINUTE);
        sim.block(dt, Vec::new());
    }
}

/// Whether a validator whose state is `parent` votes for `block`: it executes the block and
/// the state root it reaches is the one the block carries (`App::check`).
fn votes_for(parent: &Chain, block: &Block) -> bool {
    parent
        .execute(block, &TxOnly(parent.config.chain_id))
        .is_ok_and(|(next, _)| next.root() == block.state_root)
}

#[test]
fn a_claim_is_taken_once_for_an_open_minute_inside_the_lane_and_is_under_the_state_root() {
    let mut sim = world(|g| {
        g.node.claims_per_minute = 5;
        g.node.newcomer_claims_per_minute = 2;
        g.node.claims_per_block = 4;
    });
    block(&mut sim, SECOND, Vec::new());
    let m = minute_now(&sim);
    let hour = clock(&sim).hour_of(m);
    let old = Miner::new(sim.local.player_key(150));
    let new = Miner::new(sim.local.newcomer_key(3));
    assert!(account(&sim, &old.id()).unwrap().checked > 0);
    assert!(account(&sim, &new.id()).is_none());

    // An account that has passed a check and one that does not exist yet both claim. A
    // second claim of the same minute, and a claim of a minute that has not opened, are
    // refused and change nothing.
    let (claim_old, claim_new) = (old.mine(&sim, m), new.mine(&sim, m));
    let again = Call::Claim {
        minute: m,
        commitment: [1; 32],
    };
    let ahead = Call::Claim {
        minute: m + 1,
        commitment: [1; 32],
    };
    let outcome = block(
        &mut sim,
        SECOND,
        vec![
            (&old.key, claim_old.clone()),
            (&new.key, claim_new),
            (&old.key, again),
            (&old.key, ahead),
        ],
    );
    assert_eq!(
        whys(&outcome),
        ["", "", "mining/already-claimed", "mining/minute-not-open"]
    );
    // A claim carries no nonce: the rule above is what stops a second copy.
    let counted = Tx::sign(
        &sim.chain.config.chain_id,
        &sim.local.player_key(151),
        1,
        Call::Claim {
            minute: m,
            commitment: [2; 32],
        },
    );
    assert_eq!(
        whys(&sim.block(SECOND, vec![counted])),
        ["node/nonce-not-zero"]
    );
    // It is 145 bytes, and carries no fee: the account's balance is what it was.
    let Call::Claim { commitment, .. } = claim_old else {
        unreachable!()
    };
    let tx = sim.sign(vec![(
        &old.key,
        Call::Claim {
            minute: m,
            commitment,
        },
    )]);
    assert_eq!(tx[0].encode().len(), 145);

    // The claim is a leaf of the state: the minute as a bit and the commitment, with a proof
    // against the state root. The account itself is not made by claiming.
    let key = claims_key(hour, &old.id());
    let (leaf, proof) = sim.chain.prove(&key);
    let claims = Claims::decode(leaf.as_deref().expect("the claim is in the state")).unwrap();
    let in_hour = clock(&sim).in_hour(m);
    assert_eq!(claims.marks, 1 << in_hour);
    assert_eq!(claims.commitment(in_hour), Some(&commitment));
    assert!(!claims.passed);
    assert!(proof
        .verify(&sim.chain.root(), &key, leaf.as_deref())
        .is_ok());
    assert!(account(&sim, &new.id()).is_none());

    // The minute's room: two claims from accounts that have not passed a check, five in all.
    let newcomers: Vec<_> = (4..6).map(|i| sim.local.newcomer_key(i)).collect();
    let players: Vec<_> = (152..155).map(|i| sim.local.player_key(i)).collect();
    let claim = |n: u8| Call::Claim {
        minute: m,
        commitment: [n; 32],
    };
    let outcome = block(
        &mut sim,
        SECOND,
        vec![
            (&newcomers[0], claim(3)),
            (&newcomers[1], claim(4)),
            (&players[0], claim(5)),
            (&players[1], claim(6)),
        ],
    );
    assert_eq!(whys(&outcome), ["", "mining/newcomers-full", "", ""]);
    let outcome = block(&mut sim, SECOND, vec![(&players[2], claim(7))]);
    assert_eq!(whys(&outcome), ["mining/minute-full"]);

    // The lane's room in a block: a block with more claims than the rule is no block.
    let many: Vec<_> = (160..165).map(|i| sim.local.player_key(i)).collect();
    let txs = sim.sign(many.iter().map(|k| (k, claim(8))).collect());
    let refused = sim.try_block(SECOND, 1, txs).unwrap_err();
    assert_eq!(refused, "a lane of the block is over its space");

    // The state read back from a snapshot's bytes is this state, claims and all.
    let back = sim.chain.restore(&sim.chain.state_bytes()).unwrap();
    assert_eq!(back.mining, sim.chain.mining);
    assert_eq!(back.root(), sim.chain.root());
    assert_eq!(
        Mining::decode(&sim.chain.mining.encode()),
        Some(back.mining)
    );
}

#[test]
fn a_minutes_list_is_made_by_its_closing_block_from_finalized_claims_and_by_no_transaction() {
    let mut sim = world(|_| {});
    block(&mut sim, SECOND, Vec::new());
    let m = minute_now(&sim);
    let c = clock(&sim);
    let (hour, in_hour, end) = (c.hour_of(m), c.in_hour(m), c.end_of(m));
    let grace = sim.chain.config.node.claim_grace_ms;
    assert_eq!(grace, 5_000);
    let old = Miner::new(sim.local.player_key(150));
    let other = Miner::new(sim.local.player_key(151));
    let new = Miner::new(sim.local.newcomer_key(3));
    let late = Miner::new(sim.local.player_key(152));
    let too_late = Miner::new(sim.local.player_key(153));
    let before = account(&sim, &old.id()).unwrap().clone();

    let claims = vec![(&old.key, old.mine(&sim, m)), (&new.key, new.mine(&sim, m))];
    let outcome = block(&mut sim, SECOND, claims);
    assert_eq!(whys(&outcome), ["", ""]);
    // Nothing lands while the minute's claims are open: not in the minute, and not in the
    // grace after it.
    let mut all = vec![outcome];
    while sim.time_ms + SECOND < end + grace - SECOND {
        all.push(block(&mut sim, SECOND, Vec::new()));
    }
    // A claim sent at the minute's end is still taken: this block is four seconds after it.
    let claim = late.mine(&sim, m);
    all.push(block(&mut sim, SECOND, vec![(&late.key, claim)]));
    assert_eq!(sim.time_ms, end + grace - SECOND);
    assert_eq!(whys(all.last().unwrap()), [""]);
    assert!(all.iter().all(|o| landed(o).is_empty()));
    assert_eq!(account(&sim, &old.id()).unwrap(), &before);
    assert_eq!(sim.chain.kernel.supply.unchecked, 0);

    // The closing block: the first whose time is at least the grace after the minute's end.
    // Its execution fixes the list and the shares land, before any of its transactions: a
    // claim in the closing block itself is too late, and so is one in the same block for an
    // account that is not in the list.
    let claims = vec![
        (&too_late.key, too_late.mine(&sim, m)),
        (&other.key, other.mine(&sim, m + 1)),
    ];
    let closing = block(&mut sim, SECOND, claims);
    assert_eq!(sim.time_ms, end + grace);
    assert_eq!(whys(&closing), ["mining/minute-closed", ""]);
    assert_eq!(landed(&closing), [(hour, in_hour, 3)]);
    let pool = sim.chain.kernel.params.minute_pool(hour);
    assert_eq!(pool, 1_250 * MINE / 20);
    let each = pool / 3;
    // An account that has passed a check holds its share at once, provisional. The new
    // account's share waits for its first check (decision 71).
    for who in [&old, &late] {
        assert_eq!(account(&sim, &who.id()).unwrap().fresh, each);
    }
    assert!(account(&sim, &new.id()).is_none());
    assert_eq!(account(&sim, &too_late.id()).unwrap().fresh, 0);
    assert_eq!(sim.chain.kernel.supply.unchecked, 2 * each);
    assert_eq!(sim.chain.kernel.mining.pending, each);
    assert_eq!(sim.chain.mining.next_minute, m + 1);
    // A minute lands once: the blocks after it land nothing for it.
    let after = block(&mut sim, SECOND, Vec::new());
    assert!(landed(&after).is_empty());

    // No transaction states a list or a check. The calls that did are not calls: bytes with
    // their tags do not decode, so they cannot be signed into a block.
    for tag in [12u8, 13] {
        let mut bytes = old.id().to_vec();
        bytes.extend_from_slice(&0u64.to_be_bytes());
        bytes.push(tag);
        bytes.extend_from_slice(&hour.to_be_bytes());
        bytes.push(in_hour);
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(&too_late.id());
        bytes.extend_from_slice(&[0; 64]);
        assert!(Tx::decode(&bytes).is_none(), "tag {tag}");
    }
}

#[test]
fn an_hours_beacon_is_held_to_the_seed_in_the_state_lands_once_and_reaches_the_kernel() {
    let mut sim = world(|_| {});
    block(&mut sim, SECOND, Vec::new());
    let c = clock(&sim);
    let hour = c.hour_of(minute_now(&sim));
    let chain_id = sim.chain.config.chain_id;
    let genesis_beacon = beacon::genesis(&chain_id);
    assert_eq!(sim.chain.mining.beacon, genesis_beacon);
    let miner = Miner::new(sim.local.player_key(150));
    let m = minute_now(&sim);
    let claim = miner.mine(&sim, m);
    block(&mut sim, SECOND, vec![(&miner.key, claim)]);
    let anyone = sim.local.player_key(7);

    // No beacon is due while the hour's claims are open.
    assert!(sim.chain.mining.due(&chain_id).is_none());
    let early = beacon::compute(&[1; 32], BEACON, 1 << 16);
    let call = |hour: u64, made: &draupnir_mining::entropy::vdf::Proved| Call::Beacon {
        hour,
        output: Box::new(made.y),
        proof: Box::new(made.proof),
    };
    let outcome = block(&mut sim, SECOND, vec![(&anyone, call(hour, &early))]);
    assert_eq!(whys(&outcome), ["mining/no-beacon-due"]);

    // The hour's claims close with its last minute's list, the grace after the hour's end.
    run_to_minute(&mut sim, (hour + 1) * c.minutes);
    assert!(sim.chain.mining.due(&chain_id).is_none());
    block(&mut sim, 5 * SECOND, Vec::new());
    let due = sim.chain.mining.due(&chain_id).expect("the beacon is due");
    assert_eq!(due.hour, hour);
    // Its seed is made from the chain alone: the hour, the beacon before, the root of the
    // hour's claims and the closing block's seed, all in the hour's leaf.
    let closed = sim.chain.mining.hours[&hour].closed.unwrap();
    let seed = beacon::BeaconInput {
        chain: chain_id,
        hour,
        previous: genesis_beacon,
        claims_root: closed.root,
        closing_seed: closed.seed,
    }
    .seed();
    assert_eq!(due.seed, seed);
    let claims = sim.chain.mining.hours[&hour]
        .claims_of(&miner.id())
        .unwrap();
    assert_eq!(
        closed.root,
        minute::claims_root(&[minute::claims_leaf(
            &miner.id(),
            claims.marks,
            &claims.commitments
        )])
    );

    // A delay on another seed, and a beacon for another hour, are refused.
    let made = beacon::compute(&due.seed, BEACON, 1 << 16);
    let traded = sim.chain.kernel.bank.traded_epoch;
    let outcome = block(
        &mut sim,
        SECOND,
        vec![
            (&anyone, call(hour, &early)),
            (&anyone, call(hour + 1, &made)),
        ],
    );
    assert_eq!(
        whys(&outcome),
        ["mining/bad-beacon", "mining/no-beacon-due"]
    );
    assert_eq!(sim.chain.mining.beacon, genesis_beacon);
    assert_eq!(sim.chain.kernel.bank.traded_epoch, traded);

    // The right one lands, from anyone, once. The kernel is handed it in that block: the
    // bank's hourly trade is drawn from it.
    let other = sim.local.player_key(8);
    let outcome = block(
        &mut sim,
        SECOND,
        vec![(&anyone, call(hour, &made)), (&other, call(hour, &made))],
    );
    assert_eq!(whys(&outcome), ["", "mining/one-beacon-a-block"]);
    let again = block(&mut sim, SECOND, vec![(&other, call(hour, &made))]);
    assert_eq!(whys(&again), ["mining/no-beacon-due"]);
    assert!(!effects(&outcome)
        .iter()
        .any(|e| matches!(e, Effect::BeaconRefused(_))));
    let value = beacon::check(&due.seed, BEACON, &made.y, &made.proof).unwrap();
    assert_eq!(sim.chain.mining.beacon, value);
    assert_eq!(
        sim.chain.mining.hours[&hour]
            .beacon
            .map(|b| (b.value, b.at_ms)),
        Some((value, sim.time_ms - SECOND))
    );
    assert_eq!(sim.chain.kernel.bank.traded_epoch, hour + 1);
    // The hour's leaf holds it, under the root.
    let key = hour_key(hour);
    let (leaf, proof) = sim.chain.prove(&key);
    assert!(proof
        .verify(&sim.chain.root(), &key, leaf.as_deref())
        .is_ok());

    // A minute that opens after it has it in its piece's input.
    let next = minute_now(&sim) + 1;
    run_to_minute(&mut sim, next);
    assert_eq!(sim.chain.mining.opened[&minute_now(&sim)].beacon, value);
}

/// What the four miners of the next two tests did in an hour, and the chain after the hour's
/// beacon has landed.
struct Mined {
    sim: Sim,
    hour: u64,
    /// Did three minutes, and has passed a check before.
    old: Miner,
    /// A new account that did two minutes.
    new: Miner,
    /// Did one minute, and claimed another with a commitment to nothing.
    cheat: Miner,
    /// Did one minute and will not answer.
    silent: Miner,
    /// What each was given for the hour.
    shares: [u128; 4],
}

fn mined() -> Mined {
    let mut sim = world(|_| {});
    block(&mut sim, SECOND, Vec::new());
    let c = clock(&sim);
    let first = minute_now(&sim);
    let hour = c.hour_of(first);
    let old = Miner::new(sim.local.player_key(150));
    let new = Miner::new(sim.local.newcomer_key(3));
    let cheat = Miner::new(sim.local.player_key(151));
    let silent = Miner::new(sim.local.player_key(152));

    // Minute 0: old, new and the cheat. Minute 1: old, new and the silent one. Minute 2: old,
    // and the cheat with a commitment it made up.
    let claims = vec![
        (&old.key, old.mine(&sim, first)),
        (&new.key, new.mine(&sim, first)),
        (&cheat.key, cheat.mine(&sim, first)),
    ];
    assert!(block(&mut sim, SECOND, claims)
        .receipts
        .iter()
        .all(|r| r.ok));
    run_to_minute(&mut sim, first + 1);
    let claims = vec![
        (&old.key, old.mine(&sim, first + 1)),
        (&new.key, new.mine(&sim, first + 1)),
        (&silent.key, silent.mine(&sim, first + 1)),
    ];
    assert!(block(&mut sim, SECOND, claims)
        .receipts
        .iter()
        .all(|r| r.ok));
    run_to_minute(&mut sim, first + 2);
    let made_up = Call::Claim {
        minute: first + 2,
        commitment: [9; 32],
    };
    let claims = vec![(&old.key, old.mine(&sim, first + 2)), (&cheat.key, made_up)];
    assert!(block(&mut sim, SECOND, claims)
        .receipts
        .iter()
        .all(|r| r.ok));

    // The lists are fixed five seconds after each minute, and the shares land: at once for
    // the three that have passed a check, the cheat among them.
    run_to_minute(&mut sim, first + 3);
    block(&mut sim, 5 * SECOND, Vec::new());
    let pool = sim.chain.kernel.params.minute_pool(hour);
    let shares = [
        2 * (pool / 3) + pool / 2,
        2 * (pool / 3),
        pool / 3 + pool / 2,
        pool / 3,
    ];
    assert_eq!(account(&sim, &old.id()).unwrap().fresh, shares[0]);
    assert!(account(&sim, &new.id()).is_none());
    assert_eq!(account(&sim, &cheat.id()).unwrap().fresh, shares[2]);
    assert_eq!(account(&sim, &silent.id()).unwrap().fresh, shares[3]);
    assert_eq!(sim.chain.kernel.mining.pending, shares[1]);

    // An answer before the hour's beacon is refused: there is no lot yet.
    let early = Call::Answer {
        hour,
        account: old.id(),
        proven: Vec::new(),
    };
    assert_eq!(
        whys(&block(&mut sim, SECOND, vec![(&old.key, early)])),
        ["mining/hour-not-proving"]
    );
    // The hour ends, its claims close, and its beacon lands.
    run_to_minute(&mut sim, (hour + 1) * c.minutes);
    block(&mut sim, 5 * SECOND, Vec::new());
    let call = beacon_call(&sim);
    let outcome = block(&mut sim, SECOND, vec![(&old.key, call)]);
    assert_eq!(whys(&outcome), [""]);
    Mined {
        sim,
        hour,
        old,
        new,
        cheat,
        silent,
        shares,
    }
}

#[test]
fn scripted_miners_claim_are_picked_and_answer_and_one_that_did_not_work_loses_its_share() {
    let Mined {
        mut sim,
        hour,
        old,
        new,
        cheat,
        silent,
        shares,
    } = mined();
    let c = clock(&sim);
    let rules = sim.chain.config.node;
    let supply = sim.chain.kernel.supply;
    // Each account's checked MINE: its ordinary MINE but what landed unchecked (decision 150).
    let was = |m: &Miner| account(&sim, &m.id()).map_or(0, |a| a.mine - a.fresh);
    let (old_mined, cheat_mined, silent_mined) = (was(&old), was(&cheat), was(&silent));
    let treasury = sim.chain.kernel.params.keys.treasury;
    let treasury_mine = sim.chain.kernel.accounts[&treasury].mine;

    // The lot is a function of the state: `rules.checks` of the minutes an account claimed, all of
    // them if it claimed fewer. The cheat claimed two, so both are picked, and it has no
    // result that matches what it committed to for the one it did not do.
    let checks = rules.checks as usize;
    let lot = |m: &Miner| sim.chain.mining.lot_of(&rules, hour, &m.id()).unwrap();
    assert_eq!(lot(&old).len(), checks);
    assert_eq!(lot(&new).len(), 2.min(checks));
    assert_eq!(lot(&cheat).len(), 2.min(checks));
    assert_eq!(lot(&silent).len(), 1);

    let Call::Answer { proven, .. } = old.answer(&sim, hour) else {
        unreachable!()
    };
    let answer = |account: Key, proven: Vec<minute::Proven>| Call::Answer {
        hour,
        account,
        proven,
    };
    // Not the lot: its minutes in another order, or one of them left out.
    let mut reversed = proven.clone();
    reversed.reverse();
    // A proof that is not this result's.
    let mut swapped = proven.clone();
    swapped[0].proof = proven[1].proof;
    // The cheat does the piece it claimed, late, and answers: the result is not the one its
    // claim committed to.
    let mut redone = cheat.work.borrow()[&hour].clone();
    let lied = c.in_hour(hour * c.minutes + 2);
    redone.record(
        lied,
        piece::work(&cheat.input(&sim, hour * c.minutes + 2), PIECE),
    );
    let cheat_lot = lot(&cheat);
    let late = redone
        .prove_lot(&cheat_lot, |m| {
            piece::work_with_proof(
                &cheat.input(&sim, hour * c.minutes + m as u64),
                PIECE,
                1 << 16,
            )
        })
        .unwrap();
    let nobody = key_of(&sim.local.player_key(199).public_key());
    let outcome = block(
        &mut sim,
        SECOND,
        vec![
            (&old.key, answer(old.id(), reversed)),
            (&old.key, answer(old.id(), proven[..checks - 1].to_vec())),
            (&old.key, answer(old.id(), swapped)),
            (&cheat.key, answer(cheat.id(), late)),
            (&old.key, answer(nobody, Vec::new())),
        ],
    );
    assert_eq!(
        whys(&outcome),
        [
            "mining/not-the-lot",
            "mining/not-the-lot",
            "mining/bad-proof",
            "mining/not-the-committed-result",
            "mining/no-claim",
        ]
    );
    // A refused answer changes nothing: nobody has passed.
    assert!(sim.chain.mining.hours[&hour]
        .claims()
        .all(|(_, c)| !c.passed));

    // The honest answers are taken, once. Anyone may send one: the new account's is sent by
    // another key, as a relay would.
    let good = answer(old.id(), proven);
    let tx = sim.sign(vec![(&old.key, good.clone())]);
    assert_eq!(tx[0].encode().len(), 105 + 8 + 32 + 4 + checks * 513);
    let relayed = new.answer(&sim, hour);
    let outcome = block(
        &mut sim,
        SECOND,
        vec![(&old.key, good.clone()), (&silent.key, relayed)],
    );
    assert_eq!(whys(&outcome), ["", ""]);
    assert_eq!(
        whys(&block(&mut sim, SECOND, vec![(&cheat.key, good)])),
        ["mining/already-answered"]
    );
    // Nothing is final yet: the shares are still provisional.
    assert_eq!(account(&sim, &old.id()).unwrap().fresh, shares[0]);
    assert_eq!(sim.chain.kernel.supply.mined, supply.mined);

    // The hour is made final by the first block of `hour + credit_after`, by execution:
    // the kernel is handed the accounts whose answer was accepted, and nobody sends it.
    let mut outcomes = Vec::new();
    let fin_epoch = hour + clock(&sim).credit_after;
    while clock(&sim).hour_at(sim.time_ms) < fin_epoch {
        assert!(sim.chain.kernel.mining.next_epoch <= hour);
        // The later hours' beacons land as they fall due, or those hours would wait.
        let calls = match sim.chain.mining.due(&sim.chain.config.chain_id) {
            Some(_) => vec![(&old.key, beacon_call(&sim))],
            None => Vec::new(),
        };
        outcomes.push(block(&mut sim, 5 * MINUTE, calls));
    }
    let last = outcomes.last().unwrap();
    let mined: Vec<_> = effects(last)
        .into_iter()
        .filter(|e| matches!(e, Effect::Mined { .. } | Effect::Voided { .. }))
        .collect();
    let eq_credit = sim.chain.kernel.params.treasury_equal_credit;
    let expected_treasury = if eq_credit {
        shares[0] + shares[1]
    } else {
        0
    };
    assert_eq!(
        mined,
        [
            &Effect::Mined {
                epoch: hour,
                miners: shares[0] + shares[1],
                treasury: expected_treasury,
                builders: match mined[0] {
                    Effect::Mined { builders, .. } => *builders,
                    _ => unreachable!(),
                },
                shares: 5,
            },
            &Effect::Voided {
                epoch: hour,
                accounts: 2,
                taken: shares[2] + shares[3],
                owed: 0,
            },
        ]
    );

    // What passed is mined by work, and the treasury is credited one for one if enabled (D-497).
    let k = &sim.chain.kernel;
    let a = account(&sim, &old.id()).unwrap();
    assert_eq!((a.fresh, a.mine), (0, old_mined + shares[0]));
    let a = account(&sim, &new.id()).expect("the account is made by its first check");
    assert_eq!((a.fresh, a.mine, a.checked), (0, shares[1], shares[1]));
    // The account that claimed without the work, and the one nobody answered for, lose the
    // hour: what had landed is taken back and destroyed.
    let a = account(&sim, &cheat.id()).unwrap();
    assert_eq!((a.fresh, a.mine, a.debt), (0, cheat_mined, 0));
    let a = account(&sim, &silent.id()).unwrap();
    assert_eq!((a.fresh, a.mine, a.debt), (0, silent_mined, 0));
    assert_eq!(k.supply.unchecked, 0);
    assert_eq!(k.mining.pending, 0);
    assert_eq!(k.supply.mined, supply.mined + shares[0] + shares[1]);
    if eq_credit {
        assert_eq!(k.supply.treasury_credit, k.supply.mined);
        assert!(k.accounts[&treasury].mine > treasury_mine);
    } else {
        assert_eq!(k.supply.treasury_credit, 0);
        assert_eq!(k.accounts[&treasury].mine, treasury_mine);
    }
    assert_eq!(k.mining.next_epoch, hour + 1);
    mine_kernel::invariants::check_state(k).expect("the kernel's invariants hold");

    // An answer for a finished hour is refused, and the hour's mining state is pruned: its
    // claims and its minutes' inputs leave the state.
    let stale = silent.answer_after(&sim, hour);
    assert_eq!(
        whys(&block(&mut sim, SECOND, vec![(&silent.key, stale)])),
        ["mining/hour-not-proving"]
    );
    assert!(!sim.chain.mining.hours.contains_key(&hour));
    assert!(sim.chain.leaf(&claims_key(hour, &old.id())).is_none());
    assert!(sim.chain.leaf(&opened_key(hour * c.minutes)).is_none());
    let back = sim.chain.restore(&sim.chain.state_bytes()).unwrap();
    assert_eq!(back.root(), sim.chain.root());
}

impl Miner {
    /// An answer for an hour whose lot is no longer in the state: any proven minute.
    fn answer_after(&self, _: &Sim, hour: u64) -> Call {
        let made = piece::work_with_proof(&[3; 32], PIECE, 1 << 16);
        Call::Answer {
            hour,
            account: self.id(),
            proven: vec![minute::Proven {
                minute: 0,
                output: made.y,
                proof: made.proof,
            }],
        }
    }
}

/// The bytes of mining's state with one account's claims of one hour changed in place.
fn tampered(chain: &Chain, account: &Key, change: impl FnOnce(&mut [u8])) -> Mining {
    let mut bytes = chain.mining.encode();
    let at = bytes
        .windows(32)
        .position(|w| w == account)
        .expect("the account has claims");
    // After the account: the length of its claims, then the minutes as bits (eight bytes),
    // whether it passed (one byte), and the commitments.
    change(&mut bytes[at + 36..]);
    Mining::decode(&bytes).expect("the changed bytes are a state")
}

#[test]
fn a_block_built_on_a_false_list_or_a_false_verdict_is_refused_by_every_other_validator() {
    let Mined {
        mut sim,
        hour,
        old,
        cheat,
        ..
    } = mined();
    let c = clock(&sim);
    let good = old.answer(&sim, hour);
    block(&mut sim, SECOND, vec![(&old.key, good)]);

    // A false list. A minute is open with one honest claim. The leader of its closing block
    // holds a state in which an account of its own also claimed: nothing in any block says
    // so. The block it builds carries the state root of its own execution.
    let next = minute_now(&sim) + 1;
    run_to_minute(&mut sim, next);
    let m = minute_now(&sim);
    let honest = Miner::new(sim.local.player_key(160));
    let claim = honest.mine(&sim, m);
    block(&mut sim, SECOND, vec![(&honest.key, claim)]);
    run_to_minute(&mut sim, m + 1);
    block(&mut sim, 3 * SECOND, Vec::new());
    let (block_h, next_h, outcome_h) = sim.build(2 * SECOND, 1, Vec::new()).unwrap();
    assert_eq!(landed(&outcome_h), [(c.hour_of(m), c.in_hour(m), 1)]);
    let mut forger = sim.chain.clone();
    let accomplice = key_of(&sim.local.player_key(161).public_key());
    forger
        .mining
        .claim(
            &c,
            &sim.chain.config.node,
            &Claimed {
                account: &accomplice,
                minute: m,
                newcomer: false,
            },
            &[5; 32],
            sim.time_ms,
        )
        .expect("the forger's own state takes anything");
    let mut false_block = block_h.clone();
    let (next_f, outcome_f) = forger
        .execute(&false_block, &TxOnly(sim.chain.config.chain_id))
        .unwrap();
    assert_eq!(landed(&outcome_f), [(c.hour_of(m), c.in_hour(m), 2)]);
    assert!(next_f.kernel.accounts[&AccountId(accomplice)].fresh > 0);
    false_block.state_root = next_f.root();
    // Every validator that holds the finalized state executes the block and reaches another
    // root: it does not vote. The honest block is voted for.
    assert_ne!(next_f.root(), next_h.root());
    assert!(!votes_for(&sim.chain, &false_block));
    assert!(votes_for(&sim.chain, &block_h));
    // The forger cannot repair it with a transaction either: the accomplice's claim, signed
    // and in the closing block, is too late, and the list is the honest one.
    let late = sim.sign(vec![(
        &sim.local.player_key(161),
        Call::Claim {
            minute: m,
            commitment: [5; 32],
        },
    )]);
    let (_, next_late, outcome_late) = sim.build(2 * SECOND, 1, late).unwrap();
    assert_eq!(whys(&outcome_late), ["mining/minute-closed"]);
    assert_eq!(next_late.kernel.accounts[&AccountId(accomplice)].fresh, 0);
    sim.try_block(2 * SECOND, 1, Vec::new()).unwrap();

    // A false verdict. The leader of the block that makes the hour final holds a state in
    // which the cheat's answer was accepted. Again nothing in a block can say so.
    let fin_epoch = hour + clock(&sim).credit_after;
    while clock(&sim).hour_at(sim.time_ms + 5 * MINUTE) < fin_epoch {
        let calls = match sim.chain.mining.due(&sim.chain.config.chain_id) {
            Some(_) => vec![(&old.key, beacon_call(&sim))],
            None => Vec::new(),
        };
        block(&mut sim, 5 * MINUTE, calls);
    }
    let (block_h, next_h, outcome_h) = sim.build(5 * MINUTE, 1, Vec::new()).unwrap();
    let voided = |o: &Outcome| {
        effects(o).into_iter().find_map(|e| match e {
            Effect::Voided {
                epoch, accounts, ..
            } if *epoch == hour => Some(*accounts),
            _ => None,
        })
    };
    // Honestly: the cheat, and the two nobody answered for in this test, are void.
    assert_eq!(voided(&outcome_h), Some(3));
    let mut forger = sim.chain.clone();
    forger.mining = tampered(&sim.chain, &cheat.id(), |claims| claims[8] = 1);
    assert!(
        forger.mining.hours[&hour]
            .claims_of(&cheat.id())
            .unwrap()
            .passed
    );
    let mut false_block = block_h.clone();
    let (next_f, outcome_f) = forger
        .execute(&false_block, &TxOnly(sim.chain.config.chain_id))
        .unwrap();
    assert_eq!(voided(&outcome_f), Some(2));
    assert!(
        next_f.kernel.accounts[&AccountId(cheat.id())].mine
            > next_h.kernel.accounts[&AccountId(cheat.id())].mine
    );
    false_block.state_root = next_f.root();
    assert!(!votes_for(&sim.chain, &false_block));
    assert!(votes_for(&sim.chain, &block_h));
    // And a validator that restores the forger's state from a snapshot does not hold the
    // chain's state: its root is not the one the finalized block before carries.
    let restored = sim.chain.restore(&forger.state_bytes()).unwrap();
    assert_ne!(restored.root(), sim.chain.root());
}

#[test]
fn a_piece_and_a_beacon_that_do_not_decode_as_group_elements_are_no_transaction() {
    let sim = world(|_| {});
    let made = beacon::compute(&[1; 32], BEACON, 1 << 16);
    let good = Tx::sign(
        &sim.chain.config.chain_id,
        &sim.local.player_key(1),
        0,
        Call::Beacon {
            hour: 5,
            output: Box::new(made.y),
            proof: Box::new(made.proof),
        },
    );
    let bytes = good.encode();
    assert_eq!(bytes.len(), 105 + 8 + 512);
    assert_eq!(Tx::decode(&bytes), Some(good));
    // The result's 256 bytes set to zero: not an element in its one encoding.
    let mut zeroed = bytes.clone();
    zeroed[32 + 8 + 1 + 8..32 + 8 + 1 + 8 + 256].fill(0);
    assert!(Tx::decode(&zeroed).is_none());
    assert!(Elem::from_slice(&[0xff; 256]).is_err());
}

#[test]
fn a_notice_changes_a_parameter_at_its_epoch_and_no_sooner() {
    let mut sim = world(|_| {});
    sim.block(1_000, Vec::new());
    let epoch = |sim: &Sim| sim.chain.kernel.epoch;
    use mine_node::admin::{Call as AdminCall, Proposal, ADMIN_DELAY_MS};
    let members = [
        sim.local.admin_key(0),
        sim.local.admin_key(1),
        sim.local.admin_key(2),
    ];
    let p = sim.chain.kernel.params.clone();
    let at = epoch(&sim) + 7 * p.day_epochs + 1;
    let proposal = Proposal {
        serial: 0,
        expires_ms: sim.time_ms + ADMIN_DELAY_MS,
        action: mine_kernel::ChainInput::Notice {
            change: Change::FirstGrantsADay(7),
            epoch: at,
        },
        release: None,
        emergency_reason: None,
    };
    let id = proposal.id();
    let outcome = block(
        &mut sim,
        1_000,
        vec![(
            &members[0],
            Call::Admin(AdminCall::Propose(Box::new(proposal))),
        )],
    );
    assert_eq!(whys(&outcome), [""]);
    assert!(sim.chain.kernel.notices.is_empty());
    let outcome = block(
        &mut sim,
        1_000,
        vec![
            (&members[0], Call::Admin(AdminCall::Approve(id))),
            (&members[1], Call::Admin(AdminCall::Approve(id))),
            (&members[2], Call::Admin(AdminCall::Approve(id))),
        ],
    );
    assert_eq!(whys(&outcome), ["admin/duplicate-vote", "", ""]);
    assert_eq!(sim.chain.kernel.notices.len(), 1);
    // The parameter stands until the epoch, and changes with it. The state read back from a
    // snapshot's bytes holds the notice while it waits and the new value after.
    while epoch(&sim) < at - 1 {
        sim.block(p.epoch_ms, Vec::new());
    }
    assert_eq!(
        sim.chain.kernel.params.first_grants_a_day,
        p.first_grants_a_day
    );
    let back = sim.chain.restore(&sim.chain.state_bytes()).unwrap();
    assert_eq!(back.kernel, sim.chain.kernel);
    assert_eq!(back.root(), sim.chain.root());
    sim.block(p.epoch_ms, Vec::new());
    assert_eq!(sim.chain.kernel.params.first_grants_a_day, 7);
    assert!(sim.chain.kernel.notices.is_empty());
    let back = sim.chain.restore(&sim.chain.state_bytes()).unwrap();
    assert_eq!(back.kernel.params.first_grants_a_day, 7);
    assert_eq!(back.root(), sim.chain.root());
}

#[test]
fn a_bare_notice_is_refused_across_registry_stages() {
    let mut sim = world(|_| {});
    // The test sets the stage by hand, which no block does: the root kept block by block
    // is not compared here.
    sim.check_root = false;
    sim.block(1_000, Vec::new());
    let operator = sim.local.validator_key(0);
    let at = sim.chain.kernel.epoch + 7 * sim.chain.kernel.params.day_epochs + 1;
    let notice = |n: u32| Call::Notice {
        change: Change::FirstGrantsADay(n),
        epoch: at,
    };
    // An operator cannot use the historical call at any registry stage.
    sim.chain.registry.stage = Stage::SharedKey;
    let outcome = block(&mut sim, 1_000, vec![(&operator, notice(5))]);
    assert_eq!(whys(&outcome), ["admin/queue-required"]);
    sim.chain.registry.stage = Stage::Home;
    let outcome = block(&mut sim, 1_000, vec![(&operator, notice(5))]);
    assert_eq!(whys(&outcome), ["admin/queue-required"]);
    // Mining is not gated by the stage: a claim is taken at every stage, since no operator
    // asserts anything about it.
    sim.chain.registry.stage = Stage::Open;
    let miner = Miner::new(sim.local.player_key(150));
    let claim = miner.mine(&sim, minute_now(&sim));
    assert_eq!(
        whys(&block(&mut sim, 1_000, vec![(&miner.key, claim)])),
        [""]
    );
}

impl Miner {
    /// The first check of a new account: the piece of `minute` again, with its proof.
    fn first(&self, sim: &Sim, minute: u64) -> Call {
        let p = piece::work_with_proof(&self.input(sim, minute), PIECE, 1 << 16);
        Call::First {
            account: self.id(),
            minute,
            output: Box::new(p.y),
            proof: Box::new(p.proof),
        }
    }
}

fn first_checked(outcome: &Outcome) -> Vec<(Key, u128, u8)> {
    effects(outcome)
        .into_iter()
        .filter_map(|e| match e {
            Effect::FirstChecked {
                account,
                landed,
                minutes,
            } => Some((account.0, *landed, *minutes)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_new_account_lands_its_first_minute_once_it_proves_that_minute_whole_and_only_then() {
    let mut sim = world(|_| {});
    block(&mut sim, SECOND, Vec::new());
    let m = minute_now(&sim);
    let c = clock(&sim);
    let hour = c.hour_of(m);
    let new = Miner::new(sim.local.newcomer_key(3));
    let liar = Miner::new(sim.local.newcomer_key(4));
    let slow = Miner::new(sim.local.newcomer_key(5));
    let second = Miner::new(sim.local.newcomer_key(6));
    let old = Miner::new(sim.local.player_key(150));

    // The liar claims with a commitment to a result it did not work for its own input: the
    // delay of something else.
    let nothing = piece::work_with_proof(&[7; 32], PIECE, 1 << 16);
    let claims = vec![
        (&new.key, new.mine(&sim, m)),
        (
            &liar.key,
            Call::Claim {
                minute: m,
                commitment: minute::commitment(&nothing.y),
            },
        ),
        (&slow.key, slow.mine(&sim, m)),
        (&second.key, second.mine(&sim, m)),
        (&old.key, old.mine(&sim, m)),
    ];
    assert!(block(&mut sim, SECOND, claims)
        .receipts
        .iter()
        .all(|r| r.ok));

    // Before the minute's list is fixed there is no share to land: refused at the mempool and
    // in a block.
    let early = new.first(&sim, m);
    assert_eq!(
        sim.chain.admits(&new.id(), &early),
        Err("mining/minute-not-fixed")
    );
    assert_eq!(
        whys(&block(&mut sim, SECOND, vec![(&new.key, early)])),
        ["mining/minute-not-fixed"]
    );

    // The next minute's claims, before the first check: new and second claim it too.
    run_to_minute(&mut sim, m + 1);
    let claims = vec![
        (&new.key, new.mine(&sim, m + 1)),
        (&slow.key, slow.mine(&sim, m + 1)),
        (&second.key, second.mine(&sim, m + 1)),
    ];
    assert!(block(&mut sim, SECOND, claims)
        .receipts
        .iter()
        .all(|r| r.ok));
    // Minute m's list is fixed: every new account's share waits (decision 71).
    while sim.chain.mining.next_minute <= m {
        block(&mut sim, SECOND, Vec::new());
    }
    let each = sim.chain.kernel.params.minute_pool(hour) / 5;
    assert!(account(&sim, &new.id()).is_none());
    let pending = sim.chain.kernel.mining.pending;
    assert_eq!(pending, 4 * each);

    // The first check, sent by another key as a relay would: the next block lands the share.
    let pass = new.first(&sim, m);
    assert_eq!(sim.chain.admits(&old.id(), &pass), Ok(()));
    let tx = sim.sign(vec![(&old.key, pass.clone())]);
    assert_eq!(tx[0].encode().len(), 105 + 32 + 8 + 2 * 256);
    let outcome = block(&mut sim, SECOND, vec![(&old.key, pass.clone())]);
    assert_eq!(whys(&outcome), [""]);
    assert_eq!(first_checked(&outcome), [(new.id(), each, 1)]);
    let a = account(&sim, &new.id()).expect("the first check makes the account");
    assert_eq!((a.fresh, a.mine, a.checked), (each, each, each));
    assert_eq!(sim.chain.kernel.mining.pending, pending - each);
    // Nothing is mined by it: the hour's check still decides.
    assert_eq!(sim.chain.kernel.supply.unchecked, each + each);

    // Replayed, by anyone, it is refused: the account has passed a check.
    assert_eq!(
        sim.chain.sendable(&new.id(), &pass),
        Err("mining/already-checked")
    );
    assert_eq!(
        whys(&block(&mut sim, SECOND, vec![(&new.key, pass)])),
        ["mining/already-checked"]
    );

    // A false key fails: what it committed to is not the delay of its own input. Nor can it
    // take another account's proof, or prove a result it did not commit to.
    let lie = Call::First {
        account: liar.id(),
        minute: m,
        output: Box::new(nothing.y),
        proof: Box::new(nothing.proof),
    };
    assert_eq!(sim.chain.admits(&liar.id(), &lie), Err("mining/bad-proof"));
    let borrowed = match slow.first(&sim, m) {
        Call::First { output, proof, .. } => Call::First {
            account: liar.id(),
            minute: m,
            output,
            proof,
        },
        _ => unreachable!(),
    };
    let late_work = liar.first(&sim, m);
    let outcome = block(
        &mut sim,
        SECOND,
        vec![
            (&liar.key, lie),
            (&liar.key, borrowed),
            (&liar.key, late_work),
        ],
    );
    assert_eq!(
        whys(&outcome),
        [
            "mining/bad-proof",
            "mining/not-the-committed-result",
            "mining/not-the-committed-result",
        ]
    );
    assert!(account(&sim, &liar.id()).is_none());

    // Minute m + 1 closes: the checked account's share lands as it closes (decision 68); the
    // others wait. A first check must prove the first minute claimed, and covers at most two.
    run_to_minute(&mut sim, m + 2);
    let claims = vec![(&slow.key, slow.mine(&sim, m + 2))];
    assert!(block(&mut sim, SECOND, claims)
        .receipts
        .iter()
        .all(|r| r.ok));
    while sim.chain.mining.next_minute <= m + 1 {
        block(&mut sim, SECOND, Vec::new());
    }
    let next = sim.chain.kernel.params.minute_pool(c.hour_of(m + 1)) / 3;
    assert_eq!(account(&sim, &new.id()).unwrap().fresh, each + next);
    let (wrong, right) = (second.first(&sim, m + 1), second.first(&sim, m));
    let outcome = block(
        &mut sim,
        SECOND,
        vec![(&second.key, wrong), (&second.key, right)],
    );
    assert_eq!(whys(&outcome), ["mining/not-the-first-minute", ""]);
    assert_eq!(first_checked(&outcome), [(second.id(), each + next, 2)]);
    // Three minutes credited: too late for a first check; it waits for its hour's check.
    run_to_minute(&mut sim, m + 3);
    while sim.chain.mining.next_minute <= m + 2 {
        block(&mut sim, SECOND, Vec::new());
    }
    let late = slow.first(&sim, m);
    let outcome = block(&mut sim, SECOND, vec![(&slow.key, late)]);
    assert_eq!(whys(&outcome), ["mining/first-check-too-late"]);
    assert!(account(&sim, &slow.id()).is_none());
    mine_kernel::invariants::check_state(&sim.chain.kernel).expect("the kernel's invariants hold");
    let back = sim.chain.restore(&sim.chain.state_bytes()).unwrap();
    assert_eq!(back.root(), sim.chain.root());
}

/// Review of decision 138: a first check is anyone's to send, so one valid answer copied under
/// many signers would each be verified (the delay's proof, the costliest check a validator
/// makes) and take a place in the answers' lane. One a block is carried for an account: a
/// copy after it is refused before its proof is checked, and a proposer picks one.
#[test]
fn a_first_check_copied_by_other_signers_is_carried_once_a_block_and_picked_once() {
    use mine_node::mempool::Mempool;
    let mut sim = world(|_| {});
    block(&mut sim, SECOND, Vec::new());
    let m = minute_now(&sim);
    let new = Miner::new(sim.local.newcomer_key(3));
    let others: Vec<_> = (150..153).map(|i| sim.local.player_key(i)).collect();
    let claim = new.mine(&sim, m);
    assert!(block(&mut sim, SECOND, vec![(&new.key, claim)])
        .receipts
        .iter()
        .all(|r| r.ok));
    run_to_minute(&mut sim, m + 1);
    while sim.chain.mining.next_minute <= m {
        block(&mut sim, SECOND, Vec::new());
    }
    let pass = new.first(&sim, m);
    // The mempool takes each copy (each signer's own), and a proposer picks one.
    let mut pool = Mempool::default();
    let height = sim.chain.head.height;
    for tx in sim.sign(others.iter().map(|k| (k, pass.clone())).collect()) {
        assert!(pool.admit(tx, &sim.chain, height));
    }
    let picked = pool.pick(&sim.chain);
    assert_eq!(
        picked
            .iter()
            .filter(|tx| matches!(tx.call, Call::First { .. }))
            .count(),
        1
    );
    // A block that carries three anyway: the first lands, the copies are refused by the node.
    let outcome = block(
        &mut sim,
        SECOND,
        others.iter().map(|k| (k, pass.clone())).collect(),
    );
    assert_eq!(
        whys(&outcome),
        [
            "",
            "mining/first-already-in-block",
            "mining/first-already-in-block"
        ]
    );
    assert_eq!(first_checked(&outcome).len(), 1);
}
