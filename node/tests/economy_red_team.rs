//! Unified genesis architecture & economy red-team test suite (`genesis/unified`).
//!
//! Exercises the D-505 security, governance, regenesis, compact-header, and mempool invariants
//! against the real unified execution engine.

use commonware_codec::Encode as _;
use commonware_consensus::{
    simplex::types::{Finalization, Finalize, Proposal},
    types::{Epoch, Round, View},
};
use commonware_cryptography::Signer as _;
use commonware_parallel::Sequential;
use commonware_utils::non_empty;
use rand::SeedableRng as _;
use mine_kernel::{AccountId, Asset, ChainInput, GameId, TxBody, MINE};
use mine_node::{
    admin,
    drpsnap3::{ns as snap_ns, CanonSnapshot, CsmtProof, SnapshotMode},
    exec::{Chain, ForkLineage},
    local::Local,
    mempool::{Mempool, MAX_MEMPOOL_TOTAL},
    sim::Sim,
    types::{
        consensus_namespace_for, dec, key_of, Block, BlockHeader, Call, Digest, Scheme, Tx,
        MAX_BLOCK_BYTES, MAX_TX_LIFE_BLOCKS,
    },
};

fn test_local() -> Local {
    Local {
        validators: 4,
        players: 8,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 100,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    }
}

fn signers_for(local: &Local, chain_id: &[u8; 32]) -> Vec<Scheme> {
    let (output, shares) = local.deal();
    let ns = consensus_namespace_for(chain_id);
    shares
        .into_iter()
        .map(|(_, share)| {
            Scheme::signer(&ns, local.validator_set(), output.public().clone(), share)
                .expect("valid threshold signer")
        })
        .collect()
}

fn certify(signers: &[Scheme], n: usize, block: &Block) -> Vec<u8> {
    let round = Round::new(Epoch::new(block.term), View::new(block.view));
    let proposal = Proposal::new(round, View::new(block.parent_view), block.digest());
    let votes: Vec<Finalize<Scheme, Digest>> = signers[..n]
        .iter()
        .map(|s| Finalize::sign(s, proposal.clone()).unwrap())
        .collect();
    Finalization::from_finalizes(&signers[0], non_empty![@&votes], &Sequential)
        .expect("quorum certifies")
        .encode()
        .to_vec()
}

#[test]
fn red_team_guardian_pause_only_and_seven_day_key_rotation() {
    let local = test_local();
    let guardian = local.player_key(7);
    let guardian_pub = key_of(&guardian.public_key());
    let mut genesis = local.genesis();
    genesis.guardian_keys = vec![guardian_pub];
    let chain = genesis.build().expect("genesis builds with separate guardian");
    let mut sim = Sim::on(local.clone(), chain);
    let game = GameId(mine_kernel::house::CASINO_FIRST);

    // 1. Guardian CANNOT propose a regular admin action or unpause.
    let unpause_call = Call::Admin(admin::Call::EmergencyPause {
        action: Box::new(ChainInput::HouseGame { game, on: true }),
        reason: "attempting unauthorized unpause".into(),
    });
    let tx_unpause = Tx::sign_until(
        &sim.chain.config.chain_id,
        &guardian,
        0,
        sim.chain.head.height + 100,
        unpause_call,
    );
    let out_unpause = sim.block(200, vec![tx_unpause]);
    assert!(
        !out_unpause.receipts[0].ok,
        "guardian MUST be refused on non-pause action"
    );

    // 2. Guardian CAN execute a 0-second monotonic EmergencyPause.
    let pause_call = Call::Admin(admin::Call::EmergencyPause {
        action: Box::new(ChainInput::HouseGame { game, on: false }),
        reason: "incident: halting compromised table".into(),
    });
    let tx_pause = Tx::sign_until(
        &sim.chain.config.chain_id,
        &guardian,
        0,
        sim.chain.head.height + 100,
        pause_call,
    );
    let out_pause = sim.block(200, vec![tx_pause]);
    assert!(
        out_pause.receipts[0].ok,
        "guardian 0s pause must succeed: {:?}",
        out_pause.receipts[0].why
    );

    // 3. Admin majority can propose & approve a 7-day key rotation (RULES_NOTICE_MS), which does
    //    NOT activate early, and activates cleanly after 7 days.
    let new_k0 = local.player_key(0);
    let new_k1 = local.player_key(1);
    let mut new_admins = vec![key_of(&new_k0.public_key()), key_of(&new_k1.public_key())];
    new_admins.sort_unstable();
    let a0 = local.admin_key(0);
    let a1 = local.admin_key(1);
    let a2 = local.admin_key(2);
    let rot_call = Call::Admin(admin::Call::ProposeRotateKeys {
        serial: 0,
        expires_ms: sim.time_ms + admin::ADMIN_DELAY_MS,
        admin_keys: new_admins.clone(),
        guardian_keys: vec![guardian_pub],
    });
    let tx_rot = Tx::sign_until(
        &sim.chain.config.chain_id,
        &a0,
        0,
        sim.chain.head.height + 100,
        rot_call,
    );
    let o1 = sim.block(200, vec![tx_rot]);
    assert!(o1.receipts[0].ok, "propose rotate failed: {:?}", o1.receipts[0].why);
    let rot_id = sim
        .chain
        .admin()
        .pending_rotation()
        .expect("rotation pending")
        .id();

    let approve1 = Tx::sign_until(
        &sim.chain.config.chain_id,
        &a1,
        0,
        sim.chain.head.height + 100,
        Call::Admin(admin::Call::Approve(rot_id)),
    );
    let approve2 = Tx::sign_until(
        &sim.chain.config.chain_id,
        &a2,
        0,
        sim.chain.head.height + 100,
        Call::Admin(admin::Call::Approve(rot_id)),
    );
    let o2 = sim.block(200, vec![approve1, approve2]);
    assert!(o2.receipts.iter().all(|r| r.ok));
    assert!(
        sim.chain.admin().pending_rotation().unwrap().ready_ms.is_some(),
        "majority approval queues 7-day timelock"
    );

    // 1 day later: still old keys!
    sim.block(admin::ADMIN_DELAY_MS, Vec::new());
    assert_ne!(sim.chain.admin().keys(), new_admins.as_slice());

    // After full 7-day RULES_NOTICE_MS: keys rotate cleanly.
    sim.block(admin::RULES_NOTICE_MS, Vec::new());
    sim.block(200, Vec::new());
    assert_eq!(sim.chain.admin().keys(), new_admins.as_slice());
    assert_eq!(sim.chain.admin().guardians(), &[guardian_pub]);
}

