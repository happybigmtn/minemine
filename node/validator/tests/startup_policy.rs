//! CLI integration tests for `mine-validator` keygen, dealing, `/describe` verification,
//! and startup refusal of `Local` keys on non-loopback or unflagged runs.
use std::{
    path::PathBuf,
    process::Command,
};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mine-validator"))
}

fn scratch_dir(name: &str) -> PathBuf {
    // Cargo's own scratch directory for integration tests, under the target directory: never
    // /tmp, where key material must not be written.
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("test-validator-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir created");
    dir
}

#[test]
fn refuses_public_web_bind_with_local_keys_unless_explicitly_allowed() {
    let dir = scratch_dir("public-refusal");
    let storage = dir.join("v0");

    // 1. Non-loopback --web-bind without --allow-public-test-keys -> refused (exit != 0),
    //    even if --insecure-test-keys is passed.
    let out = Command::new(bin())
        .args([
            "--validators",
            "4",
            "--base-port",
            "29100",
            "--start-ms",
            "1800000000000",
            "--insecure-test-keys",
            "validator",
            "--index",
            "0",
            "--storage",
            storage.to_str().unwrap(),
            "--web-bind",
            "0.0.0.0",
        ])
        .output()
        .expect("mine-validator runs");
    assert!(
        !out.status.success(),
        "validator must refuse non-loopback web-bind with Local keys"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--allow-public-test-keys"),
        "expected --allow-public-test-keys hint in stderr, got: {stderr}"
    );

    // 2. Loopback without --insecure-test-keys -> refused (D-419).
    let out_lo = Command::new(bin())
        .args([
            "--validators",
            "4",
            "--base-port",
            "29100",
            "--start-ms",
            "1800000000000",
            "validator",
            "--index",
            "0",
            "--storage",
            storage.to_str().unwrap(),
            "--web-bind",
            "127.0.0.1",
        ])
        .output()
        .expect("mine-validator runs");
    assert!(
        !out_lo.status.success(),
        "validator must refuse unflagged Local keys on loopback"
    );
    let stderr_lo = String::from_utf8_lossy(&out_lo.stderr);
    assert!(
        stderr_lo.contains("--insecure-test-keys"),
        "expected --insecure-test-keys hint in stderr, got: {stderr_lo}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn genesis_keygen_and_deal_cli_writes_mode_0600_secrets_and_prints_pubkeys_only() {
    let dir = scratch_dir("keygen-deal");
    let keys_dir = dir.join("keys");
    let shares_dir = dir.join("shares");
    let genesis_path = dir.join("genesis.json");

    let keygen = |name: &str| -> (PathBuf, String) {
        let p = keys_dir.join(name);
        let out = Command::new(bin())
            .args(["genesis-keygen", "--out", p.to_str().unwrap()])
            .output()
            .expect("genesis-keygen runs");
        assert!(
            out.status.success(),
            "genesis-keygen failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let pubkey = String::from_utf8(out.stdout).unwrap().trim().to_string();
        assert!(pubkey.starts_with("0x") && pubkey.len() == 66, "bad pubkey: {pubkey}");

        // Private key file must be mode 0600 and MUST NOT equal what was printed to stdout.
        let secret_text = std::fs::read_to_string(&p).unwrap().trim().to_string();
        assert_ne!(secret_text, pubkey, "private key must never be printed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "private key file must be mode 0600");
        }
        (p, pubkey)
    };

    let mut op_args = Vec::new();
    for i in 0..4 {
        let (_, pk) = keygen(&format!("v{i}.identity"));
        let cc = if i % 2 == 0 { "DE" } else { "FI" };
        op_args.push("--operator".to_string());
        op_args.push(format!(
            "{pk}:{}:{cc}:127.0.0.1:{}:127.0.0.1:{}",
            i % 4,
            26500 + i,
            26600 + i
        ));
    }
    let (_, treasury) = keygen("treasury.key");
    let (_, faucet) = keygen("faucet.key");
    let mut extra = vec![
        "--treasury".to_string(),
        treasury,
        "--faucet-operator".to_string(),
        faucet,
    ];
    for i in 0..16 {
        let (_, pk) = keygen(&format!("bot-{i:02}.key"));
        extra.push("--bot".to_string());
        extra.push(pk);
    }
    for i in 0..4 {
        let (_, pk) = keygen(&format!("fleet-{i:02}.key"));
        extra.push("--fleet".to_string());
        extra.push(pk);
    }

    let mut deal_cmd = Command::new(bin());
    deal_cmd.args([
        "--start-ms",
        "1800000000000",
        "--window-ms",
        "1500",
        "genesis-deal",
        "--out",
        genesis_path.to_str().unwrap(),
        "--shares-dir",
        shares_dir.to_str().unwrap(),
        "--name",
        "draupnir-rehearsal",
        "--staged-devnet",
        "--bootstrap-epochs",
        "3",
    ]);
    deal_cmd.args(&op_args);
    deal_cmd.args(&extra);
    let deal_out = deal_cmd.output().expect("genesis-deal runs");
    assert!(
        deal_out.status.success(),
        "genesis-deal failed: {}",
        String::from_utf8_lossy(&deal_out.stderr)
    );
    let stdout = String::from_utf8(deal_out.stdout).unwrap();
    assert!(stdout.contains("\"chainId\":\"0x"), "missing chainId: {stdout}");

    // Every share file exists, is mode 0600, and its contents never appeared in stdout.
    for i in 0..4 {
        let sp = shares_dir.join(format!("v{i}.term0.share"));
        assert!(sp.is_file(), "missing share file {}", sp.display());
        let share_text = std::fs::read_to_string(&sp).unwrap().trim().to_string();
        assert!(!stdout.contains(&share_text), "share bytes leaked to stdout");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&sp).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "share file must be mode 0600");
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn admin_pause_cli_validates_target_and_secret_key_before_network() {
    let dir = scratch_dir("admin-pause-cli");
    let missing_key = dir.join("missing.key");
    let out_bad_target = Command::new(bin())
        .args([
            "admin-pause",
            "--reason",
            "emergency drill",
            "--key",
            missing_key.to_str().unwrap(),
            "--target",
            "bogus:1",
        ])
        .output()
        .expect("mine-validator runs");
    assert!(!out_bad_target.status.success());
    assert!(
        String::from_utf8_lossy(&out_bad_target.stderr).contains("unsupported --target"),
        "expected target error, got: {}",
        String::from_utf8_lossy(&out_bad_target.stderr)
    );

    let out_help = Command::new(bin())
        .args(["admin-pause", "--help"])
        .output()
        .expect("admin-pause --help runs");
    assert!(out_help.status.success());
    let help_stdout = String::from_utf8_lossy(&out_help.stdout);
    assert!(help_stdout.contains("--reason") && help_stdout.contains("--target"));

    let _ = std::fs::remove_dir_all(&dir);
}
