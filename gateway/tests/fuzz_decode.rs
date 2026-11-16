//! Fuzzing what a gateway decodes from the wire: every request line is `Json::parse`, a
//! `submit` is `Tx::decode` then `Tx::check`, a `sub`'s fields are cast, and a streamed
//! message's frames are `read_frame` (fuzzed in `ws.rs`'s own tests). None of it may panic,
//! whatever arrives (HANDOFF.md section 7, item 29). The decoders the light client runs on a
//! gateway's answers are fuzzed in `mine-light`'s own tests.
use commonware_cryptography::Signer as _;
use mine_core::Json;
use mine_gateway::hub::{Allowance, Hub, Subscription};
use mine_kernel::{AccountId, Asset, TxBody, MINE};
use mine_light::light::Anchor;
use mine_node::{
    local::Local,
    sim::Sim,
    tree::Proof,
    types::{key_of, Block, Call, Tx},
};
use mine_registry::{Handoff, Motion};
use proptest::prelude::*;
use std::{collections::BTreeMap, sync::Mutex, time::Instant};

fn local() -> Local {
    Local {
        validators: 4,
        players: 4,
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

/// Any short text.
fn arb_text() -> impl Strategy<Value = String> {
    prop::string::string_regex("(?s).{0,96}").unwrap()
}

/// A JSON scalar.
fn arb_scalar() -> impl Strategy<Value = Json> {
    prop_oneof![
        Just(Json::Null),
        any::<bool>().prop_map(Json::Bool),
        any::<i64>().prop_map(Json::Int),
        arb_text().prop_map(Json::from),
        prop::collection::vec(any::<u8>(), 0..24)
            .prop_map(|b| Json::from(String::from_utf8_lossy(&b).into_owned())),
    ]
}

/// Any JSON value, objects and arrays a few levels deep.
fn arb_json() -> impl Strategy<Value = Json> {
    arb_scalar().prop_recursive(4, 48, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Json::Arr),
            prop::collection::vec((arb_text(), inner.clone()), 0..6).prop_map(|pairs| {
                Json::Obj(pairs.into_iter().collect::<BTreeMap<String, Json>>())
            }),
        ]
    })
}

/// A field value of whatever shape a client might send for one of `answer`'s reads: ints
/// across the whole range, hex-looking strings, bools, arrays, null, nested objects.
fn arb_field() -> impl Strategy<Value = Json> {
    prop_oneof![
        any::<i64>().prop_map(Json::Int),
        any::<u64>().prop_map(|n| Json::Int((n % (i64::MAX as u64)) as i64)),
        any::<bool>().prop_map(Json::Bool),
        Just(Json::Null),
        arb_text().prop_map(Json::from),
        prop::collection::vec(any::<u8>(), 0..40).prop_map(|b| Json::from(mine_core::hex(&b))),
        prop::collection::vec(arb_scalar(), 0..4).prop_map(Json::Arr),
        (arb_text(), arb_scalar()).prop_map(|(k, v)| Json::Obj([(k, v)].into_iter().collect())),
    ]
}

const FIELD_NAMES: [&str; 18] = [
    "address", "owner", "key", "tx", "table", "seat", "full", "proofs", "presence", "watch",
    "game", "stake", "top", "from", "tier", "leaf", "proof", "height",
];

/// A request `Hub::answer` might be asked: a known or unknown `t`, with fields it reads
/// present in some shape.
fn arb_request() -> impl Strategy<Value = Json> {
    let kinds = [
        "describe",
        "sub",
        "account",
        "owned",
        "read",
        "balance",
        "standing",
        "market",
        "social",
        "trades",
        "house",
        "jackpot",
        "presence",
        "holders",
        "houseAccount",
        "handoffs",
        "lobby",
        "submit",
        "not-a-kind",
    ];
    (
        prop::sample::select(kinds.to_vec()),
        arb_json(),
        prop::collection::vec(
            (prop::sample::select(FIELD_NAMES.to_vec()), arb_field()),
            0..18,
        ),
    )
        .prop_map(|(kind, a, fields)| {
            let mut pairs: BTreeMap<String, Json> = BTreeMap::new();
            pairs.insert("t".into(), Json::from(kind));
            pairs.insert("address".into(), a);
            for (k, v) in fields {
                pairs.insert(k.into(), v);
            }
            Json::Obj(pairs)
        })
}

/// Byte-level edits to a valid encoding: flips, a cut, an extension.
fn edits_of(base: Vec<u8>) -> impl Strategy<Value = Vec<u8>> {
    (
        prop::collection::vec((any::<u32>(), any::<u8>()), 0..12),
        0usize..=base.len(),
        prop::collection::vec(any::<u8>(), 0..8),
    )
        .prop_map(move |(flips, cut, extra)| {
            let mut out = base[..cut].to_vec();
            for (at, v) in flips {
                let i = at as usize % out.len().max(1);
                if let Some(slot) = out.get_mut(i) {
                    *slot ^= v | 1;
                }
            }
            out.extend_from_slice(&extra);
            out
        })
}