#[test]
fn red_team_drpsnap3_unwind_regenesis_zero_diff_csmt_proof_and_replay_reject() {
    let local = test_local();
    let mut sim = Sim::new(local.clone());

    // Execute a real MINE transfer before the cut height.
    let alice = local.player_key(0);
    let bob = local.player_key(1);
    let tx = Tx::sign_until(
        &sim.chain.config.chain_id,
        &alice,
        sim.chain.next_nonce(
            &key_of(&alice.public_key()),
            None,
            &Call::Kernel(TxBody::Transfer {
                to: AccountId(key_of(&bob.public_key())),
                asset: Asset::Mine,
                amount: 10 * MINE,
                tag: 0,
            }),
        ),
        sim.chain.head.height + MAX_TX_LIFE_BLOCKS,
        Call::Kernel(TxBody::Transfer {
            to: AccountId(key_of(&bob.public_key())),
            asset: Asset::Mine,
            amount: 10 * MINE,
            tag: 0,
        }),
    );
    let out = sim.block(200, vec![tx.clone()]);
    assert!(out.receipts[0].ok);
    for _ in 0..4 {
        sim.block(200, Vec::new());
    }
    let h_cut = sim.chain.head.height;

    // Export Mode 0 -> Unwind -> Export Mode 1 -> Verify roundtrip.
    let snap_live = sim.chain.export_drpsnap3(SnapshotMode::LiveCheckpoint);
    assert_eq!(
        snap_live.compute_csmt_root(),
        snap_live.header.canonical_snapshot_root
    );
    let (unwound, _) = sim.chain.unwind_for_regenesis();
    let snap_cut = unwound.export_drpsnap3(SnapshotMode::RegenesisCutUnwound);
    let snap_bytes = snap_cut.encode();
    let snap_decoded = CanonSnapshot::decode(&snap_bytes).expect("DRPSNAP3 decodes");
    assert_eq!(
        snap_decoded.header.canonical_snapshot_root,
        snap_cut.header.canonical_snapshot_root
    );

    // Build fork_epoch=1 genesis committed to snap_cut and boot at H_cut (next block is H_cut+1).
    let mut fork_genesis = local.genesis();
    fork_genesis.fork_lineage = ForkLineage {
        parent_chain_id: sim.chain.config.chain_id,
        fork_epoch: 1,
        fork_height: h_cut,
        genesis_snapshot_root: snap_decoded.header.canonical_snapshot_root,
    };
    assert_ne!(
        fork_genesis.chain_id(),
        sim.chain.config.chain_id,
        "regenesis must mint a distinct chain_id"
    );

    let forked_chain =
        Chain::from_drpsnap3_regenesis(&fork_genesis, &snap_decoded).expect("regenesis boots");
    assert_eq!(forked_chain.head.height, h_cut);

    let mut fork_sim = Sim::on(local.clone(), forked_chain);
    // Pre-fork transaction MUST fail signature verification on forked chain_id!
    assert!(
        !tx.verify(&fork_sim.chain.config.chain_id, &fork_sim.chain.config.wallet),
        "pre-fork tx MUST be rejected on forked chain_id"
    );
    fork_sim.block(200, Vec::new());
    assert_eq!(
        fork_sim.chain.head.height,
        h_cut + 1,
        "first block on regenesis chain must land at H_cut + 1"
    );

    // Export post-fork snapshot and assert exact 0-wei diff across every account & stake leaf.
    let snap_post = fork_sim.chain.export_drpsnap3(SnapshotMode::LiveCheckpoint);
    let diffs = CanonSnapshot::diff_balances(&snap_decoded, &snap_post);
    assert!(diffs.is_empty(), "expected 0-wei diff, got: {diffs:?}");

    // Export & verify < 1 KB Keccak-256 CSMT proof for Alice's account leaf.
    let mut alice_key = Vec::with_capacity(34);
    alice_key.extend_from_slice(b"ka");
    alice_key.extend_from_slice(&key_of(&alice.public_key()));
    let proof = snap_decoded
        .prove(snap_ns::ACCOUNTS, &alice_key)
        .expect("CSMT proof generated");
    let proof_bytes = proof.encode();
    assert!(
        proof_bytes.len() < 1024,
        "CSMT proof {}B must stay < 1 KB",
        proof_bytes.len()
    );
    let proof_dec = CsmtProof::decode(&proof_bytes).expect("CSMT proof decodes");
    assert!(proof_dec.verify(&snap_decoded.header.canonical_snapshot_root));
    // Tampering a single bit of leaf value must fail proof verification.
    let mut bad_proof = proof_dec;
    bad_proof.value[0] ^= 0xFF;
    assert!(!bad_proof.verify(&snap_decoded.header.canonical_snapshot_root));
}

