//! Integration tests for M-06 (plaintext term0.share shredding after first sealed start + restart
//! from sealed keystore), L-05 (0600 sealing key mode guard), and M-18a (`mine-validator --version`).

use std::{
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mine-validator"))
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("test-sealed-share-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir created");
    dir
}

fn reserve_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

fn keygen(out: &Path) -> String {
    let res = Command::new(bin())
        .args(["genesis-keygen", "--out", out.to_str().unwrap()])
        .output()
        .expect("genesis-keygen runs");
    assert!(
        res.status.success(),
        "keygen failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    String::from_utf8(res.stdout).unwrap().trim().to_string()
}

fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.is_file() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    path.is_file()
}

fn wait_for_absence(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !path.exists() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    !path.exists()
}

fn wait_for_port(port: u16, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

fn kill_and_wait(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn version_flag_succeeds() {
    let out = Command::new(bin())
        .arg("--version")
        .output()
        .expect("mine-validator --version runs");
    assert!(
        out.status.success(),
        "--version failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("mine-validator"),
        "unexpected --version stdout: {stdout}"
    );
}

#[test]
fn sealed_start_shreds_plaintext_share_restarts_from_keystore_and_rejects_world_readable_share_key()
{
    let dir = scratch_dir("m06-l05");
    let keys_dir = dir.join("keys");
    let shares_dir = dir.join("shares");
    let storage_dir = dir.join("storage");
    std::fs::create_dir_all(&keys_dir).unwrap();

    // 1. Deal a minimal 4-validator staged genesis for fast local startup testing.
    let v0_id = keys_dir.join("v0.identity");
    let v0_pub = keygen(&v0_id);
    let v1_pub = keygen(&keys_dir.join("v1.identity"));
    let v2_pub = keygen(&keys_dir.join("v2.identity"));
    let v3_pub = keygen(&keys_dir.join("v3.identity"));
    let treasury_pub = keygen(&keys_dir.join("treasury.key"));
    let faucet_pub = keygen(&keys_dir.join("faucet.key"));
    let p2p_port = reserve_free_port();
    let gw_port = reserve_free_port();
    let web_port = gw_port + 100;
    let genesis_path = dir.join("genesis.json");

    let deal = Command::new(bin())
        .args(["--start-ms", "1800000000000", "genesis-deal"])
        .args(["--out", genesis_path.to_str().unwrap()])
        .args(["--shares-dir", shares_dir.to_str().unwrap()])
        .args(["--name", "draupnir-m06-test"])
        .args(["--staged-devnet"])
        .args(["--treasury", &treasury_pub])
        .args(["--faucet-operator", &faucet_pub])
        .args([
            "--operator",
            &format!("{v0_pub}:0:DE:127.0.0.1:{p2p_port}:127.0.0.1:{gw_port}"),
            "--operator",
            &format!("{v1_pub}:1:FI:127.0.0.1:{}:127.0.0.1:{}", reserve_free_port(), reserve_free_port()),
            "--operator",
            &format!("{v2_pub}:2:DE:127.0.0.1:{}:127.0.0.1:{}", reserve_free_port(), reserve_free_port()),
            "--operator",
            &format!("{v3_pub}:3:FI:127.0.0.1:{}:127.0.0.1:{}", reserve_free_port(), reserve_free_port()),
        ])
        .output()
        .expect("genesis-deal runs");
    assert!(
        deal.status.success(),
        "genesis-deal failed: {}",
        String::from_utf8_lossy(&deal.stderr)
    );

    let plaintext_share = shares_dir.join("v0.term0.share");
    assert!(plaintext_share.is_file(), "plaintext share created");

    // 2. Create a 0644 share key first and assert L-05 rejects it!
    let share_key_path = dir.join("v0.sharekey");
    std::fs::write(&share_key_path, [0x42u8; 32]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&share_key_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let bad = Command::new(bin())
            .args(["--genesis", genesis_path.to_str().unwrap(), "validator"])
            .args(["--index", "0"])
            .args(["--storage", storage_dir.to_str().unwrap()])
            .args(["--identity-key", v0_id.to_str().unwrap()])
            .args(["--term0-share", plaintext_share.to_str().unwrap()])
            .args(["--share-key", share_key_path.to_str().unwrap()])
            .args(["--web-bind", "127.0.0.1"])
            .output()
            .expect("validator with 0644 share-key runs");
        assert!(
            !bad.status.success(),
            "0644 share-key must be refused by L-05 mode check"
        );
        // Plaintext share must NOT have been shredded on refused start.
        assert!(
            plaintext_share.is_file(),
            "plaintext share should remain intact when startup is refused"
        );

        // Fix mode to 0600 for the real start.
        std::fs::set_permissions(&share_key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    // 3. First start with 0600 --share-key: must seal term-0.share into keystore AND shred plaintext file!
    let mut first = Command::new(bin())
        .args(["--genesis", genesis_path.to_str().unwrap(), "validator"])
        .args(["--index", "0"])
        .args(["--storage", storage_dir.to_str().unwrap()])
        .args(["--identity-key", v0_id.to_str().unwrap()])
        .args(["--term0-share", plaintext_share.to_str().unwrap()])
        .args(["--share-key", share_key_path.to_str().unwrap()])
        .args(["--web-bind", "127.0.0.1"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn validator first start");

    let sealed_path = storage_dir.join("shares").join("term-0.share");
    let sealed_ok = wait_for_file(&sealed_path, Duration::from_secs(15));
    let shredded_ok = wait_for_absence(&plaintext_share, Duration::from_secs(15));
    let port_ok = wait_for_port(web_port, Duration::from_secs(15));
    kill_and_wait(&mut first);

    assert!(sealed_ok, "sealed keystore file term-0.share must be created");
    assert!(
        shredded_ok,
        "plaintext term0.share must be shredded and unlinked after first sealed start"
    );
    assert!(port_ok, "validator web gateway must listen on first start");
    let sealed_bytes = std::fs::read(&sealed_path).expect("read sealed share");
    assert!(
        sealed_bytes.starts_with(b"DRPSHAR1"),
        "sealed share must begin with DRPSHAR1 magic"
    );

    // 4. Second start WITHOUT --term0-share (and with plaintext file gone): must load from sealed keystore!
    let mut second = Command::new(bin())
        .args(["--genesis", genesis_path.to_str().unwrap(), "validator"])
        .args(["--index", "0"])
        .args(["--storage", storage_dir.to_str().unwrap()])
        .args(["--identity-key", v0_id.to_str().unwrap()])
        .args(["--share-key", share_key_path.to_str().unwrap()])
        .args(["--web-bind", "127.0.0.1"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn validator restart");

    let restart_ok = wait_for_port(web_port, Duration::from_secs(15));
    kill_and_wait(&mut second);
    assert!(
        restart_ok,
        "validator restart without plaintext share must succeed from sealed DRPSHAR1 keystore"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
