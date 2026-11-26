//! Regression tests for P0 chain security and correctness fixes (D-504):
//! 1. Unpredictable OS CSPRNG batch verification in `Snapshot::verify` (rejects forged batches
//!    tailored to the former fixed `StdRng::seed_from_u64(1)`).
//! 2. OS CSPRNG entropy in DKG (`Party::join`, `dkg::conclude`, `Party::finish`) producing
//!    distinct threshold keys and shares across independent runs.
//! 3. Domain-bound `consensus_namespace(&chain_id)` rejecting cross-chain / unbound certificates.
//! 4. Production P2P configuration (`Config::recommended`, never `Config::local` on non-loopback).
//! 5. `MAX_BLOCK_BYTES` enforcement in `Mempool::pick` / `Mempool::pick_within` preventing
//!    proposer retry deadlock.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use commonware_codec::Encode;
use commonware_consensus::{
    simplex::{
        scheme::bls12381_threshold::vrf,
        types::{Finalization, Finalize, Proposal},
    },
    types::{Epoch, Round, View},
};
use commonware_cryptography::{
    bls12381::primitives::{
        group::{Scalar, SmallScalar},
        variant::{MinSig, Variant},
    },
    ed25519, Signer as _,
};
use commonware_math::algebra::CryptoGroup;
use commonware_p2p::Ingress;
use commonware_parallel::Sequential;
use commonware_utils::{non_empty, Hostname};
use mine_house::{games, state::HouseBet, Bet};
use mine_node::{
    ceremony::{Party, Wire},
    dkg,
    local::Local,
    mempool::Mempool,
    sim::Sim,
    snapshot::{Snapshot, SnapshotError},
    types::{
        consensus_namespace_for, key_of, Block, Call, Digest, Key, Scheme, Tx, CONSENSUS_NAMESPACE,
        MAX_BLOCK_BYTES,
    },
    validator::{p2p_config, P2pProfile},
};
use rand::{rngs::StdRng, SeedableRng};

fn local(validators: usize, players: usize, start_ms: u64) -> Local {
    Local {
        validators,
        players,
        base_port: 0,
        start_ms,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    }
}

fn signers_with_namespace(local: &Local, namespace: &[u8]) -> Vec<Scheme> {
    let (output, shares) = local.deal();
    shares
        .into_iter()
        .map(|(_, share)| {
            Scheme::signer(
                namespace,
                local.validator_set(),
                output.public().clone(),
                share,
            )
            .expect("valid term-0 signer")
        })
        .collect()
}

fn certify(signers: &[Scheme], n: usize, block: &Block) -> Finalization<Scheme, Digest> {
    let round = Round::new(Epoch::new(block.term), View::new(block.view));
    let proposal = Proposal::new(round, View::new(block.parent_view), block.digest());
    let votes: Vec<Finalize<Scheme, Digest>> = signers[..n]
        .iter()
        .map(|s| Finalize::sign(s, proposal.clone()).expect("vote signs"))
        .collect();
    Finalization::from_finalizes(&signers[0], non_empty![@&votes], &Sequential)
        .expect("quorum certifies")
}

/// Craft a forged finalization whose `(vote_signature, seed_signature)` are BOTH individually
/// invalid, yet satisfy `s0 * vote_sig' + s1 * seed_sig' == s0 * vote_sig + s1 * seed_sig` for
/// the exact two 128-bit batch weights `(s0, s1)` drawn from `StdRng::seed_from_u64(1)`.
fn forge_for_fixed_seed_1(valid: &Finalization<Scheme, Digest>) -> Finalization<Scheme, Digest> {
    let mut predict = StdRng::seed_from_u64(1);
    let s0 = Scalar::from(SmallScalar::random(&mut predict));
    let s1 = Scalar::from(SmallScalar::random(&mut predict));
    let sig = valid.certificate.get().expect("valid certificate decodes");
    let delta = <MinSig as Variant>::Signature::generator() * &Scalar::from(7u64);
    let forged_cert: vrf::Certificate<MinSig> = vrf::Signature::<MinSig> {
        vote_signature: sig.vote_signature + &(delta * &s1),
        seed_signature: sig.seed_signature - &(delta * &s0),
    }
    .into();
    Finalization {
        proposal: valid.proposal.clone(),
        certificate: forged_cert,
    }
}

