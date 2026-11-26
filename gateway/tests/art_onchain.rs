//! End-to-end tests for fully on-chain ART release script storage, dependency registry,
//! certified Merkle-proven node queries (`artRelease`, `artReleaseScript`, `artToken`,
//! `artDependency`), and HTTP `/v1/art/...` endpoints matching `chain-api.prrp.fun`.

use commonware_codec::Encode;
use commonware_consensus::{
    simplex::types::{Finalization, Finalize, Proposal},
    types::{Epoch, Round, View},
};
use commonware_cryptography::Signer as _;
use commonware_parallel::Sequential;
use commonware_utils::{channel::mpsc, non_empty};
use mine_core::{parse_hex, Json};
use mine_gateway::{
    hub::{Hub, Quotas, Subscription},
    light::Light,
    ws::WebLimits,
};
use mine_kernel::art::{
    ArtAdmin, ArtDependencySpec, ArtReleaseScriptSpec, ArtReleaseSpec, ART_BUNDLE_FORMAT_RSARTB01,
    ART_BUSINESS_ID, ART_COMPRESSION_NONE, CURVE_RATIONAL_SIGMOID, DEFAULT_ARTIST_BURN_BPS,
    DEFAULT_ARTIST_MINT_BPS, DEFAULT_ARTIST_SECONDARY_BPS, DEFAULT_BURN_FEE_BPS,
    DEFAULT_MINT_FEE_BPS, DEFAULT_SECONDARY_FEE_BPS, MAX_ART_CHUNK_BYTES, RELEASE1_MAX_ACTIVE,
    RELEASE1_MAX_MINTS, SIGMOID_HILL_N, SIGMOID_MIDPOINT_RELEASE1,
};
use mine_kernel::art_hash::{blake3_256, rsartb01_manifest_hashes, sha256, RSARTB01_MAGIC};
use mine_kernel::{AccountId, ChainInput, Item, Refusal, TxBody, MINE};
use mine_node::{
    app::{Mailbox, Msg, Published, Sink},
    codec::Reader,
    exec::{
        art_dependency_key, art_release_key, art_release_script_chunk_key, art_release_script_key,
        art_token_key, decode_chain_input, markets::MarketLaunch,
    },
    local::Local,
    sim::Sim,
    types::{Block, Call, Digest, Scheme, Tx},
};
use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
    time::Instant,
};

fn local() -> Local {
    Local {
        validators: 4,
        // Both tests mint from player zero. Keep the V2 bootstrap credit with that buyer.
        players: 1,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    }
}

fn signers(local: &Local) -> Vec<Scheme> {
    signers_for(local, &local.genesis().chain_id())
}

