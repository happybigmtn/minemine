//! The state machine driven block by block, with real seeds from a threshold key.
use crate::{
    local::Local,
    seal,
    state::{Event, Params, Stage, State, RAKE_BPS},
    types::{round, Address, Block, Scheme, Seed, Tx, TxBody, CONSENSUS_NAMESPACE, MINE},
};
use commonware_codec::Encode;
use commonware_cryptography::{
    bls12381::primitives::{ops::threshold, variant::MinSig},
    ed25519, Signer as _,
};
use commonware_parallel::Sequential;
use commonware_utils::union;
use mine_core::{replay, Action, Json};
use mine_roulette::Roulette;
use rand::{rngs::StdRng, SeedableRng};

const SEATS: usize = 8;

fn local() -> Local {
    Local { validators: 4, bots: 16, base_port: 0, seed_delay: 2, view_ms: 200 }
}

/// The seed consensus would produce for `view`: a quorum of partial signatures, recovered.
fn seed(view: u64) -> Seed {
    let (sharing, shares) = local().deal();
    let namespace = union(CONSENSUS_NAMESPACE, b"_SEED");
    let message = round(view).encode();
    let partials: Vec<_> = shares.iter().take(3).map(|s| threshold::sign_message::<MinSig>(s, &namespace, &message)).collect();
    let signature = threshold::recover::<MinSig, _>(&sharing, &partials, &Sequential).expect("a quorum recovers the signature");
    Seed::new(round(view), signature)
}

struct Chain {
    state: State,
    params: Params,
    keys: Vec<ed25519::PrivateKey>,
    nonces: Vec<u64>,
    events: Vec<Event>,
    roots: Vec<[u8; 32]>,
    blocks: Vec<Block>,
}

impl Chain {
    fn new() -> Chain {
        let l = local();
        Chain {
            state: l.genesis(),
            params: l.params(),
            keys: (0..SEATS).map(|i| l.bot_key(i)).collect(),
            nonces: vec![0; SEATS],
            events: Vec::new(),
            roots: Vec::new(),
            blocks: Vec::new(),
        }
    }

    fn address(&self, who: usize) -> Address {
        self.keys[who].public_key().as_ref().try_into().unwrap()
    }

    fn tx(&mut self, who: usize, body: TxBody) -> Tx {
        let tx = Tx::sign(&self.keys[who], self.nonces[who], body);
        self.nonces[who] += 1;
        tx
    }

    /// One block `views` views after the last and `ms` later, carrying `txs`.
    fn block(&mut self, views: u64, ms: u64, txs: Vec<Tx>) -> Vec<Event> {
        let view = self.state.view + views;
        let first = self.state.view.max(1);
        let block = Block {
            parent: crate::types::genesis_digest(),
            height: self.state.height + 1,
            view,
            parent_view: self.state.view,
            timestamp: self.state.timestamp.max(1_000_000) + ms,
            seeds: (first..view).map(seed).collect(),
            state_root: [0; 32],
            txs,
        };
        let events = self.state.execute(&self.params, &block).expect("the block is valid");
        assert_eq!(self.state.held(), self.state.supply, "MINE is neither made nor lost");
        self.roots.push(self.state.root());
        self.blocks.push(block);
        self.events.extend(events.clone());
        events
    }

    fn open_and_fill(&mut self, sealed: bool) {
        let open = self.tx(0, TxBody::OpenTable { game: "roulette".into(), buy_in: MINE, seats: SEATS as u8, sealed, options: "{}".into() });
        self.block(1, 200, vec![open]);
        let joins = (0..SEATS).map(|i| self.tx(i, TxBody::Join { table: 1, name: format!("P{i}") })).collect();
        self.block(1, 200, joins);
    }

    fn stage(&self) -> Stage {
        self.state.tables[&1].stage.clone()
    }

    fn refusals(events: &[Event]) -> Vec<String> {
        events.iter().filter_map(|e| match e {
            Event::Tx { ok: false, why, .. } => Some(why.clone()),
            _ => None,
        }).collect()
    }
}

