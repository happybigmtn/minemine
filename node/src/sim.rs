//! A chain driven in one process with no consensus: blocks are built and executed in order, with
//! a stand-in seed for every view. The tests of this crate and of the gateway use it, and so
//! does the measurement of the state root. Transactions are signed and checked for real; seeds
//! are not, because no threshold key signs here.
use crate::{
    exec::{Chain, Checks, Outcome},
    local::Local,
    types::{key_of, Block, Call, Digest, Key, Seed, Tx},
};
use commonware_consensus::types::{Epoch, Round, View};
use commonware_cryptography::{
    bls12381::primitives::{group::Private, ops, variant::MinSig},
    ed25519, Hasher, Sha256, Signer as _,
};
use mine_core::{keccak256, Action, Hash};
use mine_kernel::{AccountId, Lobby};
use mine_table::{chain_root, link_at, Commit, PlayCall, SeedId, Stage};
use rand::{rngs::StdRng, SeedableRng};
use std::collections::BTreeMap;

/// Checks transactions and takes every seed.
pub struct TxOnly(pub Hash);

/// Checks transactions, owners' proofs among them, and takes every seed.
pub struct TxAll<'a>(pub &'a crate::exec::Config);

impl Checks for TxAll<'_> {
    fn seed(&self, _: &Seed) -> bool {
        true
    }
    fn tx(&self, tx: &Tx) -> bool {
        tx.verify(&self.0.chain_id, &self.0.wallet)
    }
}

impl Checks for TxOnly {
    fn seed(&self, _: &Seed) -> bool {
        true
    }
    fn tx(&self, tx: &Tx) -> bool {
        // No test network of this kind lists a site: a passkey's proof never verifies here.
        tx.verify(
            &self.0,
            &crate::wallet::WalletRules {
                rp_ids: Vec::new(),
                origins: Vec::new(),
                uv_required: true,
            },
        )
    }
}

/// The chain and what drives it.
pub struct Sim {
    /// The local network's settings.
    pub local: Local,
    /// The state after the last block.
    pub chain: Chain,
    /// The last block.
    pub last: Option<Block>,
    /// The last block's digest.
    pub digest: Digest,
    /// The last block's time.
    pub time_ms: u64,
    /// Whether every block's incremental root is compared with the root built from nothing.
    pub check_root: bool,
    /// Whether the kernel's invariants (`mine_kernel::invariants::check_state`, the house's
    /// among them) are checked after every block. On by default: the kernel checks them itself
    /// only in debug builds, so a release test run would otherwise never see a breach (the money
    /// path review of 2026-11-15).
    pub check_kernel: bool,
    seed_key: Private,
    seq: u64,
}

/// The secret a seat's chains of links are made from, for a key and a heat's number.
pub fn secret_of(key: &ed25519::PrivateKey, heat: u64) -> Hash {
    let mut data = key_of(&key.public_key()).to_vec();
    data.extend_from_slice(&heat.to_be_bytes());
    keccak256(&data)
}

/// What a seat commits at buy-in for a secret.
pub fn commit_of(secret: &Hash) -> Commit {
    Commit {
        rounds: chain_root(secret),
        cards: chain_root(&keccak256(secret)),
    }
}

impl Sim {
    /// A chain at its genesis.
    pub fn new(local: Local) -> Sim {
        let chain = local.chain();
        Sim::on(local, chain)
    }

    /// A chain at a genesis that is the local network's with something changed: `chain` is
    /// built from `local.genesis()` after the change.
    pub fn on(local: Local, chain: Chain) -> Sim {
        let (seed_key, _) = ops::keypair::<_, MinSig>(&mut StdRng::seed_from_u64(7));
        Sim {
            time_ms: chain.head.time_ms,
            digest: Sha256::hash(&[b"draupnir genesis", &chain.config.chain_id]),
            chain,
            local,
            last: None,
            check_root: false,
            check_kernel: true,
            seed_key,
            seq: 0,
        }
    }

    /// A stand-in seed for a view.
    pub fn seed(&self, id: SeedId) -> Seed {
        let round = Round::new(Epoch::new(id.term), View::new(id.view));
        let mut msg = id.term.to_be_bytes().to_vec();
        msg.extend_from_slice(&id.view.to_be_bytes());
        Seed::new(
            round,
            ops::sign_message::<MinSig>(&self.seed_key, b"sim", &msg),
        )
    }

