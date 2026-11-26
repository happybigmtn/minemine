//! CI guard for `RULES_VERSION_HASHES`, D-505 invariants, and 7-party interactive DKG.
//!
//! Any consensus-breaking change to settled `Params`, `Rules`, `NodeRules`, or `WalletRules` MUST
//! bump `rules_version` and register the new hash here (`SNAPSHOT-AND-FORK.md` §5.3).

use commonware_cryptography::Signer as _;
use mine_core::hex;
use mine_kernel::{AccountId, Params, ProjectKeys};
use mine_node::{
    anchor::{AnchorConfig, AnchorRefusal, AnchorTarget, NetworkPhase},
    describe::{self, NodeRules},
    genesis_file::{deal_interactive_from_os_rng, generate_ed25519_key, OperatorEntry},
    types::{consensus_namespace_for, key_of, Scheme},
    wallet::WalletRules,
};
use mine_table::Rules;
use std::net::SocketAddr;

/// Known `(rules_version, expected_poker_shuffles_per_block)` invariant table.
pub const RULES_VERSION_INVARIANTS: &[(u32, u32)] = &[(1, 2)];

/// Committed `(rules_version, expected_settled_rules_hash_hex)` table for canonical probe inputs
/// in release/production builds (PS09 dev poker excluded).
pub const RULES_VERSION_HASHES: &[(u32, &str)] = &[(
    1,
    "0x48120ff04b27f24bfdb74f66388020822a33244fb3a99e19f5bfd67ecaab5abe",
)];

/// Committed `(rules_version, expected_settled_rules_hash_hex)` table for debug/dev builds where
/// `mine-table` compiles with `all(feature = "toy", debug_assertions, poker_dev_profile)`.
pub const RULES_VERSION_DEV_HASHES: &[(u32, &str)] = &[(
    1,
    "0xe8386bf8044f83e0cf0d00c86baec558ac2d16d7a3b91b3132578a3d820e776b",
)];

/// Committed `(rules_version, expected_settled_rules_hash_hex)` table when workspace `cargo test`
/// unifies `mine-table`'s `testgames` dev-dependency feature alongside `toy + poker_dev_profile`.
pub const RULES_VERSION_WORKSPACE_TEST_HASHES: &[(u32, &str)] = &[(
    1,
    "0x85b92de75ce9fdae2e394367c66f45a87652e14ff9eff3b84896244e5062da45",
)];

fn canonical_probe_keys() -> ProjectKeys {
    ProjectKeys {
        treasury: AccountId([1u8; 32]),
        faucet_operator: AccountId([2u8; 32]),
        bots: vec![AccountId([3u8; 32])],
        fleet: vec![AccountId([4u8; 32])],
    }
}

#[test]
fn settled_node_rules_enforces_d505_caps_and_hash_stability() {
    let node = NodeRules::settled();
    assert_eq!(
        node.poker_shuffles_per_block,
        RULES_VERSION_INVARIANTS[0].1,
        "poker_shuffles_per_block must stay <= 2 per block (ARCHITECTURE.md §2.3 / D-505)"
    );
    let params = Params::settled(canonical_probe_keys(), 1_800_000_000_000);
    let table = Rules::settled(mine_kernel::MINE);
    let wallet = WalletRules::settled();

    let h1 = describe::rules_hash(&params, &table, node, &wallet);
    let h2 = describe::rules_hash(&params, &table, node, &wallet);
    assert_eq!(h1, h2, "rules_hash must be deterministic");
    assert_ne!(h1, [0u8; 32]);

    // Mutating a single rule field MUST change rules_hash so accidental drift cannot slip past CI.
    let mut drifted = node;
    drifted.poker_shuffles_per_block = 4;
    let h_drifted = describe::rules_hash(&params, &table, drifted, &wallet);
    assert_ne!(
        h1,
        h_drifted,
        "rules_hash must commit to poker_shuffles_per_block (got identical {})",
        hex(&h1)
    );
}

