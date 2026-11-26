//! A chain driven in one process, with every block certified by the first term's real shares
//! and streamed through a real [`Hub`], for a [`Page`] to play against.
//!
//! The tests of this crate use it, and `mine-web-dev transcript` writes what it streamed to a
//! file: the browser client's own tests replay that file through the same code compiled to
//! WebAssembly, and must sign the same bytes and reach the same settlement.
use crate::page::Page;
use commonware_codec::Encode;
use commonware_consensus::{
    simplex::types::{Finalization, Finalize, Proposal},
    types::{Epoch, Round, View},
};
use commonware_cryptography::{ed25519, Signer as _};
use commonware_parallel::Sequential;
use commonware_utils::non_empty;
use mine_core::{hex, parse_hex, Json};
use mine_gateway::{
    hub::{block_message, description, Hub, Subscription},
    light::Light,
};
use mine_node::{
    app::{Published, Sink},
    local::Local,
    sim::{secret_of, Sim},
    types::{key_of, Block, Call, Digest, Key, Scheme, Tx},
};
use mine_table::{link_at, PlayCall, Stage};
use std::sync::Arc;

/// A local network's settings for a harness: four validators and a few funded players.
pub fn local() -> Local {
    Local {
        validators: 4,
        players: 24,
        base_port: 0,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
    }
}

/// The 32 bytes of a key, as a device would hold them, hex.
pub fn key_hex(key: &ed25519::PrivateKey) -> String {
    hex(&key.encode())
}

/// The chain, the validators' shares, and a gateway.
pub struct World {
    /// The chain.
    pub sim: Sim,
    signers: Vec<Scheme>,
    /// The gateway.
    pub hub: Arc<Hub>,
    anchor_hex: String,
}

impl World {
    /// A chain at its genesis.
    pub fn new(local: Local) -> World {
        Self::from_genesis(local.clone(), local.genesis())
    }

    /// A chain whose genesis overrides `params.staking_after_days`.
    pub fn with_staking_after_days(local: Local, staking_after_days: u64) -> World {
        let mut genesis = local.genesis();
        genesis.params.staking_after_days = staking_after_days;
        Self::from_genesis(local, genesis)
    }

    fn from_genesis(local: Local, genesis: mine_node::exec::Genesis) -> World {
        let (output, shares) = local.deal();
        let anchor_hex = hex(&Light::anchor_of(&genesis)
            .expect("the genesis builds")
            .encode());
        let sim = Sim::on(local.clone(), genesis.build().expect("the genesis builds"));
        let ns = mine_node::types::consensus_namespace_for(&sim.chain.config.chain_id);
        let signers = shares
            .into_iter()
            .map(|(_, share)| {
                Scheme::signer(
                    &ns,
                    local.validator_set(),
                    output.public().clone(),
                    share,
                )
                .expect("a validator's share makes a signer")
            })
            .collect();
        World {
            hub: Hub::new(sim.chain.clone()),
            signers,
            sim,
            anchor_hex,
        }
    }

    /// What a phone is built with for this chain, hex.
    pub fn anchor(&self) -> String {
        self.anchor_hex.clone()
    }

    /// The gateway's description of the chain as it stands.
    pub fn description(&self) -> Json {
        description(&self.sim.chain)
    }

    /// A finality certificate for a block, signed by a quorum.
    pub fn certify(&self, block: &Block) -> Vec<u8> {
        let round = Round::new(Epoch::new(block.term), View::new(block.view));
        let proposal = Proposal::new(round, View::new(block.parent_view), block.digest());
        let quorum = self.signers.len() - (self.signers.len() - 1) / 3;
        let votes: Vec<Finalize<Scheme, Digest>> = self.signers[..quorum]
            .iter()
            .map(|s| Finalize::sign(s, proposal.clone()).expect("a signer signs"))
            .collect();
        Finalization::from_finalizes(&self.signers[0], non_empty![@&votes], &Sequential)
            .expect("a quorum certifies")
            .encode()
            .to_vec()
    }

    /// The next block, 200 ms on, with `txs`; published to the gateway with its certificate, or
    /// without one if `certified` is false.
    pub fn step(&mut self, txs: Vec<Tx>, certified: bool) -> Published {
        let outcome = self.sim.block(200, txs);
        let block = self.sim.last.clone().expect("a block was made");
        let published = |certificate: Option<Vec<u8>>| Published {
            digest: block.digest(),
            certificate,
            chain: Arc::new(self.sim.chain.clone()),
            outcome: Arc::new(outcome.clone()),
            block: Arc::new(block.clone()),
        };
        let certificate = certified.then(|| self.certify(&block));
        self.hub.publish(published(certificate.clone()));
        published(certificate)
    }
}

/// The seats a harness plays by script, at the tier's rotation (Roulette with lanterns): each
/// seals its lowest lantern a spin, reveals it, and opens every round.
pub struct Others {
    keys: Vec<(ed25519::PrivateKey, u64)>,
    opened_round: Option<u32>,
}

