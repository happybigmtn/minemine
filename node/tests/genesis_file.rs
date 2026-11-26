//! Integration tests for file-backed genesis with OS-random keys and small-seed rejection.
use commonware_codec::Encode as _;
use commonware_cryptography::Signer as _;
use mine_core::hex;
use mine_kernel::{AccountId, ProjectKeys};
use mine_node::{
    genesis_file::{
        check_describe_json, deal_from_os_rng, generate_ed25519_key, match_small_seed,
        read_ed25519_key_file, read_share_file, write_private_key_file, write_share_file,
        GenesisFile, OperatorEntry, WriteMode, GENESIS_FILE_VERSION,
    },
    local::{Local, Tuning},
    types::{key_of, Key},
    wallet::WalletRules,
};
use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
};

fn scratch_dir(name: &str) -> PathBuf {
    // Cargo's own scratch directory for integration tests, under the target directory: never
    // /tmp, where key material must not be written.
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("test-genesis-file-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir created");
    dir
}

fn random_key() -> Key {
    key_of(&generate_ed25519_key().expect("OS random key").public_key())
}

fn seeded_public_key(seed: u64) -> Key {
    key_of(&commonware_cryptography::ed25519::PrivateKey::from_seed(seed).public_key())
}

fn sorted_account_keys(n: usize) -> Vec<AccountId> {
    let mut keys: Vec<AccountId> = (0..n).map(|_| AccountId(random_key())).collect();
    keys.sort_unstable();
    keys
}

fn install_d489_custody(gf: &mut GenesisFile) {
    use mine_kernel::custody::{Config, GenesisCustody};

    let inv_signers: [AccountId; 5] = sorted_account_keys(5).try_into().unwrap();
    let inv_guard: [AccountId; 5] = sorted_account_keys(5).try_into().unwrap();
    let team_signers: [AccountId; 5] = sorted_account_keys(5).try_into().unwrap();
    let team_guard: [AccountId; 5] = sorted_account_keys(5).try_into().unwrap();
    let treas_signers: [AccountId; 7] = sorted_account_keys(7).try_into().unwrap();
    let treas_guard: [AccountId; 5] = sorted_account_keys(5).try_into().unwrap();
    let investors = Config::d489_investors(inv_signers, inv_guard, [1; 32]).unwrap();
    let team = Config::d489_team(team_signers, team_guard, [2; 32]).unwrap();
    let treasury = Config::d489_treasury(treas_signers, treas_guard, [3; 32]).unwrap();
    gf.project_keys.treasury = treasury.address();
    gf.custody = GenesisCustody {
        investors: Some(investors),
        team: Some(team),
        treasury: Some(treasury),
    };
}

fn random_mainnet_genesis_file(start_ms: u64) -> GenesisFile {
    let (mut gf, _) = random_genesis_file(7, start_ms);
    gf.staged_devnet = false;
    gf.bootstrap_epochs = 0;
    gf.tuning = None;
    gf.faucet_opens_at = None;
    gf.owner_wait = None;
    gf.admin_keys = (0..3).map(|_| random_key()).collect();
    gf.guardian_keys = (0..3).map(|_| random_key()).collect();
    install_d489_custody(&mut gf);
    gf
}

fn validation_error_after(base: &GenesisFile, change: impl FnOnce(&mut GenesisFile)) -> String {
    let mut gf = base.clone();
    change(&mut gf);
    gf.validate().expect_err("mutated genesis must be rejected")
}

fn random_genesis_file(
    validators: usize,
    start_ms: u64,
) -> (
    GenesisFile,
    Vec<(
        Key,
        commonware_cryptography::bls12381::primitives::group::Share,
    )>,
) {
    let operators: Vec<OperatorEntry> = (0..validators)
        .map(|i| {
            let pk = random_key();
            OperatorEntry {
                public_key: pk,
                account: pk,
                host: i as u32 % 4,
                country: if i % 2 == 0 { *b"DE" } else { *b"FI" },
                p2p: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 26500 + i as u16),
                gateway: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 26600 + i as u16),
            }
        })
        .collect();
    let (output, shares) = deal_from_os_rng(&operators).expect("OS random deal succeeds");
    let project_keys = ProjectKeys {
        treasury: AccountId(random_key()),
        faucet_operator: AccountId(random_key()),
        bots: (0..16).map(|_| AccountId(random_key())).collect(),
        fleet: (0..10).map(|_| AccountId(random_key())).collect(),
    };
    let gf = GenesisFile {
        version: GENESIS_FILE_VERSION,
        name: "draupnir-phone".into(),
        start_ms,
        tick_ms: 60_000,
        delay_steps: 200_000,
        ceremony_blocks: 100,
        takeover_blocks: 40,
        house_min: true,
        window_ms: Some(1_500),
        owner_wait: None,
        tuning: None,
        wallet: WalletRules::settled(),
        staged_devnet: true,
        bootstrap_epochs: 3,
        faucet_opens_at: Some(0),
        project_keys,
        custody: Default::default(),
        loss_claim: None,
        admin_keys: Vec::new(),
        guardian_keys: Vec::new(),
        markets: Vec::new(),
        fork_lineage: Default::default(),
        operators,
        output: output.encode().to_vec(),
    };
    (gf, shares)
}

