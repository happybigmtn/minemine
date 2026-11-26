//! Regression tests for P0 light-client security fixes (D-504):
//! 1. Unpredictable OS CSPRNG batch verification in `Light::block` (rejects forged BLS
//!    finalization certificates tailored to the former fixed `StdRng::seed_from_u64(1)`).
//! 2. Domain-bound `consensus_namespace(&chain_id)` rejecting cross-chain and unbound certificates.

use commonware_codec::Encode;
use commonware_consensus::{
    simplex::{
        scheme::bls12381_threshold::vrf,
        types::{Finalization, Finalize, Proposal},
    },
    types::{Epoch, Round, View},
};
use commonware_cryptography::bls12381::primitives::{
    group::{Scalar, SmallScalar},
    variant::{MinSig, Variant},
};
use commonware_math::algebra::CryptoGroup;
use commonware_parallel::Sequential;
use commonware_utils::non_empty;
use mine_light::light::{Light, LightError, Seen};
use mine_node::{
    local::Local,
    sim::Sim,
    types::{consensus_namespace_for, Block, Digest, Scheme, CONSENSUS_NAMESPACE},
};
use rand::{rngs::StdRng, SeedableRng};

fn local(start_ms: u64) -> Local {
    Local {
        validators: 4,
        players: 4,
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
            .expect("valid signer")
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
fn crafted_malleable_finalization_batch_for_seed_1_is_rejected_by_light_client() {
    let cfg = local(1_800_000_000_000);
    let genesis = cfg.genesis();
    let ns = consensus_namespace_for(&genesis.chain_id());
    let signers = signers_with_namespace(&cfg, &ns);

    let mut sim = Sim::new(cfg.clone());
    sim.block(200, Vec::new());
    let block = sim.last.clone().expect("block produced");
    let block_bytes = block.encode();

    let valid = certify(&signers, 3, &block);
    let forged = forge_for_fixed_seed_1(&valid);

    let (output, _) = cfg.deal();
    let verifier = Scheme::certificate_verifier(&ns, *output.public().public());

    // Confirm the forged certificate actually passes the old fixed StdRng::seed_from_u64(1).
    assert!(
        forged.verify(&mut StdRng::seed_from_u64(1), &verifier, &Sequential),
        "forged batch must pass fixed StdRng(1) to verify the regression test"
    );

    // Both Light::new and Light::from_anchor must reject the forged certificate.
    let mut light_from_genesis = Light::new(&genesis).expect("light from genesis");
    assert_eq!(
        light_from_genesis.block(&block_bytes, Some(&forged.encode())),
        Err(LightError::BadCertificate)
    );

    let anchor = Light::anchor_of(&genesis).expect("anchor");
    let mut light_from_anchor = Light::from_anchor(&anchor);
    assert_eq!(
        light_from_anchor.block(&block_bytes, Some(&forged.encode())),
        Err(LightError::BadCertificate)
    );

    // The genuine certificate is accepted by both.
    assert_eq!(
        light_from_genesis.block(&block_bytes, Some(&valid.encode())),
        Ok(Seen::Final(vec![block.height]))
    );
    assert_eq!(
        light_from_anchor.block(&block_bytes, Some(&valid.encode())),
        Ok(Seen::Final(vec![block.height]))
    );
}

#[test]
fn light_client_rejects_cross_chain_and_unbound_consensus_namespace_certificates() {
    let cfg_a = local(1_800_000_000_000);
    let cfg_b = local(1_800_000_001_000);
    let genesis_a = cfg_a.genesis();
    let ns_a = consensus_namespace_for(&genesis_a.chain_id());
    let ns_b = consensus_namespace_for(&cfg_b.genesis().chain_id());
    assert_ne!(ns_a, ns_b);

    let mut sim_a = Sim::new(cfg_a.clone());
    sim_a.block(200, Vec::new());
    let block_a = sim_a.last.clone().expect("block on chain A");
    let block_bytes = block_a.encode();

    let mut light = Light::new(&genesis_a).expect("light client");

    // Certificate signed by the same BLS group key under Chain B's namespace -> rejected.
    let signers_b = signers_with_namespace(&cfg_a, &ns_b);
    let cert_b = certify(&signers_b, 3, &block_a);
    assert_eq!(
        light.block(&block_bytes, Some(&cert_b.encode())),
        Err(LightError::BadCertificate)
    );

    // Certificate signed under bare unbound CONSENSUS_NAMESPACE -> rejected.
    let signers_unbound = signers_with_namespace(&cfg_a, CONSENSUS_NAMESPACE);
    let cert_unbound = certify(&signers_unbound, 3, &block_a);
    assert_eq!(
        light.block(&block_bytes, Some(&cert_unbound.encode())),
        Err(LightError::BadCertificate)
    );

    // Certificate signed under Chain A's domain-bound namespace -> accepted.
    let signers_a = signers_with_namespace(&cfg_a, &ns_a);
    let cert_a = certify(&signers_a, 3, &block_a);
    assert_eq!(
        light.block(&block_bytes, Some(&cert_a.encode())),
        Ok(Seen::Final(vec![block_a.height]))
    );
}
