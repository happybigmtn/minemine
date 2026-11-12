//! Mining and notices reach the kernel through blocks.
//!
//! A test network with the mining layer beside it (`mining::Feed`). Scripted miners do real
//! pieces of work, claim them, and prove the pieces their lot picks; a seated operator carries
//! what the mining layer decided into blocks as `Call::Minute` and `Call::Check`, and the kernel
//! lands the shares as bound MINE that is provisional until the hour's check (GDD 9.1;
//! decisions 66 to 68 and 71). What is stubbed is said in `src/mining.rs`: the validators take
//! the operator's word for the mining layer's results.
use commonware_cryptography::{ed25519, Signer as _};
use draupnir_mining::{entropy::beacon, miner::HourWork, params::Params as MiningParams, piece};
use mine_core::Hash;
use mine_kernel::{AccountId, Change, HourCheck, MinuteShares, MINE};
use mine_node::{
    exec::Outcome,
    local::Local,
    mining::Feed,
    sim::Sim,
    types::{key_of, Call, Key},
};
use mine_registry::registry::Stage;

const MINUTE: u64 = 60_000;
/// Squarings in a test's piece and beacon: more than 127, below which a proof proves nothing.
const PIECE: u64 = 136;
const BEACON: u64 = 150;

fn sim() -> Sim {
    let mut sim = Sim::new(Local {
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
    });
    sim.check_root = true;
    sim
}

/// The mining layer of the simulator's chain: its hours are the kernel's epochs.
fn feed(sim: &Sim) -> Feed {
    let mut params = MiningParams::recommended(
        sim.chain.config.chain_id,
        sim.chain.kernel.params.genesis_ms,
    );
    params.piece_squarings = PIECE;
    params.beacon_squarings = BEACON;
    Feed::new(params)
}

fn key(k: &ed25519::PrivateKey) -> Key {
    key_of(&k.public_key())
}

struct World {
    sim: Sim,
    feed: Feed,
    /// Calls the feed has made and no block has carried yet.
    waiting: Vec<Call>,
    outcomes: Vec<Outcome>,
}

impl World {
    fn new() -> World {
        let sim = sim();
        let feed = feed(&sim);
        World {
            sim,
            feed,
            waiting: Vec::new(),
            outcomes: Vec::new(),
        }
    }

    fn epoch(&self) -> u64 {
        self.sim.chain.kernel.epoch
    }

    /// One block `dt` after the last, carrying up to a lane's worth of the feed's waiting
    /// calls signed by validator 0, which holds a place. The feed is then told of the block.
    fn block(&mut self, dt: u64) -> Outcome {
        let lane = self.sim.chain.kernel.params.mining_lane as usize;
        let take = self.waiting.len().min(lane);
        let operator = self.sim.local.validator_key(0);
        let calls: Vec<_> = self.waiting.drain(..take).map(|c| (&operator, c)).collect();
        let txs = self.sim.sign(calls);
        let outcome = self.sim.block(dt, txs);
        assert!(
            outcome.receipts.iter().all(|r| r.ok),
            "{:?}",
            outcome.receipts
        );
        let seed: Hash = self
            .sim
            .chain
            .seeds
            .values()
            .next_back()
            .copied()
            .unwrap_or_default();
        let made = self
            .feed
            .block(self.sim.chain.head.time_ms, &seed)
            .expect("the chain's blocks are in order");
        self.waiting.extend(made);
        self.outcomes.push(outcome.clone());
        outcome
    }

    /// A block a minute until the kernel's epoch is `epoch`.
    fn run_to_epoch(&mut self, epoch: u64) {
        while self.epoch() < epoch {
            self.block(MINUTE);
        }
    }

    /// An honest device: does the pieces of `minutes` of `hour` and claims them.
    fn mine(&mut self, who: &Key, hour: u64, minutes: &[u8]) -> HourWork {
        let mut work = HourWork::new(hour);
        for &m in minutes {
            let input = self
                .feed
                .mining()
                .piece_input(hour * 60 + m as u64, who)
                .expect("the minute opened");
            work.record(m, piece::work(&input, PIECE));
        }
        let claim = work.claim([7; 32]).expect("something was done");
        self.feed.claim(who, &claim).expect("the claim is in order");
        work
    }