#[test]
fn crafted_malleable_finalization_batch_for_seed_1_is_rejected_by_snapshot() {
    let cfg = local(4, 8, 1_800_000_000_000);
    let genesis = cfg.chain();
    let ns = consensus_namespace_for(&genesis.config.chain_id);
    let signers = signers_with_namespace(&cfg, &ns);

    let mut sim = Sim::new(cfg.clone());
    sim.block(200, Vec::new());
    let block = sim.last.clone().expect("block produced");

    let valid = certify(&signers, 3, &block);
    let forged = forge_for_fixed_seed_1(&valid);

    let (output, _) = cfg.deal();
    let verifier = Scheme::certificate_verifier(&ns, *output.public().public());

    // Confirm our crafted invalid batch ACTUALLY fooled the old fixed-seed verifier.
    assert!(
        forged.verify(&mut StdRng::seed_from_u64(1), &verifier, &Sequential),
        "forged batch must pass fixed StdRng(1) to prove the test targets the real vulnerability"
    );

    // The fixed Snapshot::verify uses OS CSPRNG per verification and must reject the forged batch.
    let bad_snap = Snapshot::take(&sim.chain, &block, &forged.encode());
    assert_eq!(
        bad_snap.verify(&genesis).err(),
        Some(SnapshotError::BadCertificate),
        "Snapshot::verify must reject a crafted malleable batch"
    );

    // The genuine certificate still verifies cleanly.
    let good_snap = Snapshot::take(&sim.chain, &block, &valid.encode());
    assert!(good_snap.verify(&genesis).is_ok());
}

#[test]
fn dkg_produces_different_keys_across_runs() {
    let cfg = local(7, 8, 1_800_000_000_000);
    let chain_id = cfg.genesis().chain_id();
    let keys: Vec<ed25519::PrivateKey> = (0..7).map(|i| cfg.validator_key(i)).collect();
    let ids: Vec<Key> = keys.iter().map(|k| key_of(&k.public_key())).collect();

    let run_dkg = || -> (Vec<u8>, Vec<Vec<u8>>) {
        let info = dkg::info(&chain_id, 0, None, &ids, &ids).expect("dkg info");
        let mut parties: Vec<Party> = keys
            .iter()
            .map(|k| Party::join(&chain_id, 0, info.clone(), k, None, &ids, &ids))
            .collect();
        for from in 0..parties.len() {
            let dealings: Vec<(Key, Wire)> = parties[from].dealings().to_vec();
            for (to, wire) in dealings {
                let to_idx = ids.iter().position(|id| *id == to).expect("known player");
                let ack = parties[to_idx]
                    .receive(&ids[from], &wire)
                    .expect("dealing acked");
                assert!(parties[from].receive(&to, &ack).is_none());
            }
        }
        let mut logs = BTreeMap::new();
        for (i, p) in parties.iter_mut().enumerate() {
            assert!(p.all_acked());
            logs.insert(ids[i], p.log().expect("dealer log"));
        }
        let observed = dkg::conclude(&info, &logs);
        let pub_output = observed.output.expect("conclude succeeds");
        let group_key = dkg::group_key(pub_output.public());

        let mut shares = Vec::new();
        for party in parties {
            let (out, share) = party.finish(&logs).expect("player finishes");
            assert_eq!(dkg::group_key(out.public()), group_key);
            shares.push(share.encode().to_vec());
        }
        (group_key, shares)
    };

    let (key_a, shares_a) = run_dkg();
    let (key_b, shares_b) = run_dkg();

    assert_ne!(
        key_a, key_b,
        "independent DKG runs must produce distinct threshold group keys"
    );
    assert_ne!(
        shares_a, shares_b,
        "independent DKG runs must produce distinct player shares"
    );
}