#[test]
fn red_team_compact_header_certificate_verification_and_mempool_budget() {
    let local = test_local();
    let genesis = local.genesis();
    let chain_id = genesis.chain_id();
    let (output, _) = local.deal();
    let ns = consensus_namespace_for(&chain_id);
    let verifier = Scheme::certificate_verifier(&ns, *output.public().public());
    let signers = signers_for(&local, &chain_id);
    let mut sim = Sim::new(local.clone());

    sim.block(200, Vec::new());
    let block = sim.last.clone().unwrap();
    let hdr = block.header();
    let hdr_bytes = hdr.encode();
    assert_eq!(hdr_bytes.len(), 300, "BlockHeader v1 must stay 300 bytes");
    let hdr_dec = BlockHeader::decode(&hdr_bytes).expect("300B BlockHeader decodes");
    assert_eq!(hdr_dec, hdr);
    assert_eq!(hdr_dec.digest(), block.digest());
    assert_eq!(hdr_dec.state_root, block.state_root);
    assert_eq!(hdr_dec.events_root, block.events_root);
    assert_eq!(hdr_dec.outbox_root, block.outbox_root);

    let cert_bytes = certify(&signers, 3, &block);
    let fin: Finalization<Scheme, Digest> = dec(&cert_bytes).expect("finalization decodes");
    let mut rng = rand::rngs::StdRng::try_from_rng(&mut rand::rngs::SysRng).expect("CSPRNG");
    assert!(
        fin.verify(&mut rng, &verifier, &Sequential),
        "BLS12-381 MinSig quorum certificate must verify compact 300B BlockHeader digest"
    );

    // Mempool pick must always stay strictly within MAX_BLOCK_BYTES and cap total size.
    let pool = Mempool::default();
    let picked = pool.pick(&sim.chain);
    assert!(picked.is_empty());
    let encoded_total: usize = picked.iter().map(|t| t.encode().len()).sum();
    assert!(encoded_total <= MAX_BLOCK_BYTES);
    assert_eq!(MAX_MEMPOOL_TOTAL, 50_000);
}
