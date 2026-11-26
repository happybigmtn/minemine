//! Fuzzing the light client's checkers: the anchor, the handoff and block decoders, and above
//! all the proof check (`Light::read` → `Proof::decode` + `Proof::verify`) a lying gateway's
//! bytes meet (HANDOFF.md section 7, item 29). The gateway's own decoders are fuzzed in
//! `mine-gateway`'s tests.
use commonware_codec::codec::Encode;
use commonware_consensus::{
    simplex::types::{Finalization, Finalize, Proposal},
    types::{Epoch, Round, View},
};
use commonware_cryptography::Signer as _;
use commonware_parallel::Sequential;
use commonware_utils::non_empty;
use mine_core::Json;
use mine_light::light::{Anchor, Light, LightError, Seen};
use mine_node::{
    exec::account_key,
    local::Local,
    sim::Sim,
    tree::{Proof, Tree},
    types::{key_of, Block, Digest, Scheme},
};
use mine_registry::Handoff;
use proptest::prelude::*;
use std::collections::BTreeMap;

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

/// The first term's validators as signers, as the gateway's tests make them.
fn signers(local: &Local) -> Vec<Scheme> {
    let (output, shares) = local.deal();
    let ns = mine_node::types::consensus_namespace_for(&local.genesis().chain_id());
    shares
        .into_iter()
        .map(|(_, share)| {
            Scheme::signer(
                &ns,
                local.validator_set(),
                output.public().clone(),
                share,
            )
            .unwrap()
        })
        .collect()
}

/// A finality certificate for a block, signed by the first `n` of `signers`.
fn certify(signers: &[Scheme], n: usize, block: &Block) -> Vec<u8> {
    let round = Round::new(Epoch::new(block.term), View::new(block.view));
    let proposal = Proposal::new(round, View::new(block.parent_view), block.digest());
    let votes: Vec<Finalize<Scheme, Digest>> = signers[..n]
        .iter()
        .map(|s| Finalize::sign(s, proposal.clone()).unwrap())
        .collect();
    Finalization::from_finalizes(&signers[0], non_empty![@&votes], &Sequential)
        .expect("a quorum certifies")
        .encode()
        .to_vec()
}

/// A client that has verified one real block, and a real leaf's proof under its root.
struct World {
    light: Light,
    block: Block,
    certificate: Vec<u8>,
    key: Vec<u8>,
    leaf: Option<Vec<u8>>,
    proof: Vec<u8>,
}

fn world() -> World {
    let local = local();
    let mut light = Light::new(&local.genesis()).unwrap();
    let signers = signers(&local);
    let mut sim = Sim::new(local);
    let payer = sim.local.player_key(0);
    sim.block(200, Vec::new());
    let block = sim.last.clone().unwrap();
    let certificate = certify(&signers, 3, &block);
    assert_eq!(
        light.block(&block.encode(), Some(&certificate)),
        Ok(Seen::Final(vec![block.height]))
    );
    let key = account_key(&key_of(&payer.public_key()));
    let (leaf, proof) = sim.chain.prove(&key);
    World {
        light,
        block,
        certificate,
        key,
        leaf,
        proof: proof.encode(),
    }
}

/// Any short text.
fn arb_text() -> impl Strategy<Value = String> {
    prop::string::string_regex("(?s).{0,128}").unwrap()
}

/// Any JSON value a few levels deep, for `description` and friends.
fn arb_json() -> impl Strategy<Value = Json> {
    let leaf = prop_oneof![
        Just(Json::Null),
        any::<bool>().prop_map(Json::Bool),
        any::<i64>().prop_map(Json::Int),
        arb_text().prop_map(Json::from),
    ];
    leaf.prop_recursive(4, 48, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Json::Arr),
            prop::collection::vec((arb_text(), inner.clone()), 0..6).prop_map(|pairs| {
                Json::Obj(pairs.into_iter().collect::<BTreeMap<String, Json>>())
            }),
        ]
    })
}