fn bet(spot: &str, amount: i64) -> String {
    Action::new("bet").with_str("target", spot).with_int("amount", amount).to_json().canonical()
}

const SPOTS: [&str; 8] = ["day", "night", "even", "odd", "low", "high", "dozen-1", "column-2"];

/// Play the table's heat to its end with every seat betting the same way each spin.
fn play_open(chain: &mut Chain) {
    let mut bet_phase = None;
    while chain.stage() != Stage::Over {
        let table = &chain.state.tables[&1];
        let phase = table.heat.as_ref().filter(|_| table.stage == Stage::Play).map(|h| (h.phase_index(), h.phase().id));
        let txs = match phase {
            Some((index, id)) if id == "bet" && bet_phase != Some(index) => {
                bet_phase = Some(index);
                (0..SEATS).flat_map(|i| [(i, bet(SPOTS[i], 600)), (i, bet(SPOTS[(i + 3) % 8], 400))]).map(|(i, a)| chain.tx(i, TxBody::Act { table: 1, action: a })).collect()
            }
            _ => Vec::new(),
        };
        chain.block(1, 200, txs);
        assert!(chain.state.height < 2000, "the heat ends");
    }
}

#[test]
fn a_transaction_and_a_block_decode_only_from_their_own_bytes() {
    let mut chain = Chain::new();
    let tx = chain.tx(0, TxBody::Act { table: 7, action: bet("day", 200) });
    let bytes = tx.encode();
    assert_eq!(Tx::decode(&bytes), Some(tx.clone()));
    assert!(tx.verify());
    let mut forged = tx.clone();
    forged.body = TxBody::Act { table: 8, action: bet("day", 200) };
    assert!(!forged.verify(), "a changed body does not carry the signature");
    assert_eq!(Tx::decode(&[bytes.clone(), vec![0]].concat()), None, "trailing bytes are refused");

    let block = Block { parent: crate::types::genesis_digest(), height: 3, view: 5, parent_view: 2, timestamp: 9, seeds: vec![seed(2), seed(3), seed(4)], state_root: [7; 32], txs: vec![tx] };
    let bytes = block.encode();
    assert_eq!(Block::decode(&bytes), Some(block.clone()));
    assert_eq!(Block::decode(&bytes[..bytes.len() - 1]), None);
    let mut other = block.clone();
    other.timestamp = 10;
    assert_ne!(other.digest(), block.digest());
}

#[test]
fn the_test_seeds_are_the_ones_consensus_would_sign() {
    let l = local();
    let (sharing, _) = l.deal();
    let verifier = Scheme::verifier(CONSENSUS_NAMESPACE, l.validators(), sharing);
    assert!(seed(12).verify(&verifier));
    let mut wrong = seed(12);
    wrong.round = round(13);
    assert!(!wrong.verify(&verifier));
}

#[test]
fn a_sealed_action_opens_only_with_its_view_seed_and_only_for_its_signer() {
    let l = local();
    let identity = *l.deal().0.public();
    let chain = Chain::new();
    let (alice, bob) = (chain.address(0), chain.address(1));
    let action = bet("dozen-1", 600);
    let sealed = seal::seal(&mut StdRng::seed_from_u64(1), identity, 40, &alice, 1, 3, &action);
    assert_eq!(sealed.len(), seal::LOCKED + 8 + action.len());
    assert_eq!(seal::open(&seed(40), &alice, 1, 3, &sealed), Some(action));
    assert_eq!(seal::open(&seed(39), &alice, 1, 3, &sealed), None, "an earlier view's seed does not open it");
    assert_eq!(seal::open(&seed(40), &bob, 1, 3, &sealed), None, "a copy in another seat's name does not open");
    assert_eq!(seal::open(&seed(40), &alice, 1, 4, &sealed), None, "nor does a replay in a later phase");
    let mut bent = sealed.clone();
    *bent.last_mut().unwrap() ^= 1;
    assert_eq!(seal::open(&seed(40), &alice, 1, 3, &bent), None);
}