impl Others {
    /// Seats for `keys`, each with the heat's number it committed under.
    pub fn new(keys: Vec<(ed25519::PrivateKey, u64)>) -> Others {
        Others {
            keys,
            opened_round: None,
        }
    }

    /// Their buy-ins at the lowest tier.
    pub fn enter(&self, sim: &Sim) -> Vec<Tx> {
        let calls = self
            .keys
            .iter()
            .map(|(key, heat)| (key, sim.enter(key, 0, *heat)))
            .collect();
        sim.sign(calls)
    }

    /// What they send into the next block, the table standing as the chain has it.
    pub fn play(&mut self, sim: &mut Sim, table: u64) -> Vec<Tx> {
        const SPOTS: [&str; 4] = ["dozen-1", "dozen-2", "dozen-3", "low"];
        let Some(t) = sim.chain.tables.table(table) else {
            return Vec::new();
        };
        let seats: Vec<Key> = t.seats.iter().map(|s| s.key.0).collect();
        let stage = t.stage.clone();
        let seat_of = |key: &ed25519::PrivateKey| {
            let address = key_of(&key.public_key());
            seats.iter().position(|s| *s == address)
        };
        let mut calls: Vec<(&ed25519::PrivateKey, Call)> = Vec::new();
        match stage {
            Stage::Play | Stage::Reveal { .. } => {
                for (key, heat) in &self.keys {
                    if let Some(seat) = seat_of(key) {
                        if let Some(call) = sim.lantern(key, *heat, table, SPOTS[seat % 4]) {
                            calls.push((key, call));
                        }
                    }
                }
            }
            Stage::Opening { round, .. } if self.opened_round != Some(round) => {
                self.opened_round = Some(round);
                for (key, heat) in &self.keys {
                    if seat_of(key).is_some() {
                        let link = link_at(&secret_of(key, *heat), round)
                            .expect("a heat has fewer rounds than links");
                        calls.push((key, Call::Play(PlayCall::Open { table, round, link })));
                    }
                }
            }
            _ => {}
        }
        sim.sign(calls)
    }
}

/// What one heat played by a [`Page`] left behind.
pub struct Played {
    /// The chain after it.
    pub world: World,
    /// The page.
    pub page: Page,
    /// Every final block as the page reported it, oldest first.
    pub blocks: Vec<Json>,
    /// What a replay needs, in order: `tap` (an action the player made), `sent` (a transaction
    /// the page signed, to be compared byte for byte), `block` (a gateway's message).
    pub script: Vec<Json>,
    /// The page's account before the buy-in and after the settlement, MINE and bound together.
    pub balance: (u128, u128),
    /// The page's transactions the chain carried out, and those it refused.
    pub carried: (usize, usize),
}

fn entry(kind: &str, key: &str, value: Json) -> Json {
    Json::obj([("t", Json::from(kind)), (key, value)])
}

fn tx_of(signed: &str) -> (Tx, Json) {
    let json = Json::parse(signed).expect("the page answers JSON");
    let bytes = json
        .get("tx")
        .and_then(Json::as_str)
        .and_then(parse_hex)
        .expect("a signed transaction is hex");
    (
        Tx::decode(&bytes).expect("the page signs a transaction"),
        json,
    )
}