#[test]
fn current_rules_hash_matches_committed_table() {
    let params = Params::settled(canonical_probe_keys(), 1_800_000_000_000);
    let table = Rules::settled(mine_kernel::MINE);
    let node = NodeRules::settled();
    let wallet = WalletRules::settled();
    let actual = hex(&describe::rules_hash(&params, &table, node, &wallet));
    let has_dev_poker = mine_table::games::game(mine_table::games::POKER_HU).is_some();
    let has_testgames = mine_table::games::catalogue()
        .iter()
        .any(|g| g.name == "breaks");
    let table_hashes = match (has_dev_poker, has_testgames) {
        (true, true) => RULES_VERSION_WORKSPACE_TEST_HASHES,
        (true, false) => RULES_VERSION_DEV_HASHES,
        (false, false) => RULES_VERSION_HASHES,
        (false, true) => panic!("unexpected release+testgames rules_hash configuration: {actual}"),
    };
    let expected = table_hashes
        .iter()
        .find(|(v, _)| *v == mine_kernel::state::INITIAL_RULES_VERSION)
        .map(|(_, h)| *h)
        .expect("INITIAL_RULES_VERSION present in RULES_VERSION_HASHES");
    assert_eq!(
        actual, expected,
        "committed RULES_VERSION_HASHES disagrees with computed rules_hash (actual={actual})"
    );
}

#[test]
fn d505c_pre_mainnet_anchoring_is_disabled_and_cost_gated() {
    let cfg = AnchorConfig::pre_mainnet_disabled();
    assert!(!cfg.enabled);
    assert_eq!(cfg.target, AnchorTarget::Disabled);
    assert_eq!(cfg.phase, NetworkPhase::Testnet);
    assert_eq!(
        cfg.check_dispatch(1_800_000_000_000, None, 500),
        Err(AnchorRefusal::PreMainnetDisabled)
    );

    // Even if misconfigured enabled=true, Testnet phase is hard-blocked (D-505c).
    let bad = AnchorConfig {
        enabled: true,
        target: AnchorTarget::Solana,
        ..cfg
    };
    assert_eq!(
        bad.check_dispatch(1_800_000_000_000, None, 500),
        Err(AnchorRefusal::PreMainnetDisabled)
    );

    // Post-mainnet Solana config admits cheap quotes ($0.001) and refuses fee spikes ($0.25).
    let mainnet_sol = AnchorConfig::post_mainnet_solana(10_000);
    assert_eq!(
        mainnet_sol.check_dispatch(1_800_000_000_000, None, 1_000),
        Ok(AnchorTarget::Solana)
    );
    assert_eq!(
        mainnet_sol.check_dispatch(1_800_000_000_000, None, 250_000),
        Err(AnchorRefusal::CostExceedsCeiling {
            estimated_usd_micros: 250_000,
            ceiling_usd_micros: 10_000,
        })
    );
}

#[test]
fn consensus_namespace_is_chain_id_domain_separated() {
    let c1 = [0x11u8; 32];
    let c2 = [0x22u8; 32];
    let ns1 = consensus_namespace_for(&c1);
    let ns2 = consensus_namespace_for(&c2);
    assert!(ns1.starts_with(b"DRAUPNIR_CONSENSUS\0"));
    assert!(ns1.ends_with(&c1));
    assert_ne!(ns1, ns2);
}

#[test]
fn interactive_seven_party_feldman_desmedt_dkg_produces_valid_threshold_scheme() {
    let mut signers = Vec::with_capacity(7);
    let mut ops = Vec::with_capacity(7);
    for i in 0..7usize {
        let sk = generate_ed25519_key().expect("OS RNG keygen");
        let pk = key_of(&sk.public_key());
        signers.push(sk);
        ops.push(OperatorEntry {
            public_key: pk,
            account: pk,
            host: i as u32,
            country: if i % 2 == 0 { *b"DE" } else { *b"FI" },
            p2p: format!("127.0.0.1:{}", 27000 + i).parse::<SocketAddr>().unwrap(),
            gateway: format!("127.0.0.1:{}", 27100 + i).parse::<SocketAddr>().unwrap(),
        });
    }
    let domain = [0x77u8; 32];
    let (output, shares) =
        deal_interactive_from_os_rng(&ops, &signers, &domain).expect("7-party interactive DKG");
    assert_eq!(shares.len(), 7);
    let set = mine_node::dkg::set_of(&ops.iter().map(|o| o.public_key).collect::<Vec<_>>())
        .expect("valid validator set");
    let ns = consensus_namespace_for(&domain);
    for (_, share) in &shares {
        assert!(
            Scheme::signer(&ns, set.clone(), output.public().clone(), share.clone()).is_some(),
            "every interactive DKG share must yield a valid BLS12-381 MinSig signer"
        );
    }
}