#[test]
fn file_backed_genesis_with_random_keys_builds_and_matches_no_local_account() {
    let start_ms = 1_800_000_000_000;
    let local = Local {
        validators: 4,
        players: 64,
        base_port: 26500,
        start_ms,
        tick_ms: 60_000,
        delay_steps: 200_000,
        ceremony_blocks: 100,
        takeover_blocks: 40,
        hosts: Vec::new(),
        house_min: true,
        window_ms: Some(1_500),
    };
    let local_genesis = local.genesis();
    let local_chain = local.chain();

    // Collect every account key known to Local.
    let mut local_keys = BTreeSet::new();
    local_keys.insert(local_genesis.params.keys.treasury.0);
    local_keys.insert(local_genesis.params.keys.faucet_operator.0);
    for k in &local_genesis.params.keys.bots {
        local_keys.insert(k.0);
    }
    for k in &local_genesis.params.keys.fleet {
        local_keys.insert(k.0);
    }
    for (op_key, info) in &local_genesis.operators {
        local_keys.insert(*op_key);
        local_keys.insert(info.account);
    }
    for i in 0..local.players {
        local_keys.insert(key_of(&local.player_key(i).public_key()));
    }
    for i in 0..32 {
        local_keys.insert(key_of(&local.newcomer_key(i).public_key()));
    }

    let dir = scratch_dir("roundtrip");
    let genesis_path = dir.join("genesis.json");
    let (gf, shares) = random_genesis_file(4, start_ms);
    gf.save(&genesis_path).expect("genesis file saved");

    let loaded = GenesisFile::load(&genesis_path).expect("genesis file loads and validates");
    assert_eq!(loaded, gf);

    let real_genesis = loaded.to_genesis().expect("genesis builds");
    let real_chain = loaded
        .chain()
        .expect("chain builds from file-backed genesis");

    // Chain ID must differ from Local (operators, project keys, and output changed).
    assert_ne!(real_chain.config.chain_id, local_chain.config.chain_id);

    // Every privileged account and validator key must be disjoint from Local and from all small seeds.
    let mut real_keys = vec![
        real_genesis.params.keys.treasury.0,
        real_genesis.params.keys.faucet_operator.0,
    ];
    real_keys.extend(real_genesis.params.keys.bots.iter().map(|a| a.0));
    real_keys.extend(real_genesis.params.keys.fleet.iter().map(|a| a.0));
    for (op_key, info) in &real_genesis.operators {
        real_keys.push(*op_key);
        real_keys.push(info.account);
    }
    for k in &real_keys {
        assert!(
            !local_keys.contains(k),
            "file-backed genesis key {} collided with Local",
            hex(k)
        );
        assert!(
            match_small_seed(k).is_none(),
            "file-backed genesis key {} matched small seed",
            hex(k)
        );
    }

    // All 4 validator shares round-trip through mode-0600 files.
    for (i, (_, share)) in shares.iter().enumerate() {
        let sp = dir.join(format!("v{i}.term0.share"));
        write_share_file(&sp, share, WriteMode::CreateNew).expect("share written");
        let read_back = read_share_file(&sp).expect("share read back");
        assert_eq!(&read_back, share);
    }

    // Construct a /describe-shaped JSON and verify check_describe_json accepts real keys
    // and rejects Local keys.
    let make_describe = |g: &mine_node::exec::Genesis, c: &mine_node::exec::Chain| {
        mine_core::Json::obj([
            (
                "rules",
                mine_core::Json::obj([("params", mine_node::describe::params(&g.params))]),
            ),
            (
                "stage",
                mine_core::Json::obj([
                    (
                        "places",
                        mine_core::Json::Arr(
                            c.registry
                                .places
                                .iter()
                                .map(|p| {
                                    p.map(|k| mine_core::Json::from(hex(&k)))
                                        .unwrap_or(mine_core::Json::Null)
                                })
                                .collect(),
                        ),
                    ),
                    (
                        "terms",
                        mine_core::Json::Arr(
                            c.registry
                                .terms
                                .iter()
                                .map(|t| {
                                    mine_core::Json::obj([
                                        ("key", mine_core::Json::from(hex(&t.key))),
                                        (
                                            "set",
                                            mine_core::Json::Arr(
                                                t.set
                                                    .iter()
                                                    .map(|k| mine_core::Json::from(hex(k)))
                                                    .collect(),
                                            ),
                                        ),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]),
            ),
        ])
    };

    let real_desc = make_describe(&real_genesis, &real_chain);
    assert!(
        check_describe_json(&real_desc).is_ok(),
        "real-key describe must pass check_describe_json"
    );

    let local_desc = make_describe(&local_genesis, &local_chain);
    let errs = check_describe_json(&local_desc)
        .expect_err("Local describe must be rejected by check_describe_json");
    assert!(
        errs.iter()
            .any(|e| e.contains("treasury") && e.contains("9000")),
        "missing treasury finding: {errs:?}"
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("faucetOperator") && e.contains("9001")),
        "missing faucet finding: {errs:?}"
    );
    assert!(
        errs.iter().any(|e| e.contains("seed_from_u64(42)")),
        "missing seed-42 DKG finding: {errs:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn genesis_file_loader_rejects_local_seed_keys_and_seed42_deal() {
    let dir = scratch_dir("reject-seeds");
    let (mut gf, _) = random_genesis_file(4, 1_800_000_000_000);

    // 1. Inject Local treasury (seed 9000) -> refused.
    let local_treasury =
        key_of(&commonware_cryptography::ed25519::PrivateKey::from_seed(9000).public_key());
    let orig_treasury = gf.project_keys.treasury;
    gf.project_keys.treasury = AccountId(local_treasury);
    let p1 = dir.join("bad-treasury.json");
    gf.save(&p1).expect("saved");
    let err = GenesisFile::load(&p1).expect_err("must reject seed-9000 treasury");
    assert!(err.contains("9000"), "unexpected error: {err}");
    gf.project_keys.treasury = orig_treasury;

    // 2. Replace output with seed-42 deal -> refused even with random operator keys!
    let set = gf.validator_set().expect("valid set");
    let rng = <rand::rngs::StdRng as rand::SeedableRng>::seed_from_u64(42);
    let (bad_out, _) = commonware_cryptography::bls12381::dkg::feldman_desmedt::deal::<
        commonware_cryptography::bls12381::primitives::variant::MinSig,
        commonware_cryptography::ed25519::PublicKey,
        commonware_utils::N3f1,
    >(
        rng,
        commonware_cryptography::bls12381::primitives::sharing::Mode::NonZeroCounter,
        set,
    )
    .expect("seed-42 deal");
    gf.output = bad_out.encode().to_vec();
    let p2 = dir.join("bad-deal42.json");
    gf.save(&p2).expect("saved");
    let err2 = GenesisFile::load(&p2).expect_err("must reject seed-42 DKG deal");
    assert!(err2.contains("42"), "unexpected error: {err2}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn key_file_reader_refuses_group_or_world_readable_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_dir("perms");
    let kp = dir.join("v0.identity");
    let key = generate_ed25519_key().expect("key generated");
    write_private_key_file(&kp, &key, WriteMode::CreateNew).expect("written mode 0600");
    assert_eq!(
        std::fs::metadata(&kp).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let ok = read_ed25519_key_file(&kp).expect("0600 key reads cleanly");
    assert_eq!(key_of(&ok.public_key()), key_of(&key.public_key()));

    // Broaden permissions to 0644 -> reader must refuse!
    std::fs::set_permissions(&kp, std::fs::Permissions::from_mode(0o644)).unwrap();
    let err = read_ed25519_key_file(&kp).expect_err("0644 key must be refused");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

    let _ = std::fs::remove_dir_all(&dir);
}

/// The starter grant (D-418/D-419): on a file-backed genesis with `faucetOpensAt = 0` the faucet
/// is open from the first block and the bootstrap's fleet hours have already filled it, so a
/// newcomer's first grant of 20 MINE is paid at once.
#[test]
fn file_backed_genesis_opens_a_funded_faucet_for_instant_first_grants() {
    use mine_kernel::RuleAccount;
    let (gf, _) = random_genesis_file(4, 1_800_000_000_000);
    let chain = gf.chain().expect("chain builds");
    let k = &chain.kernel;
    assert_eq!(k.params.faucet_opens_at, 0);
    assert!(k.opened.faucet, "the faucet must be open at genesis");
    let held = k.rule_balance(RuleAccount::Faucet);
    let grants = held / k.params.first_grant;
    println!(
        "faucet at genesis: {} MINE, {grants} first grants of {} MINE",
        held / mine_kernel::MINE,
        k.params.first_grant / mine_kernel::MINE
    );
    assert!(
        grants >= u128::from(k.params.first_grants_a_day),
        "the faucet holds {grants} first grants at genesis, fewer than a day's {}",
        k.params.first_grants_a_day
    );

    // Without the override a staged genesis keeps its staged threshold, as today's devnet.
    let (mut staged, _) = random_genesis_file(4, 1_800_000_000_000);
    staged.faucet_opens_at = None;
    assert_eq!(staged.params().faucet_opens_at, 100 * mine_kernel::MINE);
}

#[test]
fn genesis_file_loss_claim_opens_merkle_claims_and_sweeps_remainder_on_expiry() {
    use mine_kernel::{
        loss_claim_leaf, loss_claim_node, LossClaimConfig, RuleAccount, StakeToken, TxBody, MINE,
    };
    use mine_node::{
        sim::Sim,
        types::{Call, Tx},
    };

    let start_ms = 1_800_000_000_000;
    let alice_sk = generate_ed25519_key().unwrap();
    let bob_sk = generate_ed25519_key().unwrap();
    let faucet_sk = generate_ed25519_key().unwrap();
    let alice = AccountId(key_of(&alice_sk.public_key()));
    let bob = AccountId(key_of(&bob_sk.public_key()));
    let l0 = loss_claim_leaf(0, alice, 100 * MINE, 10_000 * MINE, 1_000 * MINE);
    let l1 = loss_claim_leaf(1, bob, 50 * MINE, 5_000 * MINE, 500 * MINE);
    let root = loss_claim_node(l0, l1);

    let (mut gf, _) = random_genesis_file(4, start_ms);
    gf.project_keys.faucet_operator = AccountId(key_of(&faucet_sk.public_key()));
    let base_chain_id = gf.to_genesis().unwrap().chain_id();

    let cfg = LossClaimConfig {
        merkle_root: root,
        pool_cap: 150 * MINE,
        claimed_total: 0,
        expires_height: 5,
        snapshot_cutoff_ms: gf.params().genesis_ms,
        max_rate_bps: 1_000,
        max_vlr: 15,
        ve_lock_bps: 8_000,
    };
    gf.loss_claim = Some(cfg);

    let dir = scratch_dir("loss-claim");
    let path = dir.join("genesis-loss-claim.json");
    gf.save(&path).expect("saved");
    let loaded = GenesisFile::load(&path).expect("loaded and validated");
    assert_eq!(loaded.loss_claim, Some(cfg));

    let chain = loaded.chain().expect("chain builds with loss_claim");
    assert_ne!(
        chain.config.chain_id, base_chain_id,
        "loss_claim config must bind into chain_id"
    );
    assert_eq!(chain.kernel.loss_claim, Some(cfg));
    let initial_loss_claim = chain.kernel.rule_balance(RuleAccount::LossClaim);
    let initial_held_back = chain.kernel.rule_balance(RuleAccount::HeldBack);
    let initial_mined = chain.kernel.supply.mined;
    let initial_inv_vested = chain.kernel.investors_vested_total;
    let initial_team_vested = chain.kernel.team_vested_total;
    assert_eq!(initial_loss_claim, 50_000_000 * MINE);

    let local = Local {
        validators: 4,
        players: 4,
        base_port: 26700,
        start_ms,
        tick_ms: 60_000,
        delay_steps: 100,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: true,
        window_ms: Some(1_500),
    };
    let mut sim = Sim::on(local, chain);
    let chain_id = sim.chain.config.chain_id;

    // Open Alice's on-chain account via a real starter grant before submitting her signed claim.
    let open_alice = Tx::sign_until(
        &chain_id,
        &faucet_sk,
        0,
        sim.chain.head.height + 10,
        Call::Kernel(TxBody::FaucetGrant {
            to: alice,
            daily: false,
        }),
    );
    let open_out = sim.block(1_000, vec![open_alice]);
    assert!(
        open_out.receipts[0].ok,
        "faucet grant must open alice: {:?}",
        open_out.receipts[0]
    );

    // Real Merkle proof claim by Alice succeeds through signed node transaction.
    let claim_tx = Tx::sign_until(
        &chain_id,
        &alice_sk,
        0,
        sim.chain.head.height + 10,
        Call::Kernel(TxBody::ClaimLossAirdrop {
            index: 0,
            amount: 100 * MINE,
            verified_volume: 10_000 * MINE,
            verified_loss: 1_000 * MINE,
            proof: vec![l1],
        }),
    );
    let out = sim.block(1_000, vec![claim_tx]);
    assert!(
        out.receipts[0].ok,
        "alice Merkle claim must succeed: {:?}",
        out.receipts[0]
    );
    assert_eq!(
        sim.chain.kernel.accounts[&alice].mine,
        sim.chain.kernel.params.first_grant + 20 * MINE
    );
    assert_eq!(
        sim.chain.kernel.ve_locks[&(StakeToken::Mine, alice)].amount,
        80 * MINE
    );
    assert_eq!(
        sim.chain.kernel.rule_balance(RuleAccount::LossClaim),
        initial_loss_claim - 100 * MINE
    );
    assert_eq!(sim.chain.kernel.supply.mined, initial_mined);
    assert_eq!(sim.chain.kernel.investors_vested_total, initial_inv_vested);
    assert_eq!(sim.chain.kernel.team_vested_total, initial_team_vested);

    // Advance past expires_height (5) and cross a UTC day roll -> nullifiers pruned + remainder
    // swept to RuleAccount::HeldBack without inflating supply.mined or insider vesting.
    while sim.chain.head.height <= 6 {
        sim.block(1_000, vec![]);
    }
    // Jump one full UTC day (86_400_000 ms) to trigger day::roll.
    sim.block(86_400_000, vec![]);
    assert!(sim.chain.kernel.loss_claim.is_none());
    assert!(sim.chain.kernel.loss_claim_nullifiers.is_empty());
    assert_eq!(sim.chain.kernel.rule_balance(RuleAccount::LossClaim), 0);
    assert_eq!(
        sim.chain.kernel.rule_balance(RuleAccount::HeldBack),
        initial_held_back + (initial_loss_claim - 100 * MINE)
    );
    assert_eq!(sim.chain.kernel.supply.mined, initial_mined);
    assert_eq!(sim.chain.kernel.investors_vested_total, initial_inv_vested);
    assert_eq!(sim.chain.kernel.team_vested_total, initial_team_vested);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn timelocked_admin_can_install_loss_claim_once_when_absent_at_genesis() {
    use mine_kernel::{loss_claim_leaf, ChainInput, LossClaimConfig, TxBody, MINE};
    use mine_node::{
        admin::{self, ADMIN_DELAY_MS},
        sim::Sim,
        types::{Call, Tx},
    };

    let start_ms = 1_800_000_000_000;
    let alice_sk = generate_ed25519_key().unwrap();
    let faucet_sk = generate_ed25519_key().unwrap();
    let alice = AccountId(key_of(&alice_sk.public_key()));
    let leaf = loss_claim_leaf(0, alice, 40 * MINE, 4_000 * MINE, 400 * MINE);

    let admin_sks: Vec<_> = (0..4).map(|_| generate_ed25519_key().unwrap()).collect();
    let (mut gf, _) = random_genesis_file(4, start_ms);
    gf.project_keys.faucet_operator = AccountId(key_of(&faucet_sk.public_key()));
    let mut g = gf.to_genesis().unwrap();
    let mut admin_pks: Vec<_> = admin_sks.iter().map(|s| key_of(&s.public_key())).collect();
    admin_pks.sort_unstable();
    g.params.admin_keys = admin_pks.clone();
    assert!(g.loss_claim.is_none());

    let chain = g.build().expect("chain builds");
    let local = Local {
        validators: 4,
        players: 4,
        base_port: 26750,
        start_ms,
        tick_ms: 60_000,
        delay_steps: 100,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: true,
        window_ms: Some(1_500),
    };
    let mut sim = Sim::on(local, chain);
    let chain_id = sim.chain.config.chain_id;

    let cfg = LossClaimConfig {
        merkle_root: leaf,
        pool_cap: 40 * MINE,
        claimed_total: 0,
        expires_height: 500,
        snapshot_cutoff_ms: 0,
        max_rate_bps: 1_000,
        max_vlr: 15,
        ve_lock_bps: 8_000,
    };
    let prop = admin::Proposal {
        serial: 0,
        expires_ms: start_ms + 60_000,
        action: ChainInput::InstallLossClaim { config: cfg },
        release: None,
        emergency_reason: None,
    };
    let pid = prop.id();
    let mut voters: Vec<_> = admin_sks
        .iter()
        .filter(|sk| admin_pks.contains(&key_of(&sk.public_key())))
        .collect();
    voters.sort_by_key(|sk| key_of(&sk.public_key()));

    let h = sim.chain.head.height;
    let out1 = sim.block(
        1_000,
        vec![
            Tx::sign_until(
                &chain_id,
                voters[0],
                0,
                h + 10,
                Call::Admin(admin::Call::Propose(Box::new(prop))),
            ),
            Tx::sign_until(
                &chain_id,
                voters[1],
                0,
                h + 10,
                Call::Admin(admin::Call::Approve(pid)),
            ),
            Tx::sign_until(
                &chain_id,
                voters[2],
                0,
                h + 10,
                Call::Admin(admin::Call::Approve(pid)),
            ),
        ],
    );
    assert!(out1.receipts.iter().all(|r| r.ok));
    assert!(
        sim.chain.kernel.loss_claim.is_none(),
        "must respect ADMIN_DELAY_MS timelock"
    );

    // Advance past ADMIN_DELAY_MS (two blocks: first sets head.time_ms >= due, second dispatches
    // with parent_time_ms >= due) -> installs cleanly.
    sim.block(ADMIN_DELAY_MS + 1_000, vec![]);
    sim.block(1_000, vec![]);
    assert_eq!(sim.chain.kernel.loss_claim, Some(cfg));

    // Alice can now open her account and claim.
    let open_alice = Tx::sign_until(
        &chain_id,
        &faucet_sk,
        0,
        sim.chain.head.height + 10,
        Call::Kernel(TxBody::FaucetGrant {
            to: alice,
            daily: false,
        }),
    );
    assert!(sim.block(1_000, vec![open_alice]).receipts[0].ok);
    let claim_tx = Tx::sign_until(
        &chain_id,
        &alice_sk,
        0,
        sim.chain.head.height + 10,
        Call::Kernel(TxBody::ClaimLossAirdrop {
            index: 0,
            amount: 40 * MINE,
            verified_volume: 4_000 * MINE,
            verified_loss: 400 * MINE,
            proof: vec![],
        }),
    );
    let out_claim = sim.block(1_000, vec![claim_tx]);
    assert!(out_claim.receipts[0].ok);

    // Second InstallLossClaim must be refused (strictly one-time).
    let prop2 = admin::Proposal {
        serial: 1,
        expires_ms: sim.time_ms + 60_000,
        action: ChainInput::InstallLossClaim { config: cfg },
        release: None,
        emergency_reason: None,
    };
    let pid2 = prop2.id();
    let h2 = sim.chain.head.height;
    sim.block(
        1_000,
        vec![
            Tx::sign_until(
                &chain_id,
                voters[0],
                0,
                h2 + 10,
                Call::Admin(admin::Call::Propose(Box::new(prop2))),
            ),
            Tx::sign_until(
                &chain_id,
                voters[1],
                0,
                h2 + 10,
                Call::Admin(admin::Call::Approve(pid2)),
            ),
            Tx::sign_until(
                &chain_id,
                voters[2],
                0,
                h2 + 10,
                Call::Admin(admin::Call::Approve(pid2)),
            ),
        ],
    );
    sim.block(ADMIN_DELAY_MS + 1_000, vec![]);
    sim.block(1_000, vec![]);
    // Still the original config with claimed_total == 40 * MINE (not reset).
    assert_eq!(
        sim.chain.kernel.loss_claim.unwrap().claimed_total,
        40 * MINE
    );
    let _ = gf;
}

#[test]
fn genesis_file_markets_change_chain_id_and_expose_markets_digest() {
    let dir = scratch_dir("markets");
    let path = dir.join("genesis.json");
    let (mut gf, _) = random_genesis_file(4, 1_800_000_000_000);
    let base_chain = gf.chain().expect("baseline genesis without markets builds");
    let base_id = base_chain.config.chain_id;
    assert!(base_chain.config.markets_digest.is_none());
    assert!(
        !base_chain
            .kernel
            .params
            .forward
            .cap_gross_payout_at_twice_margin
    );
    assert_eq!(
        base_chain.config.rules_hash,
        mine_node::describe::rules_hash(
            base_chain.params(),
            &base_chain.tables.rules,
            base_chain.config.node,
            &base_chain.config.wallet,
        )
    );

    gf.markets = vec!["d493-mine-usdc-perp".into()];
    gf.save(&path).expect("save genesis with markets");
    let loaded = GenesisFile::load(&path).expect("load genesis with markets");
    assert_eq!(loaded.markets, vec!["d493-mine-usdc-perp".to_string()]);

    let perp_chain = loaded.chain().expect("genesis with perp market builds");
    let perp_id = perp_chain.config.chain_id;
    assert_ne!(perp_id, base_id, "markets-only diff must change chain_id");
    assert!(perp_chain.config.markets_digest.is_some());
    assert!(
        perp_chain
            .kernel
            .params
            .forward
            .cap_gross_payout_at_twice_margin
    );
    assert_eq!(
        perp_chain.config.rules_hash,
        mine_node::describe::rules_hash(
            perp_chain.params(),
            &perp_chain.tables.rules,
            perp_chain.config.node,
            &perp_chain.config.wallet,
        )
    );
    assert_eq!(
        perp_chain.config.frozen_hash,
        mine_node::describe::frozen_hash(perp_chain.params())
    );

    gf.markets.push("d495-meme".into());
    let both_chain = gf.chain().expect("genesis with perp + meme builds");
    assert_ne!(both_chain.config.chain_id, perp_id);
    assert_ne!(
        both_chain.config.markets_digest,
        perp_chain.config.markets_digest
    );

    let mut bad_gf = gf;
    bad_gf.markets.push("not-a-valid-market-line".into());
    assert!(bad_gf.validate().is_err());
}

#[test]
fn non_staged_mainnet_genesis_enforces_the_strict_profile() {
    let valid = random_mainnet_genesis_file(1_800_000_000_000);
    valid.validate().expect("valid strict mainnet genesis");

    assert_eq!(
        validation_error_after(&valid, |gf| gf.bootstrap_epochs = 1),
        "mainnet genesis forbids bootstrapEpochs > 0"
    );
    assert_eq!(
        validation_error_after(&valid, |gf| gf.tuning = Some(Tuning::default())),
        "mainnet genesis forbids tuning overrides"
    );
    assert_eq!(
        validation_error_after(&valid, |gf| gf.faucet_opens_at = Some(0)),
        "mainnet genesis forbids faucetOpensAt override"
    );
    assert_eq!(
        validation_error_after(&valid, |gf| gf.owner_wait = Some(1)),
        "mainnet genesis forbids ownerWait override"
    );

    let err = validation_error_after(&valid, |gf| {
        gf.operators.pop();
    });
    assert!(
        err.contains("exactly 7 operators"),
        "unexpected error: {err}"
    );
    let err = validation_error_after(&valid, |gf| {
        let extra = gf.operators[0].clone();
        gf.operators.push(extra);
    });
    assert!(
        err.contains("exactly 7 operators"),
        "unexpected error: {err}"
    );

    assert_eq!(
        validation_error_after(&valid, |gf| gf.admin_keys.clear()),
        "mainnet genesis requires explicit non-empty adminKeys"
    );
    assert_eq!(
        validation_error_after(&valid, |gf| gf.guardian_keys.clear()),
        "mainnet genesis requires explicit non-empty guardianKeys"
    );

    let err = validation_error_after(&valid, |gf| {
        gf.admin_keys[0] = gf.operators[0].public_key;
    });
    assert!(
        err.contains("adminKeys") && err.contains("overlaps operator"),
        "unexpected error: {err}"
    );
    let err = validation_error_after(&valid, |gf| {
        gf.operators[0].account = random_key();
        gf.guardian_keys[0] = gf.operators[0].account;
    });
    assert!(
        err.contains("guardianKeys") && err.contains("overlaps operator"),
        "unexpected error: {err}"
    );

    let err = validation_error_after(&valid, |gf| {
        for op in &mut gf.operators {
            op.host = 0;
        }
    });
    assert!(
        err.contains("at least 4 distinct hosts"),
        "unexpected error: {err}"
    );
    let err = validation_error_after(&valid, |gf| {
        gf.operators[4].host = 0;
        gf.operators[5].host = 0;
    });
    assert!(
        err.contains("at most 2 operators on one host"),
        "unexpected error: {err}"
    );
    let err = validation_error_after(&valid, |gf| {
        for op in &mut gf.operators {
            op.country = *b"DE";
        }
    });
    assert!(
        err.contains("at least 2 distinct countries"),
        "unexpected error: {err}"
    );

    let err = validation_error_after(&valid, |gf| gf.admin_keys[1] = gf.admin_keys[0]);
    assert!(err.contains("adminKeys") && err.contains("duplicated"));
    let err = validation_error_after(&valid, |gf| gf.guardian_keys[1] = gf.guardian_keys[0]);
    assert!(err.contains("guardianKeys") && err.contains("duplicated"));
    let err = validation_error_after(&valid, |gf| gf.guardian_keys[0] = [0; 32]);
    assert!(err.contains("guardianKeys") && err.contains("valid ed25519"));
}

#[test]
fn valid_non_staged_seven_validator_genesis_builds_with_disjoint_admin_keys() {
    let start_ms = 1_800_000_000_000;
    let gf = random_mainnet_genesis_file(start_ms);
    let json = gf.to_json();
    assert!(
        json.get("adminKeys")
            .and_then(mine_core::Json::as_arr)
            .is_some(),
        "non-empty adminKeys must serialize"
    );

    let genesis = gf.to_genesis().expect("strict genesis converts");
    assert!(!genesis.staged_devnet);
    assert_eq!(genesis.params.admin_keys, gf.admin_keys);
    let chain = genesis.build().expect("strict mainnet genesis builds");
    assert_eq!(chain.registry.operators.len(), 7);
    assert!(chain.registry.places.iter().all(Option::is_some));
    assert!(chain.kernel.custody_enabled());

    let mut admins = gf.admin_keys.clone();
    admins.sort_unstable();
    assert_eq!(chain.admin().keys(), admins.as_slice());
    let mut guardians = gf.guardian_keys.clone();
    guardians.sort_unstable();
    assert_eq!(chain.admin().guardians(), guardians.as_slice());

    let dir = scratch_dir("strict-mainnet-roundtrip");
    let path = dir.join("genesis.json");
    gf.save(&path).expect("strict genesis saves");
    let loaded = GenesisFile::load(&path).expect("strict genesis loads");
    assert_eq!(loaded.admin_keys, gf.admin_keys);
    assert_eq!(loaded.guardian_keys, gf.guardian_keys);
    assert_eq!(loaded.operators.len(), 7);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn expanded_small_seed_guard_covers_admin_guardian_and_custody_keys() {
    let valid = random_mainnet_genesis_file(1_800_000_000_000);
    for seed in [3_000_000, 5_000_000] {
        let key = seeded_public_key(seed);
        assert_eq!(match_small_seed(&key), Some(seed));

        let err = validation_error_after(&valid, |gf| gf.admin_keys[0] = key);
        assert!(
            err.contains("adminKeys[0]") && err.contains(&seed.to_string()),
            "unexpected error: {err}"
        );
        let err = validation_error_after(&valid, |gf| gf.guardian_keys[0] = key);
        assert!(
            err.contains("guardianKeys[0]") && err.contains(&seed.to_string()),
            "unexpected error: {err}"
        );
        let err = validation_error_after(&valid, |gf| {
            if let Some(cfg) = gf.custody.treasury.as_mut() {
                cfg.main.signers[0] = AccountId(key);
            }
        });
        assert!(
            err.contains("custody.treasury.main.signers[0]") && err.contains(&seed.to_string()),
            "unexpected error: {err}"
        );
    }
}

#[test]
fn mainnet_genesis_enforces_d489_custody_vaults_and_staged_devnet_allows_empty() {
    use mine_kernel::custody::{Config, GenesisCustody};
    let start_ms = 1_800_000_000_000;
    let dir = scratch_dir("mainnet-custody");
    let path = dir.join("custody.json");

    // 1. Staged devnet allows empty custody.
    let (mut gf, _) = random_genesis_file(7, start_ms);
    assert!(gf.staged_devnet);
    gf.validate()
        .expect("staged devnet validates without custody");

    // 2. Mainnet (`staged_devnet = false`, `bootstrap_epochs = 0`) rejects missing custody vaults.
    gf.staged_devnet = false;
    gf.bootstrap_epochs = 0;
    gf.faucet_opens_at = None;
    gf.admin_keys = (0..3).map(|_| random_key()).collect();
    gf.guardian_keys = (0..3).map(|_| random_key()).collect();
    let err_empty = gf
        .validate()
        .expect_err("mainnet must reject missing D-489 custody vaults");
    assert!(
        err_empty.contains("D-489") && err_empty.contains("investors"),
        "unexpected error: {err_empty}"
    );

    // 3. Build valid D-489 3-of-5 / 3-of-5 / 4-of-7 custody with disjoint 3-of-5 guardians.
    let sorted_keys = |n: usize| -> Vec<AccountId> {
        let mut v: Vec<AccountId> = (0..n).map(|_| AccountId(random_key())).collect();
        v.sort_unstable();
        v
    };
    let inv_signers: [AccountId; 5] = sorted_keys(5).try_into().unwrap();
    let inv_guard: [AccountId; 5] = sorted_keys(5).try_into().unwrap();
    let team_signers: [AccountId; 5] = sorted_keys(5).try_into().unwrap();
    let team_guard: [AccountId; 5] = sorted_keys(5).try_into().unwrap();
    let treas_signers: [AccountId; 7] = sorted_keys(7).try_into().unwrap();
    let treas_guard: [AccountId; 5] = sorted_keys(5).try_into().unwrap();

    let inv_cfg = Config::d489_investors(inv_signers, inv_guard, [1; 32]).unwrap();
    let team_cfg = Config::d489_team(team_signers, team_guard, [2; 32]).unwrap();
    let treas_cfg = Config::d489_treasury(treas_signers, treas_guard, [3; 32]).unwrap();
    let treasury_addr = treas_cfg.address();

    // Structured JSON format matching FINAL-GENESIS-RUNBOOK.md Step 2.2 round-trips via custody_from_json.
    let quorum_json = |t: u8, keys: &[AccountId]| {
        mine_core::Json::obj([
            ("threshold", mine_core::Json::Int(i64::from(t))),
            (
                "signers",
                mine_core::Json::Arr(
                    keys.iter()
                        .map(|k| mine_core::Json::from(hex(&k.0)))
                        .collect(),
                ),
            ),
        ])
    };
    let custody_doc = mine_core::Json::obj([(
        "custody",
        mine_core::Json::obj([
            (
                "investors",
                mine_core::Json::obj([
                    ("main", quorum_json(3, &inv_signers)),
                    ("guardians", quorum_json(3, &inv_guard)),
                    ("salt", mine_core::Json::from(hex(&[1; 32]))),
                ]),
            ),
            (
                "team",
                mine_core::Json::obj([
                    ("main", quorum_json(3, &team_signers)),
                    ("guardians", quorum_json(3, &team_guard)),
                    ("salt", mine_core::Json::from(hex(&[2; 32]))),
                ]),
            ),
            (
                "treasury",
                mine_core::Json::obj([
                    ("main", quorum_json(4, &treas_signers)),
                    ("guardians", quorum_json(3, &treas_guard)),
                    ("salt", mine_core::Json::from(hex(&[3; 32]))),
                ]),
            ),
        ]),
    )]);
    std::fs::write(&path, custody_doc.canonical()).unwrap();
    let parsed_custody = mine_node::genesis_file::custody_from_json(
        &mine_core::Json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap(),
    )
    .expect("custody_from_json parses Step 2.2 format");
    assert_eq!(
        parsed_custody,
        GenesisCustody {
            investors: Some(inv_cfg),
            team: Some(team_cfg),
            treasury: Some(treas_cfg),
        }
    );

    // Mismatched project_keys.treasury is rejected on mainnet; matching treasury_addr validates and builds!
    gf.custody = parsed_custody;
    assert!(
        gf.validate().is_err(),
        "treasury address mismatch must fail"
    );
    gf.project_keys.treasury = treasury_addr;
    gf.validate()
        .expect("complete D-489 mainnet custody validates");
    let chain = gf
        .chain()
        .expect("mainnet genesis builds with D-489 custody");
    assert_eq!(
        chain.kernel.custody_beneficiaries,
        [
            Some(gf.custody.investors.as_ref().unwrap().address()),
            Some(gf.custody.team.as_ref().unwrap().address()),
            Some(treasury_addr),
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}