#[test]
fn a_heat_plays_on_chain_and_finality_pays_the_pool_less_the_rake() {
    let mut chain = Chain::new();
    let before: Vec<u128> = (0..SEATS).map(|i| chain.state.accounts[&chain.address(i)].balance).collect();
    let supply = chain.state.supply;
    chain.open_and_fill(false);
    assert_eq!(chain.stage(), Stage::Init { seed_view: 4 }, "the start waits for the seed of a view after the last seat");
    assert_eq!(chain.state.tables[&1].pot, 8 * MINE);
    chain.block(1, 200, vec![]);
    chain.block(1, 200, vec![]);
    assert_eq!(chain.stage(), Stage::Init { seed_view: 4 }, "view 4's seed is not on chain until a later block carries it");
    chain.block(1, 200, vec![]);
    assert_eq!(chain.stage(), Stage::Play);
    play_open(&mut chain);

    let table = &chain.state.tables[&1];
    let s = table.settlement.clone().expect("the heat settled");
    let pool = 8 * MINE;
    assert_eq!(s.house, pool / 100);
    assert_eq!(s.prizes.iter().sum::<u128>() + s.house + s.burned, pool);
    assert!(s.burned >= pool / 100 && s.burned < pool / 100 + 8, "the burn is 1% and the division's dust");
    assert_eq!(pool * RAKE_BPS / 10_000, 16 * MINE / 100);
    for i in 0..SEATS {
        assert_eq!(chain.state.accounts[&chain.address(i)].balance, before[i] - MINE + s.prizes[i]);
    }
    assert_eq!(chain.state.accounts[&chain.params.house].balance, s.house);
    assert_eq!(chain.state.supply, supply - s.burned);

    // Anyone can play the heat again from its log and get the scores the chain paid on.
    let log = mine_core::encode_log(&table.heat.as_ref().unwrap().log().unwrap());
    assert_eq!(mine_core::hash_log(&log), s.log_hash);
    let replayed = replay(&log, Roulette).expect("the log replays");
    assert_eq!(replayed.scores, s.scores);
    assert_eq!(replayed.scores_hash, s.scores_hash);

    // The designed heat is 84 s. Each of its six closes waits for a seed two blocks on.
    let phases: Vec<i64> = chain.events.iter().filter_map(|e| match e {
        Event::Table { what, .. } if matches!(what.get("t").and_then(Json::as_str), Some("phase") | Some("over")) => what.get("at").and_then(Json::as_int),
        _ => None,
    }).collect();
    let length = phases.last().unwrap() - phases.first().unwrap();
    assert!((84_000..84_000 + 6 * 600).contains(&length), "the heat ran {length} ms");
}

#[test]
fn every_validator_computes_the_same_state() {
    let mut a = Chain::new();
    a.open_and_fill(false);
    for _ in 0..3 {
        a.block(1, 200, vec![]);
    }
    play_open(&mut a);
    let mut b = local().genesis();
    for (block, root) in a.blocks.iter().zip(&a.roots) {
        b.execute(&a.params, block).expect("the block is valid on a second machine");
        assert_eq!(&b.root(), root);
    }
    let mut c = local().genesis();
    let mut bent = a.blocks[0].clone();
    bent.txs.clear();
    c.execute(&a.params, &bent).unwrap();
    assert_ne!(c.root(), a.roots[0], "the root commits to what the block did");
}

