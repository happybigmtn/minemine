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
use commonware_utils::non_empty;
use mine_core::{parse_hex, Json};
use mine_gateway::{
    hub::{Hub, Quotas, Subscription},
    light::Light,
    ws::WebLimits,
};
use mine_kernel::art::{
    art_pool_manifest, ArtAdmin, ArtDependencySpec, ArtReleaseScriptSpec, ArtReleaseSpec,
    ART_BUNDLE_FORMAT_RSARTB01, ART_BUSINESS_ID, ART_COMPRESSION_NONE, CURVE_RATIONAL_SIGMOID,
    DEFAULT_ARTIST_BURN_BPS, DEFAULT_ARTIST_MINT_BPS, DEFAULT_ARTIST_SECONDARY_BPS,
    DEFAULT_BURN_FEE_BPS, DEFAULT_MINT_FEE_BPS, DEFAULT_SECONDARY_FEE_BPS, MAX_ART_CHUNK_BYTES,
    RELEASE1_MAX_ACTIVE, RELEASE1_MAX_MINTS, SIGMOID_HILL_N, SIGMOID_MIDPOINT_RELEASE1,
};
use mine_kernel::art_hash::{blake3_256, rsartb01_manifest_hashes, sha256, RSARTB01_MAGIC};
use mine_kernel::biz::{GatesEvidence, PoolAdmin};
use mine_kernel::{AccountId, ChainInput, Item, Refusal, TxBody, MINE};
use mine_node::{
    app::{Published, Sink},
    codec::Reader,
    exec::{
        art_dependency_key, art_release_key, art_release_script_chunk_key, art_release_script_key,
        art_token_key, decode_chain_input,
    },
    local::Local,
    sim::Sim,
    types::{Block, Call, Digest, Scheme, CONSENSUS_NAMESPACE},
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
        players: 8,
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
    let (output, shares) = local.deal();
    shares
        .into_iter()
        .map(|(_, share)| {
            Scheme::signer(
                CONSENSUS_NAMESPACE,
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
    let mut admin_items = vec![
        Item::Chain(ChainInput::PoolAdmin {
            business: ART_BUSINESS_ID,
            call: Box::new(PoolAdmin::Propose {
                manifest: {
                    let mut m = art_pool_manifest(artist);
                    m.distribution_rule.min_sharing = 1;
                    m
                },
            }),
        }),
        Item::Chain(ChainInput::PoolAdmin {
            business: ART_BUSINESS_ID,
            call: Box::new(PoolAdmin::Qualify {
                gates: GatesEvidence {
                    solvency: [1; 32],
                    product_risk: [2; 32],
                    authority: [3; 32],
                },
            }),
        }),
        Item::Chain(ChainInput::PoolAdmin {
            business: ART_BUSINESS_ID,
            call: Box::new(PoolAdmin::Activate),
        }),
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
fn art_release1_admit_script_wire_decodes_and_executes_on_local_sim_chain() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script_path = repo_root.join("ops/art/release1-admit.sh");
    if !script_path.exists() {
        return;
    }

    // 1. Verify both compression modes emitted by ops/art/release1-admit.sh decode cleanly
    //    through `mine_node::exec::decode_chain_input` with zero trailing bytes.
    let mut primary_inputs: Vec<ChainInput> = Vec::new();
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
        assert!(seq.len() >= 4, "expected admit + register + >=1 chunk + seal");
        let code_b3 = parsed
            .get("hashes")
            .and_then(|h| h.get("codeHashBlake3"))
            .and_then(Json::as_str)
            .expect("codeHashBlake3")
            .to_owned();
        let mut decoded = Vec::with_capacity(seq.len());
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
            let ci = decode_chain_input(&mut reader).expect("decode ChainInput::ArtAdmin");
            assert!(reader.done(), "zero trailing bytes after ChainInput decode");
            decoded.push(ci);
        }
        if compression == "none" {
            primary_inputs = decoded;
            expected_code_b3 = code_b3;
        }
    }

    // 2. Execute the decoded v2.2 sequence on a fresh local Sim chain, seal permanently,
    //    and prove SealReleaseScript is strictly one-way (re-seal and post-seal upload refused).
    let loc = local();
    let sigs = signers(&loc);
    let mut light = Light::new(&loc.genesis()).expect("light client genesis");
    let mut sim = Sim::new(loc);
    let artist = AccountId([9; 32]);

    let mut admin_items = vec![
        Item::Chain(ChainInput::PoolAdmin {
            business: ART_BUSINESS_ID,
            call: Box::new(PoolAdmin::Propose {
                manifest: {
                    let mut m = art_pool_manifest(artist);
                    m.distribution_rule.min_sharing = 1;
                    m
                },
            }),
        }),
        Item::Chain(ChainInput::PoolAdmin {
            business: ART_BUSINESS_ID,
            call: Box::new(PoolAdmin::Qualify {
                gates: GatesEvidence {
                    solvency: [1; 32],
                    product_risk: [2; 32],
                    authority: [3; 32],
                },
            }),
        }),
        Item::Chain(ChainInput::PoolAdmin {
            business: ART_BUSINESS_ID,
            call: Box::new(PoolAdmin::Activate),
        }),
    ];
    admin_items.extend(primary_inputs.into_iter().map(Item::Chain));

    let (next_k, fx) = mine_kernel::apply(
        &sim.chain.kernel,
        &mine_kernel::BlockInputs {
            height: sim.chain.kernel.height + 1,
            time_ms: sim.chain.kernel.time_ms,
            beacon: None,
            seed: [0x22; 32],
            items: admin_items,
        },
    );
    assert!(
        !fx.iter()
            .any(|e| matches!(e, mine_kernel::Effect::Refused { .. })),
        "v2.2 release1-admit.sh sequence must apply with zero refusals: {fx:?}"
    );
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
        &next_k,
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

    // 3. Restore into Sim, mint edition #1, advance 1 block for AUD-03 delayed-beacon reveal,
    //    certify, and serve over local HTTP gateway.
    let mut genesis_chain = sim.chain.clone();
    genesis_chain.kernel = next_k;
    genesis_chain.kernel.height = genesis_chain.head.height;
    let state_bytes = genesis_chain.state_bytes();
    sim.chain = sim
        .chain
        .restore(&state_bytes)
        .expect("restore chain with sealed v2.2 script");

    let buyer_sk = sim.local.player_key(0);
    let mint_tx = sim.sign(vec![(
        &buyer_sk,
        Call::Kernel(TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 200 * MINE,
        }),
    )]);
    let _ = sim.block(200, mint_tx);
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
    assert!(tok1.revealed, "edition #1 must reveal after reveal_delay_blocks");
    assert_ne!(tok1.seed, [0u8; 32], "revealed AUD-03 seed must be non-zero");

    let hub = Hub::new(sim.chain.clone());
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
    assert_eq!(script_json.get("sealed").and_then(Json::as_bool), Some(true));

    let (st_tok, body_tok) = http_get(addr, "/v1/art/releases/1/tokens/1");
    assert_eq!(st_tok, 200);
    let tok_json = Json::parse(&body_tok).expect("valid token json");
    assert_eq!(tok_json.get("revealed").and_then(Json::as_bool), Some(true));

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
