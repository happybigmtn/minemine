//! A client-side hand driver for the tests: two seats' key shares (secrets that never touch
//! `HandState`), the actions each phase takes — key posts, toy shuffle proofs, DLEQ tokens,
//! bets — applied to a real `Run` so the log it writes replays through `verify_transcript`
//! exactly as a validator would.
#![allow(dead_code)]
use mine_core::api::HeatConfig;
use mine_core::log::{HeatLog, LoggedAction, LoggedSeat};
use mine_core::rng::Seed;
use mine_core::run::Run;
use mine_core::{hex, Action, Json};
use mine_poker::{Phase, PokerHu};
use mine_poker_crypto::ctx::Hash;
use mine_poker_crypto::group::{Scalar, G1};
use mine_poker_crypto::{deck, group, key, reveal, shuffle};

pub const BUY_IN: u128 = 200_000;
pub const INIT: Seed = [7u8; 32];
pub const ROUND_SEED: Seed = [9u8; 32];

fn unhex(s: &str) -> Vec<u8> {
    mine_core::parse_hex(s).expect("0x hex")
}

/// The context every test hand binds to: test chain/rules/table/hand/roster values.
pub fn test_ctx() -> mine_poker::Context {
    mine_poker::Context {
        chain_id: [1u8; 32],
        rules_hash: [2u8; 32],
        table: 42,
        hand: 42,
        roster: vec![[0xa0; 32], [0xb0; 32]],
    }
}

/// The options a hand at `test_ctx` configures from (what `poker_hu_bind` writes on chain).
pub fn test_options(ctx: &mine_poker::Context, act_ms: i64) -> Json {
    let mut o = mine_poker::options(act_ms);
    let Json::Obj(map) = &mut o else {
        unreachable!()
    };
    map.insert(
        "ctx".into(),
        Json::obj([
            ("chainId", Json::from(hex(&ctx.chain_id))),
            ("rulesHash", Json::from(hex(&ctx.rules_hash))),
            ("table", Json::Int(ctx.table as i64)),
            ("hand", Json::Int(ctx.hand as i64)),
            (
                "roster",
                Json::Arr(ctx.roster.iter().map(|k| Json::from(hex(k))).collect()),
            ),
        ]),
    );
    o
}

pub fn test_config(ctx: &mine_poker::Context) -> HeatConfig {
    HeatConfig {
        game: "poker-hu".to_string(),
        seats: 2,
        buy_in: BUY_IN.to_string(),
        payout_bps: vec![10_000],
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: test_options(ctx, 1_000),
    }
}

/// One seat's client: the secret share `x` stays here and only here.
pub struct Client {
    pub seat: usize,
    pub x: Scalar,
    pub y: G1,
}

pub struct Driver {
    pub run: Run<PokerHu>,
    pub clients: [Client; 2],
    pub actions: Vec<LoggedAction>,
    pub h0: Hash,
}

impl Driver {
    /// A fresh hand in the Keys phase. `secret_seed` derives the seats' shares — in a real
    /// client each seat generates `x` itself; the test keeps both so it can play both sides.
    pub fn new(ctx: &mine_poker::Context, secret_seed: &Hash) -> Driver {
        let config = test_config(ctx);
        let run = Run::new(PokerHu, config, &INIT).expect("a hand opens");
        let h0 = run.state.ctx.h0();
        let clients = [0, 1].map(|seat| {
            let (x, y) = key::share_from_seed(secret_seed, seat as u8);
            Client { seat, x, y }
        });
        Driver {
            run,
            clients,
            actions: Vec::new(),
            h0,
        }
    }

    /// Apply a seat's action at a fixed `ms_in`, logging it as a heat would.
    pub fn apply(&mut self, seat: usize, action: Action) -> Option<mine_core::Refusal> {
        let phase = self.run.index;
        let refusal = self.run.apply(seat, &action, 10);
        if refusal.is_none() {
            self.actions.push(LoggedAction {
                phase,
                seat,
                ms_in: 10,
                action,
            });
        }
        refusal
    }

    /// The seat's key post for the Keys phase.
    pub fn key_action(&self, seat: usize) -> Action {
        let c = &self.clients[seat];
        let pop = key::prove_pop(&self.h0, seat as u8, &c.x);
        Action::new("key")
            .with_str("pub", &hex(&group::point_encode(&c.y)))
            .with_str("pop", &hex(&key::pop_encode(&pop)))
    }