    /// Sign calls, each with its signer's next nonce, counting those earlier in the same batch.
    pub fn sign(&self, calls: Vec<(&ed25519::PrivateKey, Call)>) -> Vec<Tx> {
        let mut used: BTreeMap<(Key, bool), u64> = BTreeMap::new();
        calls
            .into_iter()
            .map(|(key, call)| {
                let signer = key_of(&key.public_key());
                let nonce = if call.counted() {
                    let account = matches!(
                        call,
                        Call::Kernel(_)
                            | Call::Enter { .. }
                            | Call::AddOwner { .. }
                            | Call::HouseBet(_)
                    );
                    let n = used
                        .entry((signer, account))
                        .or_insert_with(|| self.chain.next_nonce(&signer, None, &call));
                    *n += 1;
                    *n - 1
                } else {
                    0
                };
                if call.requires_until() {
                    let until = self
                        .chain
                        .head
                        .height
                        .saturating_add(crate::types::MAX_TX_LIFE_BLOCKS);
                    Tx::sign_until(&self.chain.config.chain_id, key, nonce, until, call)
                } else {
                    Tx::sign(&self.chain.config.chain_id, key, nonce, call)
                }
            })
            .collect()
    }

    /// The block that would follow the last one `dt_ms` later, `views` views on, with its seeds
    /// and its state root filled in.
    pub fn build(
        &self,
        dt_ms: u64,
        views: u64,
        txs: Vec<Tx>,
    ) -> Result<(Block, Chain, Outcome), String> {
        let head = self.chain.head;
        let height = head.height + 1;
        let term = self.chain.term_at(height);
        let view = if term == head.term {
            head.view + views
        } else {
            views
        };
        let set = self.chain.registry.term_at(height).set.clone();
        let mut block = Block {
            parent: self.digest,
            height,
            term,
            view,
            parent_view: if term == head.term { head.view } else { 0 },
            timestamp: self.time_ms + dt_ms,
            leader: set[((term + view) % set.len() as u64) as usize],
            seeds: self
                .chain
                .seeds_wanted(term, view)
                .into_iter()
                .map(|id| self.seed(id))
                .collect(),
            state_root: [0; 32],
            txs,
        };
        let (next, outcome) = self.chain.execute(&block, &TxAll(&self.chain.config))?;
        block.state_root = next.root();
        Ok((block, next, outcome))
    }

    /// Build and adopt the next block, or say why it is not valid.
    pub fn try_block(&mut self, dt_ms: u64, views: u64, txs: Vec<Tx>) -> Result<Outcome, String> {
        let (block, next, outcome) = self.build(dt_ms, views, txs)?;
        // A debug build's kernel checks them itself, on the way out of every block.
        if self.check_kernel && !cfg!(debug_assertions) {
            if let Err(breach) = mine_kernel::invariants::check_state(&next.kernel) {
                panic!(
                    "kernel invariant broken at height {}: {breach:?}",
                    block.height
                );
            }
        }
        if self.check_root {
            assert_eq!(
                next.root(),
                next.rebuilt_root(),
                "the root kept block by block is the root built from nothing"
            );
        }
        self.digest = block.digest();
        self.time_ms = block.timestamp;
        self.chain = next;
        self.last = Some(block);
        Ok(outcome)
    }

    /// Build and adopt the next block.
    pub fn block(&mut self, dt_ms: u64, txs: Vec<Tx>) -> Outcome {
        self.try_block(dt_ms, 1, txs).expect("the block is valid")
    }

    /// A buy-in for `key` at a tier's public lobby, committing to the secret of `heat`.
    pub fn enter(&self, key: &ed25519::PrivateKey, tier: u8, heat: u64) -> Call {
        Call::Enter {
            lobby: Lobby { tier, room: 0 },
            commit: commit_of(&secret_of(key, heat)),
            pinned: self.chain.config.rules_hash,
            game: None,
        }
    }

    /// What a seat at a table of Roulette with lanterns sends now, by script ([`lantern_call`]),
    /// under this Sim's next sequence number.
    pub fn lantern(
        &mut self,
        key: &ed25519::PrivateKey,
        heat: u64,
        table: u64,
        spot: &str,
    ) -> Option<Call> {
        let call = lantern_call(&self.chain, key, heat, table, spot, self.seq + 1)?;
        self.seq += 1;
        Some(call)
    }

    /// The table a key sits at.
    pub fn table_of(&self, key: &ed25519::PrivateKey) -> Option<u64> {
        self.chain
            .tables
            .table_of(&AccountId(key_of(&key.public_key())))
    }

