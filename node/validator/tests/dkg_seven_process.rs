//! Seven-process multi-host interactive Term-0 DKG CLI integration test (M-01a / M-02a / M-03 / M-05a).
//!
//! Spawns 7 separate `mine-validator genesis-dkg` OS processes where each process sees ONLY its
//! own Ed25519 identity key, verifies all 7 converge on the identical `DkgOutput` and produce
//! valid mode-0600 BLS12-381 MinSig shares, then runs `mine-validator genesis-deal --dkg-output`
//! (non-staged, D-489 custody vaults, disjoint admin/guardian keys, 7 diverse operators) and
//! verifies the resulting `genesis.json` validates and builds cleanly through strict `Registry::genesis`.

use commonware_cryptography::Signer as _;
use mine_core::{hex, Json};
use mine_kernel::{
    custody::{Config, Policy, Quorum, D489_TIMELOCK_THRESHOLD, D489_TREASURY_DAY_LIMIT_BPS, ROTATE_DELAY_MS},
    AccountId,
};
use mine_node::{
    dkg,
    genesis_file::{generate_ed25519_key, read_share_file, GenesisFile},
    types::{consensus_namespace_for, key_of, Scheme},
};
use std::{
    net::TcpListener,
    path::PathBuf,
    process::{Child, Command, Stdio},
};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mine-validator"))
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("test-dkg-seven-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir created");
    dir
}

fn reserve_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

fn random_pub() -> AccountId {
    let sk = generate_ed25519_key().expect("OS RNG keygen");
    AccountId(key_of(&sk.public_key()))
}

fn make_vault(threshold: u8, n: usize, day_limit_bps: Option<u16>, salt_byte: u8) -> (Config, Json) {
    let mut main_signers: Vec<AccountId> = (0..n).map(|_| random_pub()).collect();
    main_signers.sort();
    let mut guard_signers: Vec<AccountId> = (0..5).map(|_| random_pub()).collect();
    guard_signers.sort();
    let salt = [salt_byte; 32];
    let cfg = Config {
        main: Quorum {
            signers: main_signers.clone(),
            threshold,
        },
        policy: Policy {
            timelock: Some((D489_TIMELOCK_THRESHOLD, ROTATE_DELAY_MS)),
            epoch_limit: None,
            day_limit_bps,
            destinations: Vec::new(),
            guardians: Some(Quorum {
                signers: guard_signers.clone(),
                threshold: 3,
            }),
        },
        salt,
    };
    let mut fields = vec![
        (
            "main",
            Json::obj([
                ("threshold", Json::Int(i64::from(threshold))),
                (
                    "signers",
                    Json::Arr(main_signers.iter().map(|k| Json::from(hex(&k.0))).collect()),
                ),
            ]),
        ),
        (
            "guardians",
            Json::obj([
                ("threshold", Json::Int(3)),
                (
                    "signers",
                    Json::Arr(guard_signers.iter().map(|k| Json::from(hex(&k.0))).collect()),
                ),
            ]),
        ),
        ("salt", Json::from(hex(&salt))),
    ];
    if let Some(bps) = day_limit_bps {
        fields.push(("dayLimitBps", Json::Int(i64::from(bps))));
    }
    (cfg, Json::obj(fields))
}