fn signers_for(local: &Local, chain_id: &[u8; 32]) -> Vec<Scheme> {
    let (output, shares) = local.deal();
    let ns = mine_node::types::consensus_namespace_for(chain_id);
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

fn submit(hub: &Hub, tx: &Tx) -> Tx {
    let (sender, mut inbox) = mpsc::unbounded_channel::<Msg>();
    hub.connect(Mailbox(sender));
    let ack = hub
        .answer(
            &Json::obj([
                ("t", Json::from("submit")),
                ("tx", Json::from(mine_core::hex(&tx.encode()))),
            ]),
            &Mutex::new(Subscription::default()),
            &mut Quotas::new(Instant::now()),
            Instant::now(),
        )
        .expect("submission response");
    assert_eq!(
        ack.get("t").and_then(Json::as_str),
        Some("submitted"),
        "{ack:?}"
    );
    let Msg::Tx { bytes, .. } = inbox
        .try_recv()
        .expect("the gateway queued the transaction")
    else {
        panic!("unexpected gateway message");
    };
    Tx::decode(&bytes).expect("decode the queued transaction")
}

fn http_get(addr: SocketAddr, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("connect to gateway http");
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let text = String::from_utf8(raw).expect("utf-8 http response");
    let (head, body) = text.split_once("\r\n\r\n").expect("http header separator");
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .expect("http status code");
    (status, body.to_owned())
}

fn pack_rsartb01(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(RSARTB01_MAGIC);
    out.extend_from_slice(&(files.len() as u32).to_be_bytes());
    for (name, data) in files {
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(data);
    }
    out
}

fn decode_base64(input: &str) -> Vec<u8> {
    fn val(b: u8) -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks_exact(4) {
        let n = (u32::from(val(chunk[0])) << 18)
            | (u32::from(val(chunk[1])) << 12)
            | (u32::from(val(chunk[2])) << 6)
            | u32::from(val(chunk[3]));
        out.push((n >> 16) as u8);
        if chunk[2] != b'=' {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if chunk[3] != b'=' {
            out.push((n & 0xff) as u8);
        }
    }
    out
}

#[test]
fn art_release1_bundle_roundtrips_onchain_through_gateway_with_merkle_proofs() {
    // Load the real frozen AR-02 Release 1 bundle if present in the repo checkout.
    let release_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../products/art/releases/001-substrate-mountain");
    let file_names = [
        "hash.js",
        "engine.js",
        "print-worker.js",
        "print-exporter.js",
        "viewer.html",
    ];
    let files: Vec<(&str, Vec<u8>)> = if release_dir.exists() {
        file_names
            .iter()
            .map(|&name| {
                (
                    name,
                    fs::read(release_dir.join(name)).expect("read frozen AR-02 bundle file"),
                )
            })
            .collect()
    } else {
        vec![
            ("hash.js", b"export const blake3 = () => {};".to_vec()),
            (
                "engine.js",
                b"export const renderStill = () => {};".to_vec(),
            ),
        ]
    };
    let archive = pack_rsartb01(&files);
    let (code_b3, code_s2) = rsartb01_manifest_hashes(&archive).expect("canonical RSARTB01 hashes");
    let stored_b3 = blake3_256(&archive);
    let stored_s2 = sha256(&archive);
    let chunks: Vec<&[u8]> = archive.chunks(MAX_ART_CHUNK_BYTES).collect();
    assert!(!chunks.is_empty());

    let trait_schema = b"{\"activeProfile\":\"barelyHuman10\",\"botCount\":10}".to_vec();

    // Also test the on-chain Dependency Registry (Art Blocks pattern).
    let dep_bytes = b"/* shared deterministic math helper v1 */".to_vec();
    let dep_b3 = blake3_256(&dep_bytes);
    let dep_s2 = sha256(&dep_bytes);

    let loc = local();
    let sigs = signers(&loc);
    let mut light = Light::new(&loc.genesis()).expect("light client genesis");
    let mut sim = Sim::new(loc);

    // Apply ART Pool activation, Release 1 admission (0% artist fee per D-382), dependency
    // registration/chunk/seal, Release 1 script registration/chunks/seal, and one mint directly
    // into kernel state, then run a certified consensus block on top to commit the Merkle root!
    let artist = AccountId([9; 32]);
    let buyer_sk = sim.local.player_key(0);
    let buyer = AccountId(mine_node::types::key_of(&buyer_sk.public_key()));
    // ART_BUSINESS_ID is already active at genesis from Day-0 SPOT launch.
    let mut admin_items = vec![
        Item::Chain(ChainInput::ArtAdmin {
            call: ArtAdmin::AdmitRelease {
                spec: Box::new(ArtReleaseSpec {
                    release_id: 1,
                    artist,
                    code_hash: code_b3,
                    curve_kind: CURVE_RATIONAL_SIGMOID,
                    p0: 100 * MINE,
                    p_cap: 1_120 * MINE,
                    param_a: SIGMOID_MIDPOINT_RELEASE1,
                    param_b: SIGMOID_HILL_N,
                    max_active: RELEASE1_MAX_ACTIVE,
                    max_mints: RELEASE1_MAX_MINTS,
                    mint_fee_bps: DEFAULT_MINT_FEE_BPS,
                    burn_fee_bps: DEFAULT_BURN_FEE_BPS,
                    artist_mint_bps: DEFAULT_ARTIST_MINT_BPS,
                    artist_burn_bps: DEFAULT_ARTIST_BURN_BPS,
                    secondary_fee_bps: DEFAULT_SECONDARY_FEE_BPS,
                    artist_secondary_bps: DEFAULT_ARTIST_SECONDARY_BPS,
                    open_height: 0,
                    reveal_delay_blocks: 1,
                }),
            },
        }),
        Item::Chain(ChainInput::ArtAdmin {
            call: ArtAdmin::RegisterDependency {
                dep: Box::new(ArtDependencySpec {
                    dep_id: 1,
                    name_version: b"math-helper@1.0.0".to_vec(),
                    compression: ART_COMPRESSION_NONE,
                    chunk_count: 1,
                    stored_bytes: dep_bytes.len() as u32,
                    uncompressed_bytes: dep_bytes.len() as u32,
                    stored_blake3: dep_b3,
                    stored_sha256: dep_s2,
                    uncompressed_blake3: dep_b3,
                    uncompressed_sha256: dep_s2,
                }),
            },
        }),
        Item::Chain(ChainInput::ArtAdmin {
            call: ArtAdmin::UploadDependencyChunk {
                dep_id: 1,
                chunk_index: 0,
                data: dep_bytes.clone(),
            },
        }),
        Item::Chain(ChainInput::ArtAdmin {
            call: ArtAdmin::SealDependency { dep_id: 1 },
        }),
        Item::Chain(ChainInput::ArtAdmin {
            call: ArtAdmin::RegisterReleaseScript {
                script: Box::new(ArtReleaseScriptSpec {
                    release_id: 1,
                    bundle_format: ART_BUNDLE_FORMAT_RSARTB01,
                    compression: ART_COMPRESSION_NONE,
                    entry_point: b"viewer.html".to_vec(),
                    trait_schema,
                    dependency_ids: vec![1],
                    chunk_count: chunks.len() as u32,
                    stored_bytes: archive.len() as u32,
                    uncompressed_bytes: archive.len() as u32,
                    stored_blake3: stored_b3,
                    stored_sha256: stored_s2,
                    uncompressed_blake3: stored_b3,
                    uncompressed_sha256: stored_s2,
                    code_hash_blake3: code_b3,
                    code_hash_sha256: code_s2,
                }),
            },
        }),
    ];
    for (idx, chunk) in chunks.iter().enumerate() {
        admin_items.push(Item::Chain(ChainInput::ArtAdmin {
            call: ArtAdmin::UploadReleaseScriptChunk {
                release_id: 1,
                chunk_index: idx as u32,
                data: chunk.to_vec(),
            },
        }));
    }
    admin_items.push(Item::Chain(ChainInput::ArtAdmin {
        call: ArtAdmin::SealReleaseScript { release_id: 1 },
    }));

    // Execute admin setup in kernel, then sync tree & certify a block that mints edition #1!
    let (next_k, fx) = mine_kernel::apply(
        &sim.chain.kernel,
        &mine_kernel::BlockInputs {
            height: sim.chain.kernel.height + 1,
            time_ms: sim.chain.kernel.time_ms,
            beacon: None,
            seed: [0x11; 32],
            items: admin_items,
        },
    );
    assert!(
        !fx.iter()
            .any(|e| matches!(e, mine_kernel::Effect::Refused { .. })),
        "all admin script setup items must succeed: {fx:?}"
    );
    // Re-base sim.chain with the ART state embedded at genesis height (`head.height`) so Sim
    // produces a certified next block (`head.height + 1`) committing the Merkle root!
    let mut genesis_chain = sim.chain.clone();
    genesis_chain.kernel = next_k;
    genesis_chain.kernel.height = genesis_chain.head.height;
    let state_bytes = genesis_chain.state_bytes();
    sim.chain = sim
        .chain
        .restore(&state_bytes)
        .expect("restore chain with on-chain script");
    // Ensure buyer has plenty of MINE for minting.
    assert!(sim.chain.kernel.accounts[&buyer].mine >= 200 * MINE);

    let mint_tx = sim.sign(vec![(
        &buyer_sk,
        Call::Kernel(TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 200 * MINE,
        }),
    )]);
    let outcome = sim.block(200, mint_tx);
    let block = sim.last.clone().expect("mint block");
    let cert = certify(&sigs, 3, &block);

    let hub = Hub::new(sim.chain.clone());
    hub.publish(Published {
        block: Arc::new(block.clone()),
        digest: block.digest(),
        certificate: Some(cert.clone()),
        chain: Arc::new(sim.chain.clone()),
        outcome: Arc::new(outcome),
    });

    // Verify Light client certifies the block root.
    light
        .block(&block.encode(), Some(&cert))
        .expect("light accepts block");

    // 1. Direct Hub::answer queries + Light Merkle proof verification!
    let mut quotas = Quotas::new(Instant::now());
    let sub = Mutex::new(Subscription::default());
    let ask = |req: Json, q: &mut Quotas| hub.answer(&req, &sub, q, Instant::now()).unwrap();

    let script_resp = ask(
        Json::obj([
            ("t", Json::from("artReleaseScript")),
            ("releaseId", Json::Int(1)),
        ]),
        &mut quotas,
    );
    assert_eq!(
        script_resp.get("sealed").and_then(Json::as_bool),
        Some(true)
    );
    assert_eq!(
        script_resp.get("entryPoint").and_then(Json::as_str),
        Some("viewer.html")
    );
    assert_eq!(
        script_resp.get("codeHashBlake3").and_then(Json::as_str),
        Some(format!("0x{}", mine_core::hex(&code_b3)).as_str())
    );
    let height = script_resp.get("height").and_then(Json::as_int).unwrap() as u64;
    let key = parse_hex(script_resp.get("key").unwrap().as_str().unwrap()).unwrap();
    let leaf = parse_hex(script_resp.get("leaf").unwrap().as_str().unwrap()).unwrap();
    let proof = parse_hex(script_resp.get("proof").unwrap().as_str().unwrap()).unwrap();
    assert_eq!(key, art_release_script_key(1));
    light
        .read(height, &key, Some(&leaf), &proof)
        .expect("script metadata leaf is Merkle-proven against certified root");

    let fetched_bytes = decode_base64(script_resp.get("scriptBase64").unwrap().as_str().unwrap());
    assert_eq!(
        fetched_bytes, archive,
        "fetched on-chain script matches archive byte-for-byte"
    );
    assert_eq!(blake3_256(&fetched_bytes), stored_b3);
    assert_eq!(sha256(&fetched_bytes), stored_s2);
    // Verify dependency included in response and proven.
    let deps_arr = script_resp.get("dependencies").unwrap().as_arr().unwrap();
    assert_eq!(deps_arr.len(), 1);
    let dep_obj = &deps_arr[0];
    assert_eq!(
        decode_base64(dep_obj.get("dataBase64").unwrap().as_str().unwrap()),
        dep_bytes
    );
    assert_eq!(
        parse_hex(dep_obj.get("key").unwrap().as_str().unwrap()).unwrap(),
        art_dependency_key(1)
    );
    let dep_leaf = parse_hex(dep_obj.get("leaf").unwrap().as_str().unwrap()).unwrap();
    let dep_proof = parse_hex(dep_obj.get("proof").unwrap().as_str().unwrap()).unwrap();
    light
        .read(height, &art_dependency_key(1), Some(&dep_leaf), &dep_proof)
        .expect("dependency leaf is Merkle-proven");

    // Verify chunk 0 leaf proof directly via `read`.
    let chunk0_read = ask(
        Json::obj([
            ("t", Json::from("read")),
            (
                "key",
                Json::from(mine_core::hex(&art_release_script_chunk_key(1, 0))),
            ),
        ]),
        &mut quotas,
    );
    let chunk0_leaf = parse_hex(chunk0_read.get("leaf").unwrap().as_str().unwrap()).unwrap();
    let chunk0_proof = parse_hex(chunk0_read.get("proof").unwrap().as_str().unwrap()).unwrap();
    assert_eq!(chunk0_leaf.as_slice(), chunks[0]);
    light
        .read(
            height,
            &art_release_script_chunk_key(1, 0),
            Some(&chunk0_leaf),
            &chunk0_proof,
        )
        .expect("script chunk 0 is Merkle-proven");

    // Verify Release 1 metadata leaf + 0 artist bps.
    let rel_resp = ask(
        Json::obj([("t", Json::from("artRelease")), ("releaseId", Json::Int(1))]),
        &mut quotas,
    );
    assert_eq!(
        rel_resp.get("artistMintBps").and_then(Json::as_int),
        Some(0)
    );
    assert_eq!(
        rel_resp.get("artistBurnBps").and_then(Json::as_int),
        Some(0)
    );
    assert_eq!(
        rel_resp.get("artistSecondaryBps").and_then(Json::as_int),
        Some(0)
    );
    assert_eq!(
        rel_resp.get("scriptSealed").and_then(Json::as_bool),
        Some(true)
    );
    let rel_leaf = parse_hex(rel_resp.get("leaf").unwrap().as_str().unwrap()).unwrap();
    let rel_proof = parse_hex(rel_resp.get("proof").unwrap().as_str().unwrap()).unwrap();
    light
        .read(height, &art_release_key(1), Some(&rel_leaf), &rel_proof)
        .expect("release leaf is Merkle-proven");

    // Verify minted token #1 over live HTTP GET `/v1/art/releases/1/script` and `/tokens/1`!
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    hub.serve_web_with(listener, WebLimits::default());

    let (st, script_http_body) = http_get(addr, "/v1/art/releases/1/script");
    assert_eq!(st, 200);
    let script_http = Json::parse(&script_http_body).expect("valid script json");
    assert_eq!(
        decode_base64(script_http.get("scriptBase64").unwrap().as_str().unwrap()),
        archive
    );

    let (st_tok, tok_http_body) = http_get(addr, "/v1/art/releases/1/tokens/1");
    assert_eq!(st_tok, 200);
    let tok_http = Json::parse(&tok_http_body).expect("valid token json");
    let tok_leaf = parse_hex(tok_http.get("leaf").unwrap().as_str().unwrap()).unwrap();
    let tok_proof = parse_hex(tok_http.get("proof").unwrap().as_str().unwrap()).unwrap();
    light
        .read(height, &art_token_key(1, 1), Some(&tok_leaf), &tok_proof)
        .expect("token #1 leaf is Merkle-proven");

    let (st_404, _) = http_get(addr, "/v1/art/releases/999/script");
    assert_eq!(st_404, 404);
}

#[test]
fn art_release1_opens_at_genesis_and_mints_through_the_gateway() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script_path = repo_root.join("ops/art/release1-admit.sh");
    if !script_path.exists() {
        return;
    }

    // 1. Verify both compression modes emitted by ops/art/release1-admit.sh decode cleanly
    //    through `mine_node::exec::decode_chain_input` with zero trailing bytes.
    let mut expected_code_b3 = String::new();
    for compression in ["none", "gzip"] {
        let out = Command::new("bash")
            .arg(&script_path)
            .args([
                "--compression",
                compression,
                "--reveal-delay",
                "1",
                "--artist",
                "0909090909090909090909090909090909090909090909090909090909090909",
            ])
            .output()
            .expect("invoke ops/art/release1-admit.sh");
        assert!(
            out.status.success(),
            "release1-admit.sh ({compression}) failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed = Json::parse(&String::from_utf8(out.stdout).expect("utf-8 json"))
            .expect("valid admit sequence json");
        let seq = parsed
            .get("sequence")
            .and_then(Json::as_arr)
            .expect("sequence array");
        assert!(
            seq.len() >= 4,
            "expected admit + register + >=1 chunk + seal"
        );
        let code_b3 = parsed
            .get("hashes")
            .and_then(|h| h.get("codeHashBlake3"))
            .and_then(Json::as_str)
            .expect("codeHashBlake3")
            .to_owned();
        for entry in seq {
            let wire_hex = entry
                .get("chainInputHex")
                .and_then(Json::as_str)
                .expect("chainInputHex");
            let wire_prefixed = if wire_hex.starts_with("0x") {
                wire_hex.to_owned()
            } else {
                format!("0x{wire_hex}")
            };
            let wire = parse_hex(&wire_prefixed).expect("valid hex wire bytes");
            let mut reader = Reader::new(&wire);
            assert!(matches!(
                decode_chain_input(&mut reader),
                Some(ChainInput::ArtAdmin { .. })
            ));
            assert!(reader.done(), "zero trailing bytes after ChainInput decode");
        }
        if compression == "none" {
            expected_code_b3 = code_b3;
        }
    }

    let emitted = Command::new("bash")
        .arg(&script_path)
        .args(["--genesis-hex", "--reveal-delay", "1"])
        .output()
        .expect("emit genesis launch file");
    assert!(
        emitted.status.success(),
        "{}",
        String::from_utf8_lossy(&emitted.stderr)
    );
    let launch = String::from_utf8(emitted.stdout).expect("UTF-8 launch file");
    let truncated = launch.lines().take(2).collect::<Vec<_>>().join("\n");
    assert!(MarketLaunch::from_hex(&truncated).is_err());

    let mut loc = local();
    loc.players = 1;
    let mut genesis = loc.genesis();
    let plain_chain_id = genesis.chain_id();
    MarketLaunch::from_hex(&launch)
        .expect("valid launch file")
        .append_to(&mut genesis.bootstrap);
    assert_ne!(genesis.chain_id(), plain_chain_id);
    let sigs = signers_for(&loc, &genesis.chain_id());
    let mut light = Light::new(&genesis).expect("light client market genesis");
    let mut sim = Sim::on(loc, genesis.build().expect("market genesis"));
    let next_k = &sim.chain.kernel;
    mine_kernel::invariants::check_state(next_k).expect("market genesis conserves supply");
    assert_eq!(next_k.art_releases[&1].reserve, 0);
    assert_eq!(next_k.biz_pools[&ART_BUSINESS_ID].backing, 0);
    let sealed_script = next_k
        .art_release_scripts
        .get(&1)
        .expect("release 1 script stored");
    assert!(sealed_script.sealed, "release 1 script must be sealed");
    assert_eq!(
        mine_core::hex(&sealed_script.code_hash_blake3),
        format!("0x{expected_code_b3}")
    );

    // One-way check: re-sealing or uploading a chunk after SealReleaseScript must be refused.
    let (_, post_seal_fx) = mine_kernel::apply(
        next_k,
        &mine_kernel::BlockInputs {
            height: next_k.height + 1,
            time_ms: next_k.time_ms,
            beacon: None,
            seed: [0x23; 32],
            items: vec![
                Item::Chain(ChainInput::ArtAdmin {
                    call: ArtAdmin::SealReleaseScript { release_id: 1 },
                }),
                Item::Chain(ChainInput::ArtAdmin {
                    call: ArtAdmin::UploadReleaseScriptChunk {
                        release_id: 1,
                        chunk_index: 0,
                        data: vec![0xaa],
                    },
                }),
            ],
        },
    );
    let refused_bad_param = post_seal_fx
        .iter()
        .filter(|e| {
            matches!(
                e,
                mine_kernel::Effect::Refused {
                    why: Refusal::BadParam,
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        refused_bad_param, 2,
        "both post-seal SealReleaseScript and UploadReleaseScriptChunk must be refused with BadParam"
    );

    let buyer_sk = sim.local.player_key(0);
    let mint_tx = sim.sign(vec![(
        &buyer_sk,
        Call::Kernel(TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 200 * MINE,
        }),
    )]);
    let hub = Hub::new(sim.chain.clone());
    sim.block(200, vec![submit(&hub, &mint_tx[0])]);
    let blk1 = sim.last.clone().expect("mint commit block");
    let cert1 = certify(&sigs, 3, &blk1);
    light
        .block(&blk1.encode(), Some(&cert1))
        .expect("light accepts commit block");

    // Advance one block so reveal_delay_blocks=1 reveals token #1 via AUD-03 delayed beacon.
    let outcome2 = sim.block(200, Vec::new());
    let blk2 = sim.last.clone().expect("reveal block");
    let cert2 = certify(&sigs, 3, &blk2);
    light
        .block(&blk2.encode(), Some(&cert2))
        .expect("light accepts reveal block");

    let tok1 = sim
        .chain
        .kernel
        .art_tokens
        .get(&(1, 1))
        .expect("edition #1 exists");
    assert!(
        tok1.revealed,
        "edition #1 must reveal after reveal_delay_blocks"
    );
    assert_ne!(
        tok1.seed, [0u8; 32],
        "revealed AUD-03 seed must be non-zero"
    );

    hub.publish(Published {
        block: Arc::new(blk2.clone()),
        digest: blk2.digest(),
        certificate: Some(cert2),
        chain: Arc::new(sim.chain.clone()),
        outcome: Arc::new(outcome2),
    });

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    hub.serve_web_with(listener, WebLimits::default());

    let (st_script, body_script) = http_get(addr, "/v1/art/releases/1/script");
    assert_eq!(st_script, 200);
    let script_json = Json::parse(&body_script).expect("valid script json");
    assert_eq!(
        script_json
            .get("codeHashBlake3")
            .and_then(Json::as_str)
            .map(|s| s.trim_start_matches("0x")),
        Some(expected_code_b3.as_str())
    );
    assert_eq!(
        script_json.get("sealed").and_then(Json::as_bool),
        Some(true)
    );

    let (st_tok, body_tok) = http_get(addr, "/v1/art/releases/1/tokens/1");
    assert_eq!(st_tok, 200);
    let tok_json = Json::parse(&body_tok).expect("valid token json");
    assert_eq!(tok_json.get("revealed").and_then(Json::as_bool), Some(true));

    // Mint a second edition for buyer2, list #1 at Curve + 3 MINE and #2 at Fixed 250 MINE,
    // then verify /v1/art/releases/1/listings and /tokens reflect both and auto-track curve!
    let mint2_tx = sim.sign(vec![(
        &buyer_sk,
        Call::Kernel(TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 200 * MINE,
        }),
    )]);
    let _ = sim.block(200, mint2_tx);
    let _ = sim.block(200, Vec::new()); // reveal #2

    let list_txs = sim.sign(vec![
        (
            &buyer_sk,
            Call::Kernel(TxBody::ArtListCurvePlus {
                release: 1,
                serial: 1,
                premium: 3 * MINE,
            }),
        ),
        (
            &buyer_sk,
            Call::Kernel(TxBody::ArtList {
                release: 1,
                serial: 2,
                ask: 250 * MINE,
            }),
        ),
    ]);
    let outcome_list = sim.block(200, list_txs);
    let blk_list = sim.last.clone().expect("list block");
    let cert_list = certify(&sigs, 3, &blk_list);
    hub.publish(Published {
        block: Arc::new(blk_list.clone()),
        digest: blk_list.digest(),
        certificate: Some(cert_list),
        chain: Arc::new(sim.chain.clone()),
        outcome: Arc::new(outcome_list),
    });

    let rel_ref = sim.chain.kernel.art_releases.get(&1).expect("rel 1");
    let expected_bid = mine_kernel::art::current_curve_sell_bid(rel_ref).expect("curve bid");

    let (st_listings, body_listings) = http_get(addr, "/v1/art/releases/1/listings");
    assert_eq!(st_listings, 200);
    let listings_json = Json::parse(&body_listings).expect("valid listings json");
    assert_eq!(
        listings_json.get("curveBid").and_then(Json::as_str),
        Some(expected_bid.to_string().as_str())
    );
    let listings_arr = listings_json
        .get("listings")
        .and_then(Json::as_arr)
        .expect("listings array");
    assert_eq!(listings_arr.len(), 2);
    let l1 = listings_arr
        .iter()
        .find(|x| x.get("serial").and_then(Json::as_int) == Some(1))
        .expect("serial 1 listed");
    assert_eq!(
        l1.get("pricingMode").and_then(Json::as_str),
        Some("curve_plus")
    );
    assert_eq!(
        l1.get("curvePremium").and_then(Json::as_str),
        Some((3 * MINE).to_string().as_str())
    );
    assert_eq!(
        l1.get("effectivePrice").and_then(Json::as_str),
        Some((expected_bid + 3 * MINE).to_string().as_str())
    );
    let l2 = listings_arr
        .iter()
        .find(|x| x.get("serial").and_then(Json::as_int) == Some(2))
        .expect("serial 2 listed");
    assert_eq!(l2.get("pricingMode").and_then(Json::as_str), Some("fixed"));
    assert_eq!(
        l2.get("effectivePrice").and_then(Json::as_str),
        Some((250 * MINE).to_string().as_str())
    );

    let owner_acc = sim
        .chain
        .kernel
        .art_tokens
        .get(&(1, 1))
        .expect("token 1")
        .owner;
    let owner_hex = mine_core::hex(&owner_acc.0);
    let (st_tokens, body_tokens) =
        http_get(addr, &format!("/v1/art/releases/1/tokens?owner={owner_hex}"));
    assert_eq!(st_tokens, 200);
    let tokens_json = Json::parse(&body_tokens).expect("valid tokens json");
    assert_eq!(
        tokens_json
            .get("tokens")
            .and_then(Json::as_arr)
            .map(|a| a.len()),
        Some(2)
    );

    // Optional full headless-Chromium byte-identical render-from-chain proof against this live Sim gateway.
    if std::env::var("ART_RUN_VERIFY_RENDER_FROM_CHAIN").as_deref() == Ok("1") {
        let verify_script = repo_root.join("tools/art/verify-render-from-chain.mjs");
        let node_url = format!("http://{addr}");
        let res = Command::new("node")
            .arg(&verify_script)
            .args(["--node", &node_url])
            .status()
            .expect("spawn verify-render-from-chain.mjs");
        assert!(
            res.success(),
            "verify-render-from-chain.mjs failed against local Sim gateway at {node_url}"
        );
    }
}

#[test]
fn ndf_perp_admits_from_genesis_and_gateway_reports_a_signed_fill() {
    use mine_kernel::{
        perp::{PerpCall, PerpUserCall},
        underlier::FillSide,
        ProductId, RuleAccount, PERP_BUSINESS_ID,
    };
    use mine_node::{
        codec::Writer,
        exec::{encode_chain_input, markets::launch_ndf_perp},
    };

    let product = ProductId(1);
    let input = launch_ndf_perp();
    let mut wire = Writer::default();
    encode_chain_input(&mut wire, &input);
    let wire = mine_core::hex(&wire.0);
    assert!(MarketLaunch::from_hex(&format!("{wire}\n{wire}")).is_err());
    let ChainInput::Perp { mut call } = input else {
        unreachable!("the fixture is a PERP admission");
    };
    let PerpCall::AdmitListing { manifest, .. } = call.as_mut() else {
        unreachable!("the fixture is a listing");
    };
    manifest.max_leverage = 3;
    let mut high_leverage = Writer::default();
    encode_chain_input(&mut high_leverage, &ChainInput::Perp { call });
    assert!(MarketLaunch::from_hex(&mine_core::hex(&high_leverage.0))
        .expect_err("3× cannot launch")
        .contains("leverage"));

    let mut loc = local();
    loc.players = 1;
    let mut genesis = loc.genesis();
    MarketLaunch::from_hex("d493-mine-usdc-perp")
        .expect("valid launch file")
        .append_to(&mut genesis.bootstrap);
    let mut sim = Sim::on(loc, genesis.build().expect("market genesis"));
    assert!(
        sim.chain
            .kernel
            .params
            .forward
            .cap_gross_payout_at_twice_margin
    );
    assert_eq!(
        sim.chain.kernel.biz_pools[&PERP_BUSINESS_ID].backing,
        0
    );
    assert_eq!(
        sim.chain.kernel.rule_balance(RuleAccount::MarketMaker),
        5_000_000 * MINE
    );
    assert_eq!(sim.chain.kernel.rule_balance(RuleAccount::Liquidity), 0);
    assert_eq!(
        sim.chain.kernel.rule_balance(RuleAccount::GraduationTreasury),
        80_000_000 * MINE
    );

    let live_chain = sim.chain.clone();
    let trader = sim.local.player_key(0);
    let listing = &sim.chain.kernel.perp_markets[&product];
    assert_eq!(listing.record.admitted_leverage, 2);
    assert_eq!(listing.record.liquidation_buffer_bps, 4_800);
    let mark = listing.last_mark.expect("opening PERP mark").price;
    let expected = mark + mine_kernel::num::part(mark, listing.manifest.entry_bps);
    let txs = sim.sign(vec![(
        &trader,
        Call::Kernel(TxBody::Perp {
            call: PerpUserCall::Open {
                market: product,
                side: FillSide::Long,
                margin: 50 * MINE,
                leverage: 2,
                expect: Some(expected),
            },
        }),
    )]);
    let submit_hub = Hub::new(live_chain.clone());
    sim.block(200, vec![submit(&submit_hub, &txs[0])]);
    let second = sim.sign(vec![(
        &trader,
        Call::Kernel(TxBody::Perp {
            call: PerpUserCall::Open {
                market: product,
                side: FillSide::Short,
                margin: 50 * MINE,
                leverage: 2,
                expect: None,
            },
        }),
    )]);
    let refused = sim.block(400, second);
    assert_eq!(refused.receipts[0].why, "kernel/PerpTerms");
    assert_eq!(sim.chain.kernel.perp_markets[&product].positions, 1);

    for (chain, positions) in [(live_chain, 0), (sim.chain, 1)] {
        let hub = Hub::new(chain);
        let mut quotas = Quotas::new(Instant::now());
        let read = hub
            .answer(
                &Json::obj([("t", Json::from("perpHouse"))]),
                &Mutex::new(Subscription::default()),
                &mut quotas,
                Instant::now(),
            )
            .expect("gateway PERP read");
        let markets = read.get("markets").and_then(Json::as_arr).expect("markets");
        assert_eq!(markets.len(), 1);
        let market = &markets[0];
        assert_eq!(market.get("state").and_then(Json::as_str), Some("Active"));
        assert_eq!(
            market.get("positions").and_then(Json::as_int),
            Some(positions)
        );
        assert!(market
            .get("lastMark")
            .and_then(|m| m.get("price"))
            .is_some());
    }
}

#[test]
fn meme_opens_at_genesis_and_settles_signed_trades() {
    use mine_kernel::{meme_curve::Curve, Side};

    let mut loc = local();
    loc.players = 1;
    let mut genesis = loc.genesis();
    let plain_id = genesis.chain_id();
    MarketLaunch::from_hex("d495-meme")
        .expect("MEME launch call")
        .append_to(&mut genesis.bootstrap);
    assert_ne!(genesis.chain_id(), plain_id);
    let chain = genesis.build().expect("MEME genesis");
    let mut sim = Sim::on(loc, chain.clone());
    let player = sim.local.player_key(0);

    assert_eq!(sim.chain.kernel.meme_markets[&()].curve, Curve::default());
    let hub = Hub::new(chain.clone());
    let quote = hub
        .answer(
            &Json::obj([
                ("t", Json::from("memeCurve")),
                ("side", Json::from("buy")),
                ("amount", Json::from((100 * MINE).to_string())),
            ]),
            &Mutex::new(Subscription::default()),
            &mut Quotas::new(Instant::now()),
            Instant::now(),
        )
        .expect("an opening quote before real MINE is paid in");
    let minimum = quote
        .get("out")
        .and_then(Json::as_str)
        .and_then(|out| out.parse::<u128>().ok())
        .expect("a fillable quote");
    assert!(minimum > MINE);
    let buy = sim.sign(vec![(
        &player,
        Call::Kernel(TxBody::MemeSwap {
            side: Side::Buy,
            amount: 100 * MINE,
            min_out: minimum,
        }),
    )]);
    let player_id = AccountId(buy[0].signer);
    sim.block(200, vec![submit(&hub, &buy[0])]);

    let position = sim.chain.kernel.meme_holders[&player_id];
    let market = sim.chain.kernel.meme_markets[&()];
    assert_eq!(market.curve.meme_supply, position);
    assert!(market.curve.mine_reserve > 0);
    let meme_pool = sim
        .chain
        .kernel
        .ve_pools
        .get(&mine_kernel::StakeToken::Meme)
        .copied()
        .unwrap_or_default();
    let mine_pool = sim
        .chain
        .kernel
        .ve_pools
        .get(&mine_kernel::StakeToken::Mine)
        .copied()
        .unwrap_or_default();
    assert_eq!(market.product_fees, 0);
    assert_eq!(market.mine_fees, 0);
    let grad_escrow = sim
        .chain
        .kernel
        .drop_graduations
        .get(&mine_kernel::SpotAsset::MEME)
        .map_or(0, |g| g.grad_escrow_mine);
    let meme_fees = meme_pool.pending_fees + meme_pool.stream_reservoir;
    let mine_fees = mine_pool.pending_fees + mine_pool.stream_reservoir;
    assert!(meme_fees > 0 && mine_fees > 0);
    assert!((meme_fees + grad_escrow).abs_diff(mine_fees) <= 1);
    assert_eq!(sim.chain.kernel.supply.burned, chain.kernel.supply.burned);
    let read = Hub::new(sim.chain.clone())
        .answer(
            &Json::obj([
                ("t", Json::from("memeCurve")),
                ("address", Json::from(mine_core::hex(&player_id.0))),
            ]),
            &Mutex::new(Subscription::default()),
            &mut Quotas::new(Instant::now()),
            Instant::now(),
        )
        .expect("MEME gateway read");
    assert_eq!(
        read.get("mineReserve").and_then(Json::as_str),
        Some(market.curve.mine_reserve.to_string().as_str())
    );
    assert_eq!(
        read.get("latest")
            .and_then(|l| l.get("side"))
            .and_then(Json::as_str),
        Some("buy")
    );

    let sell = sim.sign(vec![(
        &player,
        Call::Kernel(TxBody::MemeSwap {
            side: Side::Sell,
            amount: position,
            min_out: MINE,
        }),
    )]);
    sim.block(200, sell);
    assert_eq!(sim.chain.kernel.meme_markets[&()].curve.meme_supply, 0);
    assert!(!sim.chain.kernel.meme_holders.contains_key(&player_id));
    mine_kernel::invariants::check_state(&sim.chain.kernel).expect("MEME preserves MINE supply");
    let restored = chain
        .restore(&sim.chain.state_bytes())
        .expect("restore MEME market");
    assert_eq!(restored.rebuilt_root(), sim.chain.rebuilt_root());
}

#[test]
#[ignore = "requires the private four-validator network from ops/chain/market-rehearsal.sh"]
fn market_genesis_scratch_fills() {
    use mine_gateway::agent::{Agent, Conn};
    use mine_kernel::{perp::PerpUserCall, underlier::FillSide, ProductId, Side};
    use std::{thread, time::Duration};

    let mut loc = local();
    loc.base_port = std::env::var("MARKET_SCRATCH_PORT")
        .unwrap()
        .parse()
        .unwrap();
    loc.start_ms = std::env::var("MARKET_SCRATCH_START")
        .unwrap()
        .parse()
        .unwrap();
    if let Ok(path) = std::env::var("MARKET_SCRATCH_MARKETS") {
        let text = std::fs::read_to_string(&path).expect("read MARKET_SCRATCH_MARKETS");
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        mine_node::local::set_markets(lines).expect("valid scratch markets file");
    }
    let genesis = loc.genesis();
    let gateways: Vec<_> = (0..loc.validators)
        .map(|index| loc.gateway_addr(index))
        .collect();
    let mut read = Conn::open(&gateways, 0);
    let mut ask = |kind, fields: Vec<(&str, Json)>| {
        let mut request = vec![("t", Json::from(kind))];
        request.extend(fields);
        assert!(read.send(Json::obj(request)));
        read.until(kind).expect("scratch gateway replies")
    };
    let start = Instant::now();
    loop {
        let desc = ask("describe", vec![]);
        if desc.get("height").and_then(Json::as_int).unwrap_or(0) >= 3 {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(90),
            "scratch chain stalled"
        );
        thread::sleep(Duration::from_millis(250));
    }
    let forward = ask("forwardHouse", vec![]);
    assert!(
        forward
            .get("poolIn")
            .and_then(Json::as_str)
            .and_then(|s| s.parse::<u128>().ok())
            .unwrap_or(0)
            > 0
    );
    let perp = ask("perpHouse", vec![]);
    let market = &perp.get("markets").and_then(Json::as_arr).unwrap()[0];
    let mark = market
        .get("lastMark")
        .and_then(|m| m.get("price"))
        .and_then(Json::as_str)
        .unwrap()
        .parse::<u128>()
        .unwrap();
    assert_eq!(market.get("maxLeverage").and_then(Json::as_int), Some(2));
    let art = ask("artReleaseScript", vec![("releaseId", Json::Int(1))]);
    assert_eq!(art.get("sealed"), Some(&Json::Bool(true)));
    let meme = ask(
        "memeCurve",
        vec![
            ("side", Json::from("buy")),
            ("amount", Json::from((100 * MINE).to_string())),
        ],
    );
    assert_eq!(meme.get("mineReserve").and_then(Json::as_str), Some("0"));
    let meme_min = meme
        .get("out")
        .and_then(Json::as_str)
        .unwrap()
        .parse::<u128>()
        .unwrap()
        * 99
        / 100;
    assert!(meme_min > MINE);

    let mut player = Agent::new(&genesis, gateways, 0, loc.player_key(0), true);
    let fill = Instant::now();
    assert!(player.kernel(TxBody::FwdOpen {
        side: Side::Buy,
        mine: 10 * MINE,
        least: 1
    }));
    println!("Forward filled in {:.2}s", fill.elapsed().as_secs_f64());

    let fill = Instant::now();
    assert!(player.kernel(TxBody::Perp {
        call: PerpUserCall::Open {
            market: ProductId(1),
            side: FillSide::Long,
            margin: 50 * MINE,
            leverage: 2,
            expect: Some(mark + mine_kernel::num::part(mark, 45)),
        }
    }));
    println!("Perpetual filled in {:.2}s", fill.elapsed().as_secs_f64());

    let fill = Instant::now();
    assert!(player.kernel(TxBody::MemeSwap {
        side: Side::Buy,
        amount: 100 * MINE,
        min_out: meme_min
    }));
    let curve = ask(
        "memeCurve",
        vec![("address", Json::from(mine_core::hex(&player.address)))],
    );
    assert_ne!(curve.get("mineReserve").and_then(Json::as_str), Some("0"));
    assert_eq!(
        curve
            .get("latest")
            .and_then(|v| v.get("side"))
            .and_then(Json::as_str),
        Some("buy")
    );
    println!("MEME filled in {:.2}s", fill.elapsed().as_secs_f64());

    let fill = Instant::now();
    assert!(player.kernel(TxBody::ArtMint {
        release: 1,
        count: 1,
        max_cost: 200 * MINE
    }));
    let art = ask(
        "artToken",
        vec![("releaseId", Json::Int(1)), ("serial", Json::Int(1))],
    );
    assert_eq!(
        art.get("owner").and_then(Json::as_str),
        Some(mine_core::hex(&player.address).as_str())
    );
    println!("ART minted in {:.2}s", fill.elapsed().as_secs_f64());
    assert!(start.elapsed() < Duration::from_secs(600));
}