    /// The device answers its lot: the picked pieces again, with their proofs.
    fn prove(&mut self, who: &Key, work: &HourWork) {
        let lot = self
            .feed
            .mining()
            .lot_of(work.hour(), who)
            .expect("the lot is drawn");
        let check = work
            .answer(&lot, |m| {
                let input = self
                    .feed
                    .mining()
                    .piece_input(work.hour() * 60 + m as u64, who)
                    .expect("the minute opened");
                piece::work_with_proof(&input, PIECE, 1 << 16)
            })
            .expect("the device did what it claimed");
        self.feed.check(who, &check).expect("the proofs hold");
    }

    fn account(&self, who: &Key) -> Option<&mine_kernel::Account> {
        self.sim.chain.kernel.accounts.get(&AccountId(*who))
    }
}

#[test]
fn a_scripted_miners_shares_land_by_the_minute_and_are_checked_by_the_hour() {
    let mut w = World::new();
    // A miner that has passed a check before (it mined the bootstrap's hours), a new account,
    // and a miner that claims a minute it did not do.
    let old = key(&w.sim.local.player_key(150));
    let new = key(&w.sim.local.newcomer_key(3));
    let cheat = key(&w.sim.local.player_key(151));
    assert!(w.account(&old).unwrap().checked > 0);
    assert!(w.account(&new).is_none());
    let old_mined = w.account(&old).unwrap().mined;
    let cheat_mined = w.account(&cheat).unwrap().mined;
    let supply = w.sim.chain.kernel.supply;
    let treasury = AccountId(w.sim.chain.kernel.params.keys.treasury.0);
    let treasury_mine = w.sim.chain.kernel.accounts[&treasury].mine;

    // The hour mined is the first whole hour of the network.
    let hour = w.epoch() + 1;
    w.run_to_epoch(hour);
    for _ in 0..8 {
        w.block(MINUTE);
    }
    // Minutes 0 to 5 have opened. The old miner did all six, the new account three of them.
    let work_old = w.mine(&old, hour, &[0, 1, 2, 3, 4, 5]);
    let work_new = w.mine(&new, hour, &[0, 1, 2]);
    // The cheat did minute 0 and claims minute 5 with an output it made up.
    let mut work_cheat = w.mine(&cheat, hour, &[0]);
    work_cheat.record(5, piece::work(&[9; 32], PIECE));
    let claim = work_cheat.claim([7; 32]).unwrap();
    w.feed
        .claim(&cheat, &claim)
        .expect("a later claim replaces");

    // Nothing lands while claims are open: the hour after may still catch up.
    w.run_to_epoch(hour + 1);
    w.block(MINUTE);
    assert!(w.waiting.is_empty());
    assert_eq!(w.sim.chain.kernel.supply.unchecked, 0);

    // Claims close with the first block of the second hour after. Six minutes land, four a
    // block: the mining lane.
    w.run_to_epoch(hour + 2);
    assert_eq!(w.waiting.len(), 6, "{:?}", w.waiting);
    w.block(1_000);
    assert_eq!(w.waiting.len(), 2);
    w.block(1_000);
    assert!(w.waiting.is_empty());
    let pool = w.sim.chain.kernel.params.minute_pool(hour);
    assert_eq!(pool, 250 * MINE);
    // Minute 0 had three accounts, minutes 1 and 2 two, 3 and 4 one, minute 5 two.
    let share_old = pool / 3 + 2 * (pool / 2) + 2 * pool + pool / 2;
    let share_new = pool / 3 + 2 * (pool / 2);
    let share_cheat = pool / 3 + pool / 2;
    // The old miner's shares landed at once, bound and provisional. The cheat's did too: it
    // has passed a check before. The new account's wait for its first check (decision 71).
    assert_eq!(w.account(&old).unwrap().fresh, share_old);
    assert_eq!(w.account(&old).unwrap().mined, old_mined);
    assert_eq!(w.account(&cheat).unwrap().fresh, share_cheat);
    assert!(w.account(&new).is_none());
    let k = &w.sim.chain.kernel;
    assert_eq!(k.supply.unchecked, share_old + share_cheat);
    assert_eq!(k.mining.pending, share_new);
    assert_eq!(k.supply.mined, supply.mined, "nothing is mined by work yet");

    // The beacon lands; each claim's lot is drawn; the honest devices prove their pieces. The
    // cheat's lot picks both of its two minutes, and it has no proof of minute 5.
    // Beacons land in the order of their hours: first the one of the hour the network began
    // in, which nobody mined, then this hour's.
    let mut landed = Vec::new();
    while let Some((due, seed)) = w.feed.mining().beacon_due() {
        let b = beacon::compute(&seed, BEACON, 1 << 16);
        let made = w
            .feed
            .beacon(due, &b.y, &b.proof)
            .expect("the beacon is right");
        w.waiting.extend(made);
        landed.push(due);
    }
    assert_eq!(landed, [hour - 1, hour]);
    assert_eq!(w.feed.mining().lot_of(hour, &cheat).unwrap().len(), 2);
    w.prove(&old, &work_old);
    w.prove(&new, &work_new);

    // A check sent before the hour may be made final is refused by the kernel.
    let operator = w.sim.local.validator_key(0);
    let early = Call::Check(HourCheck {
        epoch: hour,
        passed: vec![AccountId(old)],
    });
    let txs = w.sim.sign(vec![(&operator, early)]);
    let outcome = w.sim.block(1_000, txs);
    assert_eq!(outcome.receipts[0].why, "kernel/BadCheck");

    // The hour is credited at the close of the second hour after it: the check is sent.
    w.run_to_epoch(hour + 3);
    // The hour the network began in is made final too, with nobody passed, in its order.
    assert_eq!(w.waiting.len(), 2);
    assert_eq!(
        w.waiting[0],
        Call::Check(HourCheck {
            epoch: hour - 1,
            passed: Vec::new(),
        })
    );
    let Call::Check(check) = &w.waiting[1] else {
        panic!("{:?}", w.waiting);
    };
    let mut passed = vec![AccountId(old), AccountId(new)];
    passed.sort();
    assert_eq!((check.epoch, &check.passed), (hour, &passed));
    w.block(1_000);

    // What passed is mined by work: bound MINE, checked. The treasury is credited one for one.
    let k = &w.sim.chain.kernel;
    let a = w.account(&old).unwrap();
    assert_eq!((a.fresh, a.mined), (0, old_mined + share_old));
    let a = w
        .account(&new)
        .expect("the account is made by its first check");
    assert_eq!((a.fresh, a.mined, a.mine), (0, share_new, 0));
    assert_eq!(a.checked, share_new);
    // What did not pass is void: the cheat's provisional MINE is taken back and destroyed.
    let a = w.account(&cheat).unwrap();
    assert_eq!((a.fresh, a.mined, a.debt), (0, cheat_mined, 0));
    assert_eq!(k.supply.unchecked, 0);
    assert_eq!(k.mining.pending, 0);
    assert_eq!(k.supply.mined, supply.mined + share_old + share_new);
    assert_eq!(k.supply.treasury_credit, k.supply.mined);
    let kept = 10_000 - k.params.treasury_shares.total() as u128;
    let credited = (share_old + share_new) * kept / 10_000;
    let now = k.accounts[&treasury].mine;
    assert!(
        now >= treasury_mine + credited && now <= treasury_mine + credited + 8,
        "the treasury keeps what its fixed shares leave"
    );
    assert_eq!(k.mining.next_epoch, hour + 1);
    mine_kernel::invariants::check_state(k).expect("the kernel's invariants hold");

    // Mined MINE is a buy-in at a public table and cannot be sent.
    let new_key = w.sim.local.newcomer_key(3);
    let send = Call::Kernel(mine_kernel::TxBody::Transfer {
        to: AccountId(old),
        asset: mine_kernel::Asset::Mine,
        amount: MINE,
        tag: 0,
    });
    let enter = w.sim.enter(&new_key, 0, 0);
    let txs = w.sim.sign(vec![(&new_key, send), (&new_key, enter)]);
    let outcome = w.sim.block(1_000, txs);
    assert_eq!(outcome.receipts[0].why, "kernel/Insufficient");
    assert!(outcome.receipts[1].ok, "{:?}", outcome.receipts[1]);
    assert_eq!(w.account(&new).unwrap().mined, share_new - MINE);
}