/// Play one heat of the lowest tier's rotation, Roulette with lanterns: the page is player 0,
/// players 1 to 7 play by script. Every `uncertified`-th block is published with no certificate,
/// so the page must hold it for its descendant (0: every block has one). The page taps twice a
/// spin, on what its proven view allows: its highest lantern on 13-24, then, changing its mind,
/// its lowest on 1-18. Each tap goes out as a seal; the page reveals the last when the window
/// opens.
pub fn play_heat(uncertified: u64) -> Played {
    let mut world = World::new(local());
    let player = world.sim.local.player_key(0);
    let me = hex(&key_of(&player.public_key()));
    let mut page = Page::new(&world.anchor(), &key_hex(&player)).expect("the page starts");
    let mut script = vec![
        entry("anchor", "anchor", Json::from(world.anchor())),
        entry("key", "key", Json::from(key_hex(&player))),
        entry("describe", "reply", world.description()),
    ];
    page.describe(&world.description().canonical())
        .expect("the description is this chain's");

    let balance_of = |world: &World| {
        let account =
            &world.sim.chain.kernel.accounts[&mine_kernel::AccountId(key_of(&player.public_key()))];
        account.mine + account.bound
    };
    let before = balance_of(&world);
    let mut others = Others::new((1..8).map(|i| (world.sim.local.player_key(i), 0)).collect());

    let mut blocks = Vec::new();
    let mut pending: Vec<Tx> = Vec::new();
    let mut seat: Option<usize> = None;
    let mut entered = false;
    let mut bet_round = None;
    let mut settled = false;
    let (mut carried, mut refused) = (0, 0);
    for step in 0..3_000u64 {
        // The others buy in with the page, and then play their script.
        let mut txs = std::mem::take(&mut pending);
        if step == 1 {
            txs.extend(others.enter(&world.sim));
        }
        if let Some(table) = page.0.table() {
            txs.extend(others.play(&mut world.sim, table));
        }
        let certified = uncertified == 0 || step % uncertified != uncertified - 1 || settled;
        let published = world.step(txs, certified);
        let subscription = Subscription {
            on: true,
            table: page.0.table(),
            seat,
            full: true,
            proofs: page.0.table().is_some(),
            presence: false,
            watch: page.0.watch(),
        };
        let message = block_message(&published, &subscription);
        script.push(entry("block", "message", message.clone()));
        let answer = Json::parse(&page.block(&message.canonical())).expect("the page answers JSON");
        let status = answer.get("status").and_then(Json::as_str).unwrap_or("");
        assert_ne!(status, "bad", "the page took the block: {answer:?}");
        for block in answer.get("blocks").and_then(Json::as_arr).unwrap_or(&[]) {
            blocks.push(block.clone());
            for verdict in block.get("mine").and_then(Json::as_arr).unwrap_or(&[]) {
                match verdict.get("ok").and_then(Json::as_bool) {
                    Some(true) => carried += 1,
                    _ => refused += 1,
                }
            }
            // The page learns its table from the gateway's word, and its seat from the leaf.
            for event in block.get("events").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some([_, what]) = event.as_arr() else {
                    continue;
                };
                if what.get("t").and_then(Json::as_str) != Some("seated") {
                    continue;
                }
                let seats = what.get("seats").and_then(Json::as_arr).unwrap_or(&[]);
                if let Some(index) = seats.iter().position(|s| s.as_str() == Some(&me)) {
                    let table = what.get("table").and_then(Json::as_str).unwrap_or("");
                    page.follow(table).expect("a table's number");
                    seat = Some(index);
                }
            }
            for open in block.get("submit").and_then(Json::as_arr).unwrap_or(&[]) {
                let (tx, json) = tx_of(&open.canonical());
                script.push(entry("sent", "tx", json));
                pending.push(tx);
            }
            if !block.get("settled").is_some_and(Json::is_null) {
                settled = true;
            }
            // The player: a buy-in once the account is proven, then two bets a round.
            let account = block.get("account").filter(|a| !a.is_null());
            if let (false, Some(account)) = (entered, account) {
                entered = true;
                let nonce = account.get("nonce").and_then(Json::as_int).unwrap_or(0) as u64;
                script.push(entry("enter", "nonce", Json::Int(nonce as i64)));
                // As the browser seat does: the lobby is (tier, game), the game by its number.
                let (tx, json) =
                    tx_of(&page.enter_game(0, nonce, mine_table::games::SKILL_ROULETTE.0));
                script.push(entry("sent", "tx", json));
                pending.push(tx);
            }
            let view = block.get("view").filter(|v| !v.is_null());
            let phase = view.and_then(|v| v.get("phase"));
            let round = phase.and_then(|p| p.get("round")).and_then(Json::as_int);
            let act = phase.and_then(|p| p.get("kind")).and_then(Json::as_str) == Some("act");
            let open = view
                .and_then(|v| v.get("legal"))
                .and_then(Json::as_arr)
                .is_some_and(|l| !l.is_empty());
            if act && open && round.is_some() && bet_round != round {
                bet_round = round;
                let table = view.and_then(|v| v.get("table")).unwrap_or(&Json::Null);
                let me = view
                    .and_then(|v| v.get("me"))
                    .and_then(Json::as_int)
                    .unwrap_or(0) as usize;
                let left: Vec<i64> = table
                    .get("left")
                    .and_then(Json::as_arr)
                    .and_then(|l| l.get(me))
                    .and_then(Json::as_arr)
                    .map(|l| l.iter().filter_map(Json::as_int).collect())
                    .unwrap_or_default();
                let tie = table
                    .get("kit")
                    .and_then(|k| k.get("tie"))
                    .is_some_and(|t| !t.is_null());
                let (low, high) = match (tie, left.iter().min(), left.iter().max()) {
                    (false, Some(low), Some(high)) => (*low, *high),
                    _ => (1, 1),
                };
                // Two taps a spin: its highest lantern on 13-24, then its lowest on 1-18.
                for (target, worth) in [("dozen-2", high), ("low", low)] {
                    let action =
                        Json::obj([("type", Json::from(target)), ("worth", Json::Int(worth))]);
                    script.push(entry("tap", "action", action.clone()));
                    let signed = page.act(&action.canonical()).expect("a seated page acts");
                    let (tx, json) = tx_of(&signed);
                    script.push(entry("sent", "tx", json));
                    pending.push(tx);
                }
            }
        }
        if settled && status == "final" {
            break;
        }
    }
    assert!(settled, "the heat settled");
    let after = balance_of(&world);
    Played {
        world,
        page,
        blocks,
        script,
        balance: (before, after),
        carried: (carried, refused),
    }
}