#[test]
fn a_block_that_breaks_the_rules_is_refused_whole() {
    let mut chain = Chain::new();
    chain.open_and_fill(false);
    let good = chain.tx(0, TxBody::Transfer { to: chain.address(1), amount: MINE });
    let mut stale = good.clone();
    stale.nonce = 0;
    let stale = Tx::sign(&chain.keys[0], stale.nonce, stale.body);
    let base = |chain: &Chain| Block {
        parent: crate::types::genesis_digest(),
        height: chain.state.height + 1,
        view: chain.state.view + 2,
        parent_view: chain.state.view,
        timestamp: chain.state.timestamp + 200,
        seeds: vec![seed(chain.state.view), seed(chain.state.view + 1)],
        state_root: [0; 32],
        txs: vec![],
    };
    let try_block = |chain: &Chain, change: &dyn Fn(&mut Block)| {
        let mut block = base(chain);
        change(&mut block);
        chain.state.clone().execute(&chain.params, &block)
    };
    assert!(try_block(&chain, &|_| {}).is_ok());
    assert!(try_block(&chain, &|b| b.txs = vec![stale.clone()]).is_err(), "a used nonce");
    assert!(try_block(&chain, &|b| { b.seeds.pop(); }).is_err(), "a missing seed");
    assert!(try_block(&chain, &|b| b.seeds[1] = seed(99)).is_err(), "another view's seed");
    assert!(try_block(&chain, &|b| b.timestamp = chain.state.timestamp).is_err(), "a clock that stands still");
    assert!(try_block(&chain, &|b| b.height += 1).is_err(), "a skipped height");
    let stranger = Tx::sign(&local().bot_key(40), 0, TxBody::Join { table: 1, name: "x".into() });
    assert!(try_block(&chain, &|b| b.txs = vec![stranger.clone()]).is_err(), "an account that does not exist");
    let flood: Vec<Tx> = (0..17).map(|i| Tx::sign(&chain.keys[2], chain.nonces[2] + i, TxBody::Transfer { to: chain.address(3), amount: 1 })).collect();
    assert!(try_block(&chain, &|b| b.txs = flood.clone()).is_err(), "more than an account's share of a block");
}

#[test]
fn a_bet_after_the_close_is_refused_and_a_stalled_chain_pauses_the_heat() {
    let mut chain = Chain::new();
    chain.open_and_fill(false);
    for _ in 0..3 {
        chain.block(1, 200, vec![]);
    }
    let started = chain.state.clock;
    // The chain stalls for a minute. The table clock moves one step, so the bet phase is still open.
    let early = chain.tx(0, TxBody::Act { table: 1, action: bet("day", 200) });
    let events = chain.block(1, 60_000, vec![early]);
    assert!(Chain::refusals(&events).is_empty());
    assert_eq!(chain.state.clock - started, 1000);
    while chain.stage() == Stage::Play {
        chain.block(1, 200, vec![]);
    }
    assert!(matches!(chain.stage(), Stage::Round { round: 0, .. }));
    let late = chain.tx(1, TxBody::Act { table: 1, action: bet("day", 200) });
    let events = chain.block(1, 200, vec![late]);
    assert_eq!(Chain::refusals(&events), vec!["closed".to_string()]);
}

#[test]
fn a_spin_waits_for_the_seed_of_a_view_after_the_one_that_closed_the_bets() {
    let mut chain = Chain::new();
    chain.open_and_fill(false);
    while !matches!(chain.stage(), Stage::Round { .. }) {
        chain.block(1, 200, vec![]);
    }
    let closed = chain.state.view;
    let delay = chain.params.seed_delay;
    assert_eq!(delay, 2);
    assert_eq!(chain.stage(), Stage::Round { round: 0, seed_view: closed + delay - 1 });
    // A block carries the seeds of the views before its own, so the block after the close brings only the closing view's seed.
    chain.block(1, 200, vec![]);
    assert!(matches!(chain.stage(), Stage::Round { .. }), "the closing view's own seed does not spin the wheel");
    chain.block(1, 200, vec![]);
    assert_eq!(chain.stage(), Stage::Play, "the next view's seed does");
}