#[test]
fn a_minute_and_a_check_are_taken_once_from_a_seated_operator_and_four_to_a_block() {
    let mut w = World::new();
    let hour = w.epoch();
    w.block(MINUTE);
    w.block(MINUTE);
    let operator = w.sim.local.validator_key(0);
    let player = w.sim.local.player_key(150);
    let minute = |minute: u8| {
        Call::Minute(MinuteShares {
            epoch: hour,
            minute,
            accounts: vec![AccountId(key(&player))],
        })
    };
    // A key that holds no place is refused, whatever it says.
    let txs = w.sim.sign(vec![(&player, minute(0))]);
    assert_eq!(w.sim.block(1_000, txs).receipts[0].why, "node/not-seated");
    assert_eq!(w.sim.chain.kernel.supply.unchecked, 0);
    // From an operator the minute lands, once: a second copy is the kernel's to refuse.
    let txs = w.sim.sign(vec![(&operator, minute(0))]);
    assert!(w.sim.block(1_000, txs).receipts[0].ok);
    assert_eq!(w.sim.chain.kernel.supply.unchecked, 250 * MINE);
    let txs = w.sim.sign(vec![(&operator, minute(0))]);
    assert_eq!(w.sim.block(1_000, txs).receipts[0].why, "kernel/BadMinute");
    // A minute that has not closed, and accounts out of order, are refused.
    let txs = w.sim.sign(vec![(&operator, minute(30))]);
    assert_eq!(w.sim.block(1_000, txs).receipts[0].why, "kernel/BadMinute");
    let mut two = vec![AccountId([9; 32]), AccountId([3; 32])];
    let unsorted = Call::Minute(MinuteShares {
        epoch: hour,
        minute: 1,
        accounts: two.clone(),
    });
    let txs = w.sim.sign(vec![(&operator, unsorted)]);
    assert_eq!(w.sim.block(1_000, txs).receipts[0].why, "kernel/BadMinute");
    two.sort();
    // A block with more mining items than the lane holds is not a valid block.
    let five: Vec<_> = (0..5)
        .map(|i| {
            let call = Call::Check(HourCheck {
                epoch: hour + i,
                passed: Vec::new(),
            });
            (&operator, call)
        })
        .collect();
    let txs = w.sim.sign(five);
    let refused = w.sim.try_block(1_000, 1, txs).unwrap_err();
    assert!(refused.contains("lane"), "{refused}");
    // The calls have one byte form.
    for call in [
        minute(7),
        Call::Check(HourCheck {
            epoch: 3,
            passed: two,
        }),
        Call::Notice {
            change: Change::RakeSplit {
                places_bps: 60,
                stakers_bps: 40,
            },
            epoch: 9,
        },
    ] {
        let tx = &w.sim.sign(vec![(&operator, call)])[0];
        let mut bytes = mine_node::codec::Writer::default();
        tx.write(&mut bytes);
        let back = mine_node::types::Tx::read(&mut mine_node::codec::Reader::new(&bytes.0));
        assert_eq!(back.as_ref(), Some(tx));
    }
}