    /// The seat's shuffle post, proved with the real Bayer-Groth ZK backend for the phase's
    /// `h_k` and the deck as it stands.
    pub fn shuffle_action(&self, seat: usize) -> Action {
        let s = &self.run.state;
        let inn = *s.deck.as_deref().expect("the deck is built");
        let joint = s.joint.expect("joint key");
        let h = s.h;
        let perm_seed = mine_poker_crypto::ctx::keccak(&[&h, b"test-perm", &[seat as u8]]);
        let mask_seed = mine_poker_crypto::ctx::keccak(&[&h, b"test-masks", &[seat as u8]]);
        let (out, proof) = shuffle::prove_shuffle(
            &h,
            &inn,
            &shuffle::sample_perm(&perm_seed),
            &shuffle::sample_masks(&mask_seed),
            &joint,
        )
        .expect("the real Bayer-Groth prover runs");
        Action::new("shuffle")
            .with_str("deck", &hex(&deck::deck_encode(&out)))
            .with_str("proof", &hex(&proof))
    }

    /// Locally decodes `seat`'s two hole cards using only `seat`'s private share `x` and the
    /// opponent's posted `Holes` tokens from public state (POKER-HEADSUP §7).
    pub fn local_hole_cards(&self, seat: usize) -> Option<[u8; 2]> {
        let s = &self.run.state;
        let deck_ = s.deck.as_deref()?;
        let other = 1 - seat;
        let positions = [seat as u8, (seat + 2) as u8];
        let mut cards = [0u8; 2];
        for (idx, &pos) in positions.iter().enumerate() {
            let t_other = s.tokens.get(&(other, pos))?;
            let c = &deck_[pos as usize];
            let t_self = group::mul(&c.u, &self.clients[seat].x);
            let m = group::sub(&c.v, &group::add(t_other, &t_self));
            cards[idx] = deck::card_index(&m)?;
        }
        Some(cards)
    }

    /// The seat's token post for the phase's required positions.
    pub fn token_action(&self, seat: usize) -> Action {
        let s = &self.run.state;
        let positions: Vec<u8> = s
            .required(seat)
            .into_iter()
            .filter(|p| !s.tokens.contains_key(&(seat, *p)))
            .collect();
        self.token_action_for(seat, &positions)
    }

    /// The seat's token post for chosen positions — for malicious tests.
    pub fn token_action_for(&self, seat: usize, positions: &[u8]) -> Action {
        let s = &self.run.state;
        let deck_ = *s.deck.as_deref().expect("the deck is built");
        let c = &self.clients[seat];
        let mut tokens = Vec::new();
        let mut proofs = Vec::new();
        for &pos in positions {
            let (t, p) =
                reveal::prove_token(&s.h, seat as u8, pos, &c.y, &deck_[pos as usize].u, &c.x)
                    .expect("token proves");
            tokens.extend_from_slice(&group::point_encode(&t));
            proofs.extend_from_slice(&reveal::dleq_encode(&p));
        }
        let of = positions
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(",");
        Action::new("token")
            .with_str("of", &of)
            .with_str("tokens", &hex(&tokens))
            .with_str("proofs", &hex(&proofs))
    }

    /// A betting action: "fold", "check", "call", "allin", or a raise-to amount.
    pub fn bet(&mut self, seat: usize, action: Action) {
        assert!(
            self.apply(seat, action).is_none(),
            "seat {seat}'s bet refused in {:?}",
            self.run.state.phase
        );
    }

    /// Play out the posts a token/key/shuffle phase takes from each seat, then advance.
    pub fn posts_and_advance(&mut self) {
        for _ in 0..4 {
            match self.run.state.phase {
                Phase::Keys => {
                    for seat in 0..2 {
                        if self.run.state.pubs[seat].is_none() {
                            let a = self.key_action(seat);
                            assert!(self.apply(seat, a).is_none());
                        }
                    }
                }
                Phase::Shuffle(i) => {
                    let a = self.shuffle_action(i);
                    assert!(self.apply(i, a).is_none());
                }
                Phase::Holes | Phase::Board(_) | Phase::Runout | Phase::Showdown => {
                    for seat in 0..2 {
                        if !self.run.state.tokens_in(seat) && !self.run.state.mucked[seat] {
                            let a = self.token_action(seat);
                            assert!(self.apply(seat, a).is_none());
                        }
                    }
                }
                _ => {}
            }
            self.advance();
        }
    }

    /// Close the phase and advance; the first advance takes the round-0 seed.
    pub fn advance(&mut self) {
        let seed = self
            .run
            .seed_needed()
            .and_then(|r| (r == 0).then_some(ROUND_SEED));
        self.run.advance(seed.as_ref()).expect("the phase advances");
    }

    /// The transcript of the hand as driven so far.
    pub fn heat_log(&self) -> HeatLog {
        HeatLog {
            heat: "test-heat".to_string(),
            config: self.run.config.clone(),
            seats: (0..2)
                .map(|i| LoggedSeat {
                    name: format!("seat{i}"),
                    bot: false,
                    key: hex(&self.run.state.ctx.roster[i]),
                })
                .collect(),
            init: INIT,
            rounds: vec![Some(ROUND_SEED)],
            actions: self.actions.clone(),
        }
    }
}