#[test]
fn sealed_bets_stay_shut_until_the_reveal_view_and_then_play_in_order() {
    let mut chain = Chain::new();
    let identity = *local().deal().0.public();
    chain.open_and_fill(true);
    for _ in 0..3 {
        chain.block(1, 200, vec![]);
    }
    let table = &chain.state.tables[&1];
    let reveal = table.seal.as_ref().expect("a sealed table plans its reveal when the phase opens").seed_view;
    assert_eq!(reveal, chain.state.view + 45 + 1, "9 s of 200 ms views, and one more for the seed delay");

    let mut rng = StdRng::seed_from_u64(9);
    let open = chain.tx(0, TxBody::Act { table: 1, action: bet("day", 200) });
    let mut txs = vec![open];
    for i in 0..SEATS {
        let who = chain.address(i);
        let sealed = seal::seal(&mut rng, identity, reveal, &who, 1, 0, &bet(SPOTS[i], 600));
        txs.push(chain.tx(i, TxBody::Sealed { table: 1, phase: 0, ciphertext: sealed }));
    }
    // Seat 7 also sends a copy of seat 0's sealed bet under its own name.
    let TxBody::Sealed { ciphertext: copied, .. } = txs[1].body.clone() else { unreachable!() };
    txs.push(chain.tx(7, TxBody::Sealed { table: 1, phase: 0, ciphertext: copied }));
    let events = chain.block(1, 200, txs);
    assert_eq!(Chain::refusals(&events), vec!["this table takes sealed actions".to_string()]);
    let felt = |chain: &Chain| chain.state.tables[&1].view(None, chain.state.clock).get("view").unwrap().get("table").unwrap().get("felt").unwrap().as_arr().unwrap().len();
    assert_eq!(felt(&chain), 0, "nothing sealed shows on the felt");

    while chain.state.view + chain.params.seed_delay <= reveal {
        chain.block(1, 200, vec![]);
        assert_eq!(felt(&chain), 0);
    }
    let who = chain.address(1);
    let late = seal::seal(&mut rng, identity, reveal, &who, 1, 0, &bet("night", 200));
    let late = chain.tx(1, TxBody::Sealed { table: 1, phase: 0, ciphertext: late });
    let events = chain.block(1, 200, vec![late]);
    assert_eq!(Chain::refusals(&events), vec!["closed".to_string()], "a sealed bet is refused once its seed could be known");

    let mut revealed = None;
    while revealed.is_none() {
        let events = chain.block(1, 200, vec![]);
        revealed = events.iter().find_map(|e| match e {
            Event::Table { what, .. } if what.get("t").and_then(Json::as_str) == Some("revealed") => Some(what.clone()),
            _ => None,
        });
    }
    let revealed = revealed.unwrap();
    assert_eq!(revealed.get("sent").and_then(Json::as_int), Some(9));
    assert_eq!(revealed.get("opened").and_then(Json::as_int), Some(8), "the copied bet opens to nothing");
    assert!(chain.state.view > reveal);
    let heat = chain.state.tables[&1].heat.as_ref().unwrap();
    assert_eq!(heat.phase().id, "spin", "the same seed that opened the bets spun the wheel");
    assert_eq!(heat.log().unwrap().actions.len(), 8);
}

#[test]
fn a_sealed_phase_ends_early_when_views_outrun_the_clock() {
    let mut chain = Chain::new();
    chain.open_and_fill(true);
    for _ in 0..3 {
        chain.block(1, 200, vec![]);
    }
    let reveal = chain.state.tables[&1].seal.as_ref().unwrap().seed_view;
    let opened_at = chain.state.clock;
    // Skipped leaders burn views without moving the clock: the reveal view comes after 2 s, not 9.
    while chain.state.view + chain.params.seed_delay <= reveal {
        chain.block(5, 200, vec![]);
    }
    assert!(chain.state.clock - opened_at < 3000, "the phase's own clock has 6 s left");
    let who = chain.address(2);
    let identity = *local().deal().0.public();
    let late = seal::seal(&mut StdRng::seed_from_u64(3), identity, reveal, &who, 1, 0, &bet("night", 200));
    let late = chain.tx(2, TxBody::Sealed { table: 1, phase: 0, ciphertext: late });
    let events = chain.block(1, 200, vec![late]);
    assert_eq!(Chain::refusals(&events), vec!["closed".to_string()], "the reveal view is too near for a sealed bet to be safe");
    while chain.state.view <= reveal {
        chain.block(5, 200, vec![]);
    }
    let table = &chain.state.tables[&1];
    assert!(chain.state.clock - opened_at < 3000);
    assert_eq!(table.heat.as_ref().unwrap().phase().id, "spin", "the phase closed with its reveal, before its clock ran out");
    assert!(table.skew > 6000, "and the table's clock was moved on to the phase's end");
}