#[test]
fn a_notice_changes_a_parameter_at_its_epoch_and_no_sooner() {
    let mut w = World::new();
    w.block(1_000);
    let operator = w.sim.local.validator_key(0);
    let player = w.sim.local.player_key(0);
    let p = w.sim.chain.kernel.params.clone();
    let week = 7 * p.day_epochs;
    let notice = |change: Change, epoch: u64| Call::Notice { change, epoch };
    let grants = Change::FirstGrantsADay(7);
    let at = w.epoch() + week + 1;
    // Only an operator that holds a place may announce, and not sooner than the notice the
    // parameter needs: seven days for the count of grants, thirty for the rake's split.
    let txs = w.sim.sign(vec![
        (&player, notice(grants, at)),
        (&operator, notice(grants, w.epoch() + week - 1)),
        (
            &operator,
            notice(
                Change::RakeSplit {
                    places_bps: 60,
                    stakers_bps: 40,
                },
                at,
            ),
        ),
        (&operator, notice(grants, at)),
    ]);
    let outcome = w.sim.block(1_000, txs);
    let why: Vec<&str> = outcome.receipts.iter().map(|r| r.why.as_str()).collect();
    assert_eq!(
        why,
        [
            "node/not-seated",
            "kernel/BadNotice",
            "kernel/BadNotice",
            ""
        ]
    );
    assert_eq!(w.sim.chain.kernel.notices.len(), 1);
    // The same notice again is refused while it waits.
    let txs = w.sim.sign(vec![(&operator, notice(grants, at))]);
    let outcome = w.sim.block(1_000, txs);
    assert_eq!(outcome.receipts[0].why, "node/notice-already-waiting");
    // The parameter stands until the epoch, and changes with it. The state read back from a
    // snapshot's bytes holds the notice while it waits and the new value after.
    while w.epoch() < at - 1 {
        w.sim.block(3_600_000, Vec::new());
    }
    assert_eq!(
        w.sim.chain.kernel.params.first_grants_a_day,
        p.first_grants_a_day
    );
    let back = w.sim.chain.restore(&w.sim.chain.state_bytes()).unwrap();
    assert_eq!(back.kernel, w.sim.chain.kernel);
    assert_eq!(back.root(), w.sim.chain.root());
    w.sim.block(3_600_000, Vec::new());
    assert_eq!(w.sim.chain.kernel.params.first_grants_a_day, 7);
    assert!(w.sim.chain.kernel.notices.is_empty());
    let back = w.sim.chain.restore(&w.sim.chain.state_bytes()).unwrap();
    assert_eq!(back.kernel.params.first_grants_a_day, 7);
    assert_eq!(back.root(), w.sim.chain.root());
}