#[test]
fn consensus_namespace_binds_chain_id_and_rejects_cross_chain_replay() {
    let cfg_a = local(4, 8, 1_800_000_000_000);
    let cfg_b = local(4, 8, 1_800_000_001_000);
    let genesis_a = cfg_a.chain();
    let genesis_b = cfg_b.chain();
    let id_a = genesis_a.config.chain_id;
    let id_b = genesis_b.config.chain_id;
    assert_ne!(id_a, id_b);

    let ns_a = consensus_namespace_for(&id_a);
    let ns_b = consensus_namespace_for(&id_b);
    assert_ne!(ns_a, ns_b, "distinct chains must have distinct namespaces");
    assert_ne!(
        ns_a.as_slice(),
        CONSENSUS_NAMESPACE,
        "bound namespace must extend the base prefix with chain_id"
    );

    let mut sim_a = Sim::new(cfg_a.clone());
    sim_a.block(200, Vec::new());
    let block_a = sim_a.last.clone().expect("block on chain A");

    // Same BLS key material signing under Chain B's namespace or the bare unbound prefix
    // must be rejected by Chain A's Snapshot::verify.
    let signers_b = signers_with_namespace(&cfg_a, &ns_b);
    let cert_from_b = certify(&signers_b, 3, &block_a);
    assert_eq!(
        Snapshot::take(&sim_a.chain, &block_a, &cert_from_b.encode())
            .verify(&genesis_a)
            .err(),
        Some(SnapshotError::BadCertificate),
        "certificate signed under another chain's namespace must be rejected"
    );

    let signers_unbound = signers_with_namespace(&cfg_a, CONSENSUS_NAMESPACE);
    let cert_unbound = certify(&signers_unbound, 3, &block_a);
    assert_eq!(
        Snapshot::take(&sim_a.chain, &block_a, &cert_unbound.encode())
            .verify(&genesis_a)
            .err(),
        Some(SnapshotError::BadCertificate),
        "certificate signed under bare unbound CONSENSUS_NAMESPACE must be rejected"
    );

    let signers_a = signers_with_namespace(&cfg_a, &ns_a);
    let cert_a = certify(&signers_a, 3, &block_a);
    assert!(Snapshot::take(&sim_a.chain, &block_a, &cert_a.encode())
        .verify(&genesis_a)
        .is_ok());
}

#[test]
fn p2p_config_uses_recommended_in_production_and_relaxes_only_on_loopback() {
    let cfg = local(4, 4, 1_800_000_000_000);
    let chain_id = cfg.genesis().chain_id();
    let signer = cfg.validator_key(0);
    let validators = cfg.validator_set();
    let peer_pk = cfg.validator_key(1).public_key();

    let loopback_listen = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4300);
    let loopback_peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4301);
    let public_listen = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)), 4300);
    let public_peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 11)), 4301);

    assert_eq!(
        P2pProfile::from_addresses(loopback_listen, &[(peer_pk.clone(), loopback_peer.into())]),
        P2pProfile::Loopback
    );
    assert_eq!(
        P2pProfile::from_addresses(public_listen, &[(peer_pk.clone(), public_peer.into())]),
        P2pProfile::Production
    );
    assert_eq!(
        P2pProfile::from_addresses(loopback_listen, &[(peer_pk.clone(), public_peer.into())]),
        P2pProfile::Production
    );
    let dns_peer = Ingress::Dns {
        host: Hostname::new("val1.prrp.fun").expect("valid hostname"),
        port: 4301,
    };
    assert_eq!(
        P2pProfile::from_addresses(loopback_listen, &[(peer_pk.clone(), dns_peer)]),
        P2pProfile::Production
    );

    let prod = p2p_config(
        P2pProfile::Production,
        signer.clone(),
        &chain_id,
        public_listen,
        &validators,
    );
    assert!(
        !prod.allow_private_ips,
        "production P2P config must reject private IPs (Config::recommended)"
    );
    assert_eq!(prod.peer_connection_cooldown, Duration::from_secs(60));

    let loop_cfg = p2p_config(
        P2pProfile::Loopback,
        signer,
        &chain_id,
        loopback_listen,
        &validators,
    );
    assert!(loop_cfg.allow_private_ips);
    assert_eq!(loop_cfg.peer_connection_cooldown, Duration::from_secs(1));
}