/// Signed transactions of one call each, of the shapes a client can send: mutations of them
/// exercise the decoder's deep paths rather than its first-byte refusal.
fn signed_tx_bytes() -> Vec<Vec<u8>> {
    let local = local();
    let sim = Sim::new(local.clone());
    let payer = local.player_key(0);
    let payee = local.player_key(1);
    let to = AccountId(key_of(&payee.public_key()));
    let calls = vec![
        Call::Kernel(TxBody::Transfer {
            to,
            asset: Asset::Mine,
            amount: 5 * MINE,
            tag: 0,
        }),
        Call::HouseAct(mine_house::HouseAct {
            round: 1,
            step: 0,
            action: 0,
        }),
        Call::HouseGlow(mine_house::HouseGlow {
            to,
            game: mine_kernel::GameId(100),
            seq: 3,
        }),
        Call::Delay {
            table: 7,
            round: 2,
            value: [9; 32],
            proof: vec![1, 2, 3],
        },
        Call::Claim {
            minute: 42,
            commitment: [4; 32],
        },
        Call::Handoff(vec![0xab; 33]),
        Call::Vote(Motion::Advance {
            to: mine_registry::Stage::Open,
        }),
    ];
    calls
        .into_iter()
        .map(|call| Tx::sign(&sim.chain.config.chain_id, &payer, 0, call).encode())
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// The gateway's JSON decoder: arbitrary text, and whatever it parses must survive
    /// `canonical` and parse back to the same value.
    #[test]
    fn json_parse_and_canonical_never_panics(text in arb_text()) {
        if let Ok(value) = Json::parse(&text) {
            let canonical = value.canonical();
            prop_assert_eq!(Json::parse(&canonical), Ok(value));
        }
    }

    /// Bytes that are not UTF-8 reach the decoder only through `String::from_utf8`, which the
    /// fronts apply first; fuzz both doors.
    #[test]
    fn json_parse_on_lossy_text_never_panics(
        bytes in prop::collection::vec(any::<u8>(), 0..2048),
    ) {
        let text = String::from_utf8_lossy(&bytes);
        if let Ok(value) = Json::parse(&text) {
            let _ = value.canonical();
        }
    }

    /// `Tx::decode`, `Call::decode`, `Block::decode`, `Handoff::decode`, `Motion::decode`,
    /// `Anchor::decode` and `Proof::decode` on arbitrary bytes: none may panic.
    #[test]
    fn the_binary_decoders_never_panic_on_arbitrary_bytes(
        bytes in prop::collection::vec(any::<u8>(), 0..4096),
    ) {
        let _ = Tx::decode(&bytes);
        let _ = Call::decode(&bytes);
        let _ = Block::decode(&bytes);
        let _ = Handoff::decode(&bytes);
        let _ = Motion::decode(&bytes);
        let _ = Anchor::decode(&bytes);
        let _ = Proof::decode(&bytes);
        let _ = mine_node::types::dec::<mine_node::types::Seed>(&bytes);
    }

    /// A valid encoding with a few bytes flipped, cut or extended still decodes without a
    /// panic, and never into something that re-encodes differently.
    #[test]
    fn mutated_valid_encodings_never_panic(
        bytes in Just(signed_tx_bytes())
            .prop_flat_map(|all| prop::sample::select(all).prop_flat_map(edits_of)),
    ) {
        if let Some(tx) = Tx::decode(&bytes) {
            prop_assert!(tx.encode() == bytes);
        }
        let _ = Call::decode(&bytes);
        let _ = Block::decode(&bytes);
        let _ = Handoff::decode(&bytes);
        let _ = Proof::decode(&bytes);
    }

    /// Every request the hub is asked, of whatever shape: `answer` returns or refuses, never
    /// panics.
    #[test]
    fn hub_answer_never_panics(request in arb_request()) {
        let sim = Sim::new(local());
        let hub = Hub::new(sim.chain.clone());
        let now = Instant::now();
        let mut reads = Allowance::new(now);
        let _ = hub.answer(
            &request,
            &Mutex::new(Subscription::default()),
            &mut reads,
            now,
        );
    }

    /// A `submit` of arbitrary bytes: decode, signature check, owner check, quota.
    #[test]
    fn hub_accept_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
        let sim = Sim::new(local());
        let hub = Hub::new(sim.chain.clone());
        let _ = hub.accept(bytes, Instant::now());
    }
}