#[test]
fn mining_results_and_notices_are_taken_only_from_a_project_place_while_the_project_runs_alone() {
    // A minute's list and an hour's check mint MINE, and the chain does not yet verify the
    // claims, the lot and the proofs behind them: it takes an operator's word. That trust is
    // allowed only where the design already says the project alone could do anything (GDD 10.6:
    // the stages Home and Spread), and only to the project's own places.
    let mut w = World::new();
    let hour = w.epoch();
    w.block(MINUTE);
    w.block(MINUTE);
    let operator = w.sim.local.validator_key(0);
    let account = AccountId(key(&w.sim.local.player_key(150)));
    let calls = |minute: u8| {
        vec![
            Call::Minute(MinuteShares {
                epoch: hour,
                minute,
                accounts: vec![account],
            }),
            Call::Check(HourCheck {
                epoch: hour,
                passed: vec![account],
            }),
            Call::Notice {
                change: Change::FirstGrantsADay(7),
                epoch: hour + 1_000,
            },
        ]
    };
    let send = |w: &mut World, minute: u8| -> Vec<String> {
        let signed: Vec<_> = calls(minute).into_iter().map(|c| (&operator, c)).collect();
        let txs = w.sim.sign(signed);
        let outcome = w.sim.block(1_000, txs);
        outcome.receipts.iter().map(|r| r.why.clone()).collect()
    };
    let before = w.sim.chain.kernel.clone();

    // A place an outside operator holds: one operator's word is not the project's.
    let id = key(&operator);
    w.sim.chain.registry.operators.get_mut(&id).unwrap().project = false;
    assert_eq!(send(&mut w, 0), ["node/not-a-project-place"; 3]);
    w.sim.chain.registry.operators.get_mut(&id).unwrap().project = true;

    // From the shared key on the project cannot decide alone, and neither can its place.
    for stage in [Stage::SharedKey, Stage::Minority, Stage::Open] {
        w.sim.chain.registry.stage = stage;
        assert_eq!(
            send(&mut w, 0),
            [
                "node/mining-not-verified",
                "node/mining-not-verified",
                "node/notice-needs-a-vote"
            ],
            "{stage:?}"
        );
    }
    let k = &w.sim.chain.kernel;
    assert_eq!(k.supply.unchecked, before.supply.unchecked);
    assert_eq!(k.mining, before.mining);
    assert_eq!(k.notices, before.notices);
    assert_eq!(k.accounts[&account], before.accounts[&account]);

    // At the first two stages a project place is taken at its word, and the kernel holds what
    // it says to its own rules (the check is early).
    for (minute, stage) in [(0, Stage::Home), (1, Stage::Spread)] {
        w.sim.chain.registry.stage = stage;
        let why = send(&mut w, minute);
        assert_eq!(why[..2], ["", "kernel/BadCheck"], "{stage:?}");
    }
    assert_eq!(w.sim.chain.kernel.supply.unchecked, 2 * 250 * MINE);
}