/// Byte-level edits: flips, a cut, an extension.
fn edits_of(base: &[u8]) -> impl Strategy<Value = Vec<u8>> {
    let base = base.to_vec();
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

/// Every single-byte change of `bytes`, one at a time.
fn flips(bytes: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    (0..bytes.len()).flat_map(move |i| {
        (1..=255u8).map(move |x| {
            let mut b = bytes.to_vec();
            b[i] ^= x;
            b
        })
    })
}

#[test]
fn an_anchor_decodes_only_what_encodes_back() {
    for anchor in [
        Anchor {
            chain_id: [1; 32],
            rules_hash: [2; 32],
            frozen_hash: [3; 32],
            key: vec![4; 48],
            set: vec![[5; 32], [6; 32]],
        },
        Anchor {
            chain_id: [0; 32],
            rules_hash: [0; 32],
            frozen_hash: [0; 32],
            key: Vec::new(),
            set: vec![[7; 32]],
        },
    ] {
        assert_eq!(Anchor::decode(&anchor.encode()), Some(anchor));
    }
    // An empty set or trailing bytes is not an anchor.
    let mut empty_set = Anchor {
        chain_id: [0; 32],
        rules_hash: [0; 32],
        frozen_hash: [0; 32],
        key: vec![],
        set: vec![],
    }
    .encode();
    assert_eq!(Anchor::decode(&empty_set), None);
    empty_set.push(0);
    assert_eq!(Anchor::decode(&empty_set), None);
}

#[test]
fn a_proof_shows_its_leaf_and_nothing_else_is_taken_for_it() {
    let mut tree = Tree::new();
    tree.set(b"mine", Some(b"1000"));
    tree.set(b"other", Some(b"2000"));
    let root = tree.root();
    let proof = tree.prove(b"mine");
    assert_eq!(proof.verify(&root, b"mine", Some(b"1000")), Ok(()));
    assert_eq!(
        proof.verify(&root, b"mine", Some(b"1001")),
        Err(mine_node::tree::ProofError::WrongValue)
    );
    assert_eq!(
        proof.verify(&root, b"mine", None),
        Err(mine_node::tree::ProofError::WrongValue)
    );
    assert_eq!(
        proof.verify(&root, b"other", Some(b"2000")),
        Err(mine_node::tree::ProofError::WrongBucket)
    );
    // Every single-byte change of the encoding is refused: decode fails, or the proof no
    // longer shows the leaf under the root.
    let encoded = proof.encode();
    for changed in flips(&encoded) {
        match Proof::decode(&changed) {
            None => {}
            Some(p) => assert!(
                p.verify(&root, b"mine", Some(b"1000")).is_err(),
                "a one-byte change verified"
            ),
        }
    }
    // And so is every cut and extension.
    for cut in 0..encoded.len() {
        assert!(Proof::decode(&encoded[..cut]).is_none());
    }
    let mut longer = encoded.clone();
    longer.push(0);
    assert!(Proof::decode(&longer).is_none());
    // The decoded proof re-encodes to itself.
    assert_eq!(Proof::decode(&encoded), Some(proof.clone()));
}

#[test]
fn a_certified_block_makes_reads_check_and_every_tampering_fail() {
    let mut w = world();
    let height = w.block.height;
    // The genuine read verifies.
    assert_eq!(
        w.light.read(height, &w.key, w.leaf.as_deref(), &w.proof),
        Ok(())
    );
    // Every single-byte change of the proof is refused.
    for changed in flips(&w.proof) {
        assert!(
            w.light
                .read(height, &w.key, w.leaf.as_deref(), &changed)
                .is_err(),
            "a one-byte change of the proof verified"
        );
    }
    // The right proof does not show another leaf, nor the leaf under another key or height.
    assert!(w
        .light
        .read(height, &w.key, Some(b"forged"), &w.proof)
        .is_err());
    let mut other_key = w.key.clone();
    other_key[0] ^= 1;
    assert!(w
        .light
        .read(height, &other_key, w.leaf.as_deref(), &w.proof)
        .is_err());
    assert!(matches!(
        w.light
            .read(height + 1, &w.key, w.leaf.as_deref(), &w.proof),
        Err(LightError::NoRootAt(_))
    ));
    // Every single-byte change of the block is refused: it no longer decodes, or the
    // certificate is for another block.
    let block_bytes = w.block.encode();
    for changed in flips(&block_bytes) {
        assert!(
            w.light.block(&changed, Some(&w.certificate)).is_err(),
            "a one-byte change of the block was taken"
        );
    }
    // A one-byte change of the certificate at each position is refused too: it does not
    // decode, is for another block, or does not verify.
    for i in 0..w.certificate.len() {
        let mut changed = w.certificate.clone();
        changed[i] ^= 1;
        assert!(
            w.light.block(&block_bytes, Some(&changed)).is_err(),
            "a one-byte change of the certificate was taken"
        );
    }
    // A truncated or extended block is refused too.
    for cut in 0..block_bytes.len() {
        assert!(w
            .light
            .block(&block_bytes[..cut], Some(&w.certificate))
            .is_err());
    }
    let mut longer = block_bytes.clone();
    longer.push(0);
    assert!(w.light.block(&longer, Some(&w.certificate)).is_err());
    // And the genuine pair still verifies after every refusal.
    assert_eq!(
        w.light.block(&block_bytes, Some(&w.certificate)),
        Ok(Seen::Final(vec![height]))
    );
}

/// `Light::read` on pseudo-random heights, keys, leaves and proofs: `NoRootAt` or `BadProof`,
/// never a panic.
#[test]
fn light_read_never_panics_on_arbitrary_input() {
    let w = world();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..512 {
        let height = next();
        let key: Vec<u8> = (0..next() % 70).map(|_| next() as u8).collect();
        let leaf =
            (next() % 3 != 0).then(|| (0..next() % 300).map(|_| next() as u8).collect::<Vec<u8>>());
        let proof: Vec<u8> = (0..next() % 2100).map(|_| next() as u8).collect();
        let _ = w.light.read(height, &key, leaf.as_deref(), &proof);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// `Anchor::decode` on arbitrary bytes never panics; what it decodes re-encodes to itself.
    #[test]
    fn anchor_decode_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        if let Some(anchor) = Anchor::decode(&bytes) {
            prop_assert_eq!(Anchor::decode(&anchor.encode()), Some(anchor));
        }
    }

    /// `Handoff::decode` and the handoff check on arbitrary bytes never panic.
    #[test]
    fn handoff_decode_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
        let _ = Handoff::decode(&bytes);
        let anchor = Anchor {
            chain_id: [1; 32],
            rules_hash: [2; 32],
            frozen_hash: [3; 32],
            key: vec![4; 48],
            set: vec![[5; 32]],
        };
        let mut light = Light::from_anchor(&anchor);
        let _ = light.handoff(&bytes);
    }

    /// `Block::decode` inside `Light::block`, with and without a certificate, on arbitrary
    /// bytes: `NotABlock`, `Held` or a refusal, never a panic.
    #[test]
    fn light_block_never_panics_on_arbitrary_bytes(
        (block, certificate) in (
            prop::collection::vec(any::<u8>(), 0..2048),
            prop::collection::vec(any::<u8>(), 0..2048),
        ),
    ) {
        let anchor = Anchor {
            chain_id: [1; 32],
            rules_hash: [2; 32],
            frozen_hash: [3; 32],
            key: vec![4; 48],
            set: vec![[5; 32]],
        };
        let mut light = Light::from_anchor(&anchor);
        let _ = light.block(&block, Some(&certificate));
        let _ = light.block(&block, None);
    }

    /// `Light::description` on arbitrary JSON: `OtherRules`, never a panic.
    #[test]
    fn light_description_never_panics(description in arb_json()) {
        let anchor = Anchor {
            chain_id: [1; 32],
            rules_hash: [2; 32],
            frozen_hash: [3; 32],
            key: vec![4; 48],
            set: vec![[5; 32]],
        };
        let light = Light::from_anchor(&anchor);
        let _ = light.description(&description);
    }

    /// Mutations of a genuine block and certificate are refused, never taken.
    #[test]
    fn mutated_blocks_and_certificates_are_refused(
        (block_edits, cert_edits) in (
            edits_of(&world().block.encode()),
            edits_of(&world().certificate),
        ),
    ) {
        let mut w = world();
        if block_edits != w.block.encode() {
            assert!(w.light.block(&block_edits, Some(&w.certificate)).is_err());
        }
        if cert_edits != w.certificate {
            assert!(w.light.block(&w.block.encode(), Some(&cert_edits)).is_err());
        }
    }
}