#[test]
fn mempool_pick_enforces_max_block_bytes_and_prevents_proposer_deadlock() {
    // 64 mined accounts (20..84) each placing 16 valid 48-bet roulette books -> 1,024 txs
    // (well below general_lane=2,000) totaling > 1.3 MiB (> MAX_BLOCK_BYTES).
    let cfg = local(4, 84, 1_800_000_000_000);
    let mut gen = cfg.genesis();
    gen.params.epoch_pool = 50_000 * mine_kernel::MINE;
    gen.params.halving_epochs = 1_000;
    gen.params.mining_daily_cap = 0;
    // Size house capacity so 1,024 roulette books fit without tripping the 5% table_open_bps cap.
    gen.params.house.k_min = 700_000 * mine_kernel::MINE;
    gen.params.house.table_open_bps = 1_000;
    let mut sim = Sim::on(cfg, gen.build().expect("genesis builds"));
    // Verify exact header overhead accounting against Block::encode for 0, 1, and 5 seeds.
    for seed_count in [0u64, 1, 5] {
        let seeds: Vec<_> = (1..=seed_count)
            .map(|v| sim.seed(mine_table::SeedId { term: 0, view: v }))
            .collect();
        let empty = Block {
            chain_id: sim.chain.config.chain_id,
            fork_epoch: sim.chain.config.fork_epoch,
            parent: sim.digest,
            height: 1,
            term: 0,
            view: seed_count + 1,
            parent_view: 0,
            timestamp: sim.time_ms + 200,
            leader: key_of(&sim.local.validator_key(0).public_key()),
            seeds: seeds.clone(),
            state_root: [0; 32],
            events_root: [0; 32],
            outbox_root: [0; 32],
            txs: Vec::new(),
        };
        assert_eq!(
            empty.encode().len(),
            Block::header_encoded_len(&seeds),
            "header_encoded_len must match Block::encode for {seed_count} seeds"
        );
    }

    let bets: Vec<Bet> = (0..games::MOST_BETS as u64)
        .map(|kind| Bet {
            kind,
            amount: games::LEAST_BET,
        })
        .collect();
    let call = Call::HouseBet(HouseBet {
        game: games::ROULETTE,
        bets,
        hand: None,
    });
    let until = sim.chain.head.height + mine_node::types::MAX_TX_LIFE_BLOCKS;
    let chain_id = sim.chain.config.chain_id;

    let mut pool = Mempool::default();
    let mut all_txs: Vec<Tx> = Vec::new();
    let mut total_tx_bytes = 0usize;
    for player_idx in 20..84 {
        let key = sim.local.player_key(player_idx);
        let base_nonce = sim
            .chain
            .next_nonce(&key_of(&key.public_key()), None, &call);
        for offset in 0..16u64 {
            let tx = Tx::sign_until(&chain_id, &key, base_nonce + offset, until, call.clone());
            total_tx_bytes += tx.encode().len();
            assert!(
                pool.admit(tx.clone(), &sim.chain, sim.chain.head.height),
                "valid HouseBet must be admitted (player {player_idx}, offset {offset})"
            );
            all_txs.push(tx);
        }
    }
    assert!(
        all_txs.len() < sim.chain.params().general_lane as usize,
        "tx count ({}) must stay below general_lane ({}) to reproduce the byte-cap deadlock",
        all_txs.len(),
        sim.chain.params().general_lane
    );
    assert!(
        total_tx_bytes > MAX_BLOCK_BYTES,
        "admitted mempool bytes ({total_tx_bytes}) must exceed MAX_BLOCK_BYTES ({MAX_BLOCK_BYTES})"
    );

    // Reproduce the original failure mode directly: putting all lane-eligible txs into one block
    // is rejected by Chain::execute because block.encode().len() > MAX_BLOCK_BYTES.
    let err = sim
        .try_block(200, 1, all_txs)
        .expect_err("oversized block must be rejected by Chain::execute");
    assert!(
        err.contains("over its space"),
        "expected block-size rejection, got: {err}"
    );

    // Now drain the mempool through `pick` / `pick_within`: every proposed block stays within
    // MAX_BLOCK_BYTES, executes cleanly, and all 1,024 transactions land across multiple blocks.
    let mut blocks = 0usize;
    let mut landed = 0usize;
    while !pool.is_empty() {
        let txs = pool.pick(&sim.chain);
        assert!(!txs.is_empty(), "mempool must make forward progress");
        let outcome = sim
            .try_block(200, 1, txs.clone())
            .expect("picked block must stay <= MAX_BLOCK_BYTES and execute cleanly");
        let block = sim.last.clone().expect("block built");
        assert!(
            block.encode().len() <= MAX_BLOCK_BYTES,
            "encoded block size {} exceeded MAX_BLOCK_BYTES {}",
            block.encode().len(),
            MAX_BLOCK_BYTES
        );
        for (i, r) in outcome.receipts.iter().enumerate() {
            assert!(r.ok, "picked tx {i} failed in block {blocks}: {r:?}");
        }
        landed += txs.len();
        blocks += 1;
        pool.carried(&block, &sim.chain);
        pool.prune(&sim.chain, sim.chain.head.height);
        assert!(blocks <= 5, "mempool should drain in 2 blocks, not stall");
    }
    assert_eq!(landed, 64 * 16, "every admitted tx must land");
    assert!(
        blocks >= 2,
        "must split across at least 2 blocks because total bytes exceeded MAX_BLOCK_BYTES"
    );
}