#[test]
fn seven_independent_processes_run_term0_dkg_and_assemble_non_staged_mainnet_genesis() {
    let dir = scratch_dir("mainnet");
    let keys_dir = dir.join("keys");
    let dkg_dir = dir.join("dkg");
    std::fs::create_dir_all(&keys_dir).unwrap();
    std::fs::create_dir_all(&dkg_dir).unwrap();

    // 1. Generate 7 independent operator identity keys (each party will only receive its own path).
    let countries = ["DE", "FI", "US", "JP", "NL", "SG", "CA"];
    let host_ids = [1u32, 2, 3, 4, 5, 6, 7];
    let mut id_paths = Vec::with_capacity(7);
    let mut op_specs = Vec::with_capacity(7);
    let mut op_pubkeys = Vec::with_capacity(7);
    let mut dkg_ports = Vec::with_capacity(7);

    for i in 0..7usize {
        let kp = keys_dir.join(format!("v{i}.identity"));
        let out = Command::new(bin())
            .args(["genesis-keygen", "--out", kp.to_str().unwrap()])
            .output()
            .expect("genesis-keygen runs");
        assert!(
            out.status.success(),
            "keygen failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let pubkey = String::from_utf8(out.stdout).unwrap().trim().to_string();
        let p2p_port = reserve_free_port();
        let gw_port = reserve_free_port();
        op_specs.push(format!(
            "{pubkey}:{}:{}:127.0.0.1:{p2p_port}:127.0.0.1:{gw_port}",
            host_ids[i], countries[i]
        ));
        id_paths.push(kp);
        op_pubkeys.push(pubkey);
        dkg_ports.push(p2p_port);
    }

    // 2. Spawn 7 separate OS processes for `mine-validator genesis-dkg`.
    let domain_seed = format!("0x{}", "5a".repeat(32));
    let mut children: Vec<(usize, PathBuf, PathBuf, Child)> = Vec::with_capacity(7);
    for i in 0..7usize {
        let share_out = dkg_dir.join(format!("v{i}.term0.share"));
        let output_out = dkg_dir.join(format!("v{i}.dkg-output.hex"));
        let mut cmd = Command::new(bin());
        cmd.arg("genesis-dkg")
            .args(["--identity-key", id_paths[i].to_str().unwrap()])
            .args(["--domain-seed", &domain_seed])
            .args(["--listen", &format!("127.0.0.1:{}", dkg_ports[i])])
            .args(["--share-out", share_out.to_str().unwrap()])
            .args(["--output-out", output_out.to_str().unwrap()])
            .args(["--timeout-secs", "60"]);
        for spec in &op_specs {
            cmd.args(["--operator", spec]);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = cmd.spawn().expect("spawn genesis-dkg party");
        children.push((i, share_out, output_out, child));
    }

    let mut joint_output_hex: Option<String> = None;
    let mut share_paths = Vec::with_capacity(7);
    for (i, share_out, output_out, child) in children {
        let res = child.wait_with_output().expect("wait genesis-dkg party");
        assert!(
            res.status.success(),
            "genesis-dkg party {i} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&res.stdout),
            String::from_utf8_lossy(&res.stderr)
        );
        let out_hex = std::fs::read_to_string(&output_out)
            .expect("dkg output written")
            .trim()
            .to_string();
        if let Some(prev) = &joint_output_hex {
            assert_eq!(prev, &out_hex, "party {i} produced divergent DkgOutput");
        } else {
            joint_output_hex = Some(out_hex);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&share_out).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "party {i} share must be mode 0600");
        }
        share_paths.push(share_out);
    }

    // 3. Verify all 7 produced shares construct valid BLS12-381 MinSig signers for the joint output.
    let output_path = dkg_dir.join("v0.dkg-output.hex");
    let output_bytes = mine_core::parse_hex(joint_output_hex.as_ref().unwrap()).unwrap();
    let dkg_output = dkg::decode_output(&output_bytes).expect("valid DkgOutput");
    let op_keys: Vec<[u8; 32]> = op_pubkeys
        .iter()
        .map(|s| mine_core::parse_hex(s).unwrap().try_into().unwrap())
        .collect();
    let set = dkg::set_of(&op_keys).expect("valid validator set");
    let ns = consensus_namespace_for(&[0x5au8; 32]);
    for (i, sp) in share_paths.iter().enumerate() {
        let share = read_share_file(sp).unwrap_or_else(|e| panic!("read share {i}: {e}"));
        assert!(
            Scheme::signer(&ns, set.clone(), dkg_output.public().clone(), share).is_some(),
            "party {i} share must form a valid BLS12-381 MinSig signer"
        );
    }

    // 4. Assemble D-489 custody vaults + disjoint admin/guardian keys + faucet key.
    let (_inv_cfg, inv_json) = make_vault(3, 5, None, 1);
    let (_team_cfg, team_json) = make_vault(3, 5, None, 2);
    let (treas_cfg, treas_json) = make_vault(4, 7, Some(D489_TREASURY_DAY_LIMIT_BPS), 3);
    let treasury_addr = hex(&treas_cfg.address().0);
    let custody_path = dir.join("custody.json");
    let custody_doc = Json::obj([(
        "custody",
        Json::obj([
            ("investors", inv_json),
            ("team", team_json),
            ("treasury", treas_json),
        ]),
    )]);
    std::fs::write(&custody_path, custody_doc.canonical()).unwrap();

    let faucet_pub = hex(&random_pub().0);
    let admin_pubs: Vec<String> = (0..3).map(|_| hex(&random_pub().0)).collect();
    let guardian_pubs: Vec<String> = (0..3).map(|_| hex(&random_pub().0)).collect();
    let genesis_path = dir.join("genesis.json");

    // 5. Run non-staged `genesis-deal --dkg-output` (no --staged-devnet, bootstrap_epochs=0).
    let mut deal = Command::new(bin());
    deal.args(["--start-ms", "1800000000000", "genesis-deal"])
        .args(["--out", genesis_path.to_str().unwrap()])
        .args(["--dkg-output", output_path.to_str().unwrap()])
        .args(["--name", "draupnir-mainnet-rehearsal"])
        .args(["--treasury", &treasury_addr])
        .args(["--faucet-operator", &faucet_pub])
        .args(["--custody-config", custody_path.to_str().unwrap()])
        .args(["--bootstrap-epochs", "0"]);
    for spec in &op_specs {
        deal.args(["--operator", spec]);
    }
    for a in &admin_pubs {
        deal.args(["--admin-key", a]);
    }
    for g in &guardian_pubs {
        deal.args(["--guardian", g]);
    }
    let deal_out = deal.output().expect("genesis-deal runs");
    assert!(
        deal_out.status.success(),
        "non-staged genesis-deal --dkg-output failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&deal_out.stdout),
        String::from_utf8_lossy(&deal_out.stderr)
    );

    // 6. Reload genesis.json, verify non-staged invariants and strict Registry::genesis build.
    let gf = GenesisFile::load(&genesis_path).expect("read generated genesis.json");
    assert!(!gf.staged_devnet);
    assert_eq!(gf.bootstrap_epochs, 0);
    assert_eq!(gf.operators.len(), 7);
    assert_eq!(gf.admin_keys.len(), 3);
    assert_eq!(gf.guardian_keys.len(), 3);
    gf.validate().expect("non-staged mainnet genesis validates");
    let genesis = gf.to_genesis().expect("to_genesis succeeds");
    let _chain = genesis.build().expect("strict Registry::genesis build succeeds");

    // 7. Confirm single-dealer non-staged genesis-deal without --dkg-output or escape hatch is refused.
    let refused_path = dir.join("refused.json");
    let refused_shares = dir.join("refused-shares");
    let mut bad = Command::new(bin());
    bad.args(["--start-ms", "1800000000000", "genesis-deal"])
        .args(["--out", refused_path.to_str().unwrap()])
        .args(["--shares-dir", refused_shares.to_str().unwrap()])
        .args(["--name", "draupnir-refused"])
        .args(["--treasury", &treasury_addr])
        .args(["--faucet-operator", &faucet_pub])
        .args(["--custody-config", custody_path.to_str().unwrap()])
        .args(["--bootstrap-epochs", "0"]);
    for spec in &op_specs {
        bad.args(["--operator", spec]);
    }
    for a in &admin_pubs {
        bad.args(["--admin-key", a]);
    }
    for g in &guardian_pubs {
        bad.args(["--guardian", g]);
    }
    let bad_out = bad.output().expect("refused genesis-deal runs");
    assert!(
        !bad_out.status.success(),
        "non-staged single-dealer genesis-deal must fail closed without --dkg-output"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