    /// Play the heat at `table` to its end with blocks 200 ms apart: every seat seals a lantern
    /// a spin and reveals it ([`Sim::lantern`]), opens every round, and whoever must answers the
    /// delay. `keys` are the seats' keys, in any order, with the heat number each committed under.
    pub fn play_out(&mut self, table: u64, keys: &[(&ed25519::PrivateKey, u64)]) -> Vec<Outcome> {
        let mut all = Vec::new();
        let mut opened_round = None;
        let by_key: BTreeMap<Key, (&ed25519::PrivateKey, u64)> = keys
            .iter()
            .map(|(k, h)| (key_of(&k.public_key()), (*k, *h)))
            .collect();
        const SPOTS: [&str; 4] = ["dozen-1", "dozen-2", "dozen-3", "low"];
        for _ in 0..4_000 {
            let Some(t) = self.chain.tables.table(table) else {
                break;
            };
            let seats: Vec<Key> = t.seats.iter().map(|s| s.key.0).collect();
            let stage = t.stage.clone();
            let mut calls: Vec<(&ed25519::PrivateKey, Call)> = Vec::new();
            match stage {
                Stage::Play | Stage::Reveal { .. } => {
                    for (seat, key) in seats.iter().enumerate() {
                        if let Some((k, heat)) = by_key.get(key) {
                            if let Some(call) = self.lantern(k, *heat, table, SPOTS[seat % 4]) {
                                calls.push((k, call));
                            }
                        }
                    }
                }
                Stage::Opening { round, .. } if opened_round != Some(round) => {
                    opened_round = Some(round);
                    for key in &seats {
                        if let Some((k, heat)) = by_key.get(key) {
                            let link = link_at(&secret_of(k, *heat), round)
                                .expect("a heat has fewer rounds than links");
                            calls.push((k, Call::Play(PlayCall::Open { table, round, link })));
                        }
                    }
                }
                Stage::Delay { round, input, .. } => {
                    use mine_table::Delay as _;
                    let out = mine_table::HashDelay {
                        steps: self.chain.config.node.delay_steps,
                    }
                    .eval(&input);
                    let (k, _) = by_key.values().next().expect("someone plays");
                    calls.push((
                        k,
                        Call::Delay {
                            table,
                            round,
                            value: out.value,
                            proof: out.proof,
                        },
                    ));
                }
                _ => {}
            }
            let txs = self.sign(calls);
            all.push(self.block(200, txs));
        }
        assert!(self.chain.tables.table(table).is_none(), "the heat ended");
        all
    }
}

/// What a seat at a table of Roulette with lanterns (the tier's rotation) sends now, by script:
/// while the spin's lanterns are sealed, a seal of its lowest lantern left on `spot` (the spare
/// lantern, worth 1, in a tie spin it plays in); in the reveal window, the reveal of that seal;
/// nothing otherwise. The salt is drawn from the secret of `heat`, so the reveal is the seal's own
/// without any memory. `seq` is the action's sequence number.
pub fn lantern_call(
    chain: &Chain,
    key: &ed25519::PrivateKey,
    heat: u64,
    table: u64,
    spot: &str,
    seq: u64,
) -> Option<Call> {
    use mine_core::Json;
    let t = chain.tables.table(table)?;
    let seat = t.seat_of(&AccountId(key_of(&key.public_key())))?;
    let leaf = Json::parse(std::str::from_utf8(&t.leaf()).ok()?).ok()?;
    let heat_json = leaf.get("heat")?;
    let state = heat_json.get("state")?;
    let phase = heat_json.get("phaseIndex")?.as_int()? as usize;
    let game = mine_table::games::game(t.game)?;
    let ints = |j: &Json| -> Vec<i64> {
        j.as_arr()
            .map(|a| a.iter().filter_map(Json::as_int).collect())
            .unwrap_or_default()
    };
    let tie = state
        .get("kit")
        .and_then(|k| k.get("tie"))
        .filter(|t| !t.is_null());
    if tie.is_some_and(|t| !ints(t).contains(&(seat as i64))) {
        return None;
    }
    let left = ints(state.get("left")?.as_arr()?.get(seat)?);
    let worth = if tie.is_some() {
        1
    } else {
        *left.iter().min()?
    };
    let action = Action::new(spot).with_int("worth", worth);
    let mut salt_input = secret_of(key, heat).to_vec();
    salt_input.extend_from_slice(&(phase as u64).to_be_bytes());
    let salt = keccak256(&salt_input);
    let (seal, reveal) = mine_table::seal_and_reveal(table, phase, seat, &salt, &[action]);
    let mine = leaf
        .get("seals")?
        .as_arr()?
        .iter()
        .find(|s| s.get("seat").and_then(Json::as_int) == Some(seat as i64))
        .cloned();
    let acting = t.summary().get("acting") == Some(&Json::Bool(true));
    let send = match (&t.stage, mine) {
        (Stage::Play, None) if acting && (game.sealed_now)(heat_json) => seal,
        (Stage::Reveal { .. }, Some(s)) if s.get("actions").is_some_and(Json::is_null) => reveal,
        _ => return None,
    };
    Some(Call::Play(PlayCall::Act {
        table,
        seq,
        action: send.to_json().canonical(),
    }))
}
