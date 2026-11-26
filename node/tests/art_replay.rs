//! `kcodec` `ka` round-trips, `art-phase0-ledger` canonical 186B/148B leaf byte compatibility,
//! and snapshot/restart/replay state-root identity for curated ART releases and tokens.

use mine_kernel::art::{
    art_pool_manifest, derive_beacon_entropy, derive_token_seed, ArtAdmin, ArtDependencySpec,
    ArtRelease, ArtReleaseScriptSpec, ArtReleaseSpec, ArtToken, ART_BUNDLE_FORMAT_RSARTB01,
    ART_BUSINESS_ID, ART_COMPRESSION_GZIP, ART_COMPRESSION_NONE, CURVE_RATIONAL_SIGMOID,
    DEFAULT_ARTIST_BURN_BPS, DEFAULT_ARTIST_MINT_BPS, DEFAULT_ARTIST_SECONDARY_BPS,
    DEFAULT_BURN_FEE_BPS, DEFAULT_MINT_FEE_BPS, DEFAULT_SECONDARY_FEE_BPS, RELEASE1_MAX_ACTIVE,
    RELEASE1_MAX_MINTS, SIGMOID_HILL_N, SIGMOID_MIDPOINT_RELEASE1,
};
use mine_kernel::art_hash::{blake3_256, rsartb01_manifest_hashes, sha256, RSARTB01_MAGIC};
use mine_kernel::biz::{GatesEvidence, PoolAdmin};
use mine_kernel::{AccountId, Beacon, ChainInput, RuleAccount, State, TxBody, MINE};
use mine_node::codec::{Reader, Writer};
use mine_node::exec::{
    art_dependency_chunk_key, art_dependency_key, art_release_key, art_release_script_chunk_key,
    art_release_script_key, art_token_key,
};
use mine_node::kcodec;
use mine_node::kstate::KernelBytes;
use mine_node::local::Local;

fn id(n: u8) -> AccountId {
    AccountId([n; 32])
}

const GATES: GatesEvidence = GatesEvidence {
    solvency: [1; 32],
    product_risk: [2; 32],
    authority: [3; 32],
};

fn sample_release() -> ArtRelease {
    ArtRelease {
        release_id: 1,
        artist: id(9),
        code_hash: [0xAB; 32],
        curve_kind: CURVE_RATIONAL_SIGMOID,
        p0: 100,
        p_cap: 1_120,
        param_a: SIGMOID_MIDPOINT_RELEASE1,
        param_b: SIGMOID_HILL_N,
        max_active: RELEASE1_MAX_ACTIVE,
        max_mints: RELEASE1_MAX_MINTS,
        active_supply: 12,
        next_serial: 15,
        reserve: 1_201,
        mint_fee_bps: DEFAULT_MINT_FEE_BPS,
        burn_fee_bps: DEFAULT_BURN_FEE_BPS,
        artist_mint_bps: DEFAULT_ARTIST_MINT_BPS,
        artist_burn_bps: DEFAULT_ARTIST_BURN_BPS,
        secondary_fee_bps: DEFAULT_SECONDARY_FEE_BPS,
        artist_secondary_bps: DEFAULT_ARTIST_SECONDARY_BPS,
        open_height: 0,
        paused: false,
        reveal_delay_blocks: 300,
        surplus_pool: 0,
        surplus_index_scaled: 0,
    }
}

fn sample_token() -> ArtToken {
    ArtToken {
        release_id: 1,
        serial: 7,
        owner: id(1),
        seed: [0xCD; 32],
        mint_height: 10,
        mint_price: 100,
        burned: false,
        burn_height: 0,
        burn_payout: 0,
        listed: true,
        ask_mode: mine_kernel::art::ASK_MODE_FIXED,
        ask_price: 450,
        ask_height: 15,
        ask_fee_bps: 500,
        revealed: true,
        reveal_height: 310,
        mint_surplus_index_scaled: 0,
    }
}

/// Exact canonical 194-byte `ArtRelease` leaf layout (186B core + 8B `reveal_delay_blocks`).
fn phase0_encode_release_leaf(rel: &ArtRelease) -> Vec<u8> {
    let mut buf = Vec::with_capacity(194);
    buf.extend_from_slice(&rel.release_id.to_be_bytes());
    buf.extend_from_slice(&rel.artist.0);
    buf.extend_from_slice(&rel.code_hash);
    buf.push(rel.curve_kind);
    buf.extend_from_slice(&rel.p0.to_be_bytes());
    buf.extend_from_slice(&rel.p_cap.to_be_bytes());
    buf.extend_from_slice(&rel.param_a.to_be_bytes());
    buf.extend_from_slice(&rel.param_b.to_be_bytes());
    buf.extend_from_slice(&rel.max_active.to_be_bytes());
    buf.extend_from_slice(&rel.max_mints.to_be_bytes());
    buf.extend_from_slice(&rel.active_supply.to_be_bytes());
    buf.extend_from_slice(&rel.next_serial.to_be_bytes());
    buf.extend_from_slice(&rel.reserve.to_be_bytes());
    buf.extend_from_slice(&rel.mint_fee_bps.to_be_bytes());
    buf.extend_from_slice(&rel.burn_fee_bps.to_be_bytes());
    buf.extend_from_slice(&rel.artist_mint_bps.to_be_bytes());
    buf.extend_from_slice(&rel.artist_burn_bps.to_be_bytes());
    buf.extend_from_slice(&rel.secondary_fee_bps.to_be_bytes());
    buf.extend_from_slice(&rel.artist_secondary_bps.to_be_bytes());
    buf.extend_from_slice(&rel.open_height.to_be_bytes());
    buf.push(u8::from(rel.paused));
    buf.extend_from_slice(&rel.reveal_delay_blocks.to_be_bytes());
    buf
}

/// Exact canonical 158-byte `ArtToken` leaf layout (148B core + 1B `revealed` + 8B `reveal_height` + 1B `ask_mode`).
fn phase0_encode_token_leaf(tok: &ArtToken) -> Vec<u8> {
    let mut buf = Vec::with_capacity(158);
    buf.extend_from_slice(&tok.release_id.to_be_bytes());
    buf.extend_from_slice(&tok.serial.to_be_bytes());
    buf.extend_from_slice(&tok.owner.0);
    buf.extend_from_slice(&tok.seed);
    buf.extend_from_slice(&tok.mint_height.to_be_bytes());
    buf.extend_from_slice(&tok.mint_price.to_be_bytes());
    buf.push(u8::from(tok.burned));
    buf.extend_from_slice(&tok.burn_height.to_be_bytes());
    buf.extend_from_slice(&tok.burn_payout.to_be_bytes());
    buf.push(u8::from(tok.listed));
    buf.extend_from_slice(&tok.ask_price.to_be_bytes());
    buf.extend_from_slice(&tok.ask_height.to_be_bytes());
    buf.extend_from_slice(&tok.ask_fee_bps.to_be_bytes());
    buf.push(u8::from(tok.revealed));
    buf.extend_from_slice(&tok.reveal_height.to_be_bytes());
    buf.push(tok.ask_mode);
    buf
}

#[test]
fn kcodec_ka_leaves_match_art_phase0_ledger_byte_for_byte_and_round_trip() {
    let rel = sample_release();
    let tok = sample_token();

    // Key format matches services/art-ledger/src/leaves.rs (`ka\x01<rel>` and `ka\x02<rel><ser>`).
    assert_eq!(art_release_key(1), b"ka\x01\x00\x00\x00\x01");
    assert_eq!(
        art_token_key(1, 7),
        b"ka\x02\x00\x00\x00\x01\x00\x00\x00\x07"
    );

    // Value bytes match canonical 194B / 158B encoding identically.
    let rel_bytes = kcodec::art_release(&rel);
    assert_eq!(rel_bytes.len(), 194);
    assert_eq!(rel_bytes, phase0_encode_release_leaf(&rel));
    assert_eq!(kcodec::read_art_release(&rel_bytes), Some(rel));
    assert!(kcodec::read_art_release(&rel_bytes[..193]).is_none());

    let tok_bytes = kcodec::art_token(&tok);
    assert_eq!(tok_bytes.len(), 158);
    assert_eq!(tok_bytes, phase0_encode_token_leaf(&tok));
    assert_eq!(kcodec::read_art_token(&tok_bytes), Some(tok));
    assert_eq!(kcodec::read_art_token(&tok_bytes[..157]), Some(tok));
    assert!(kcodec::read_art_token(&tok_bytes[..156]).is_none());

    // Round-trip every Art TxBody variant and ArtAdmin variant through kcodec.
    let bodies = [
        TxBody::ArtMint {
            release: 1,
            count: 3,
            max_cost: 500 * MINE,
        },
        TxBody::ArtBurn {
            release: 1,
            serial: 2,
            min_proceeds: 90 * MINE,
        },
        TxBody::ArtTransfer {
            release: 1,
            serial: 2,
            to: id(2),
        },
        TxBody::ArtList {
            release: 1,
            serial: 2,
            ask: 350 * MINE,
        },
        TxBody::ArtListCurvePlus {
            release: 1,
            serial: 2,
            premium: 3 * MINE,
        },
        TxBody::ArtUnlist {
            release: 1,
            serial: 2,
        },
        TxBody::ArtBuy {
            release: 1,
            serial: 2,
            max_price: 400 * MINE,
        },
        TxBody::ArtReveal {
            release: 1,
            serial: 2,
        },
    ];
    for body in &bodies {
        let mut w = Writer::default();
        kcodec::tx_body(&mut w, body);
        let mut r = Reader::new(&w.0);
        assert_eq!(kcodec::read_tx_body(&mut r).as_ref(), Some(body));
        assert!(r.done());
    }

    let admins = [
        ArtAdmin::AdmitRelease {
            spec: Box::new(ArtReleaseSpec {
                release_id: 1,
                artist: id(9),
                code_hash: [0xAB; 32],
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
                reveal_delay_blocks: 300,
            }),
        },
        ArtAdmin::SetReleasePaused {
            release_id: 1,
            paused: true,
        },
        ArtAdmin::RegisterDependency {
            dep: Box::new(ArtDependencySpec {
                dep_id: 1,
                name_version: b"p5@1.9.0".to_vec(),
                compression: ART_COMPRESSION_GZIP,
                chunk_count: 1,
                stored_bytes: 16,
                uncompressed_bytes: 64,
                stored_blake3: [0x11; 32],
                stored_sha256: [0x22; 32],
                uncompressed_blake3: [0x33; 32],
                uncompressed_sha256: [0x44; 32],
            }),
        },
        ArtAdmin::UploadDependencyChunk {
            dep_id: 1,
            chunk_index: 0,
            data: vec![1, 2, 3, 4],
        },
        ArtAdmin::SealDependency { dep_id: 1 },
        ArtAdmin::RegisterReleaseScript {
            script: Box::new(ArtReleaseScriptSpec {
                release_id: 1,
                bundle_format: ART_BUNDLE_FORMAT_RSARTB01,
                compression: ART_COMPRESSION_NONE,
                entry_point: b"viewer.html".to_vec(),
                trait_schema: b"{\"profile\":\"barelyHuman10\"}".to_vec(),
                dependency_ids: vec![1],
                chunk_count: 2,
                stored_bytes: 32,
                uncompressed_bytes: 32,
                stored_blake3: [0x55; 32],
                stored_sha256: [0x66; 32],
                uncompressed_blake3: [0x55; 32],
                uncompressed_sha256: [0x66; 32],
                code_hash_blake3: [0xAB; 32],
                code_hash_sha256: [0x77; 32],
            }),
        },
        ArtAdmin::UploadReleaseScriptChunk {
            release_id: 1,
            chunk_index: 0,
            data: vec![9, 8, 7, 6],
        },
        ArtAdmin::SealReleaseScript { release_id: 1 },
    ];
    for call in &admins {
        let mut w = Writer::default();
        kcodec::art_admin(&mut w, call);
        let mut r = Reader::new(&w.0);
        assert_eq!(kcodec::read_art_admin(&mut r).as_ref(), Some(call));
        assert!(r.done());
    }
}

#[test]
fn restart_snapshot_and_phase0_replay_produce_identical_state_root() {
    // Build a deterministic sequence of ART blocks matching a Phase 0 ledger scenario:
    // AdmitRelease -> Mint(u1, 2) -> Mint(u2, 1) -> List(#1, 300) -> Buy(#1, u3) -> Burn(#3, u2)
    // -> Close Day 0 -> Close Day 1 -> ClaimPool(u1) -> PayArtistPayable(artist).
    let local = Local {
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
    };
    let mut chain = local.chain();
    let mut params = chain.kernel.params.clone();
    params.art_burn_lockout_days = 0;
    chain.kernel.params.art_burn_lockout_days = 0;
    let mut k = State::genesis(params.clone()).unwrap();
    let artist = AccountId([9; 32]);
    let u1 = AccountId([1; 32]);
    let u2 = AccountId([2; 32]);
    let u3 = AccountId([3; 32]);

    // Use existing MINE so the replay fixture does not skip the mining and vesting rules.
    let funded = [artist, u1, u2, u3];
    let each = 5_000 * MINE;
    k.rule[RuleAccount::MarketReserve.index()] -= funded.len() as u128 * each;
    for acc in funded {
        k.accounts.insert(
            acc,
            mine_kernel::Account {
                mine: each,
                ..mine_kernel::Account::default()
            },
        );
        k.born.insert((0, acc));
    }
    // Mining that much vests the investors' and team's lockstep share with it (D-304): move it
    // as an epoch would, so that the seeded state keeps the schedule invariant.
    if params.mined_cap > 0 {
        for (total, locked, vested) in [
            (
                params.investors_mine,
                RuleAccount::Investors,
                RuleAccount::InvestorsVested,
            ),
            (params.team_mine, RuleAccount::Team, RuleAccount::TeamVested),
        ] {
            let due = mine_kernel::num::mul_div(total, k.supply.mined, params.mined_cap);
            k.rule[locked.index()] -= due;
            k.rule[vested.index()] += due;
        }
        k.investors_vested_total =
            mine_kernel::num::mul_div(params.investors_mine, k.supply.mined, params.mined_cap);
        k.team_vested_total =
            mine_kernel::num::mul_div(params.team_mine, k.supply.mined, params.mined_cap);
    }

    // Build a valid on-chain RSARTB01 archive and dependency to exercise snapshot/replay of scripts too.
    let dep_bytes = b"/* onchain dep v1 */";
    let dep_b3 = blake3_256(dep_bytes);
    let dep_s2 = sha256(dep_bytes);
    let mut bundle = Vec::new();
    bundle.extend_from_slice(RSARTB01_MAGIC);
    bundle.extend_from_slice(&1u32.to_be_bytes());
    let eng = b"export const renderStill = () => 1;";
    bundle.extend_from_slice(&(9u16).to_be_bytes());
    bundle.extend_from_slice(b"engine.js");
    bundle.extend_from_slice(&(eng.len() as u32).to_be_bytes());
    bundle.extend_from_slice(eng);
    let (code_b3, code_s2) = rsartb01_manifest_hashes(&bundle).expect("valid RSARTB01");
    let bundle_b3 = blake3_256(&bundle);
    let bundle_s2 = sha256(&bundle);

    let mut m = art_pool_manifest(artist);
    m.distribution_rule.min_sharing = 1;
    let blocks: Vec<(u64, [u8; 32], Vec<mine_kernel::Item>)> = vec![
        (
            k.time_ms,
            [1; 32],
            vec![
                mine_kernel::Item::Chain(ChainInput::PoolAdmin {
                    business: ART_BUSINESS_ID,
                    call: Box::new(PoolAdmin::Propose { manifest: m }),
                }),
                mine_kernel::Item::Chain(ChainInput::PoolAdmin {
                    business: ART_BUSINESS_ID,
                    call: Box::new(PoolAdmin::Qualify { gates: GATES }),
                }),
                mine_kernel::Item::Chain(ChainInput::PoolAdmin {
                    business: ART_BUSINESS_ID,
                    call: Box::new(PoolAdmin::Activate),
                }),
                mine_kernel::Item::Chain(ChainInput::ArtAdmin {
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
                mine_kernel::Item::Chain(ChainInput::ArtAdmin {
                    call: ArtAdmin::RegisterDependency {
                        dep: Box::new(ArtDependencySpec {
                            dep_id: 1,
                            name_version: b"dep@1.0.0".to_vec(),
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
                mine_kernel::Item::Chain(ChainInput::ArtAdmin {
                    call: ArtAdmin::UploadDependencyChunk {
                        dep_id: 1,
                        chunk_index: 0,
                        data: dep_bytes.to_vec(),
                    },
                }),
                mine_kernel::Item::Chain(ChainInput::ArtAdmin {
                    call: ArtAdmin::SealDependency { dep_id: 1 },
                }),
                mine_kernel::Item::Chain(ChainInput::ArtAdmin {
                    call: ArtAdmin::RegisterReleaseScript {
                        script: Box::new(ArtReleaseScriptSpec {
                            release_id: 1,
                            bundle_format: ART_BUNDLE_FORMAT_RSARTB01,
                            compression: ART_COMPRESSION_NONE,
                            entry_point: b"engine.js".to_vec(),
                            trait_schema: b"{}".to_vec(),
                            dependency_ids: vec![1],
                            chunk_count: 1,
                            stored_bytes: bundle.len() as u32,
                            uncompressed_bytes: bundle.len() as u32,
                            stored_blake3: bundle_b3,
                            stored_sha256: bundle_s2,
                            uncompressed_blake3: bundle_b3,
                            uncompressed_sha256: bundle_s2,
                            code_hash_blake3: code_b3,
                            code_hash_sha256: code_s2,
                        }),
                    },
                }),
                mine_kernel::Item::Chain(ChainInput::ArtAdmin {
                    call: ArtAdmin::UploadReleaseScriptChunk {
                        release_id: 1,
                        chunk_index: 0,
                        data: bundle.clone(),
                    },
                }),
                mine_kernel::Item::Chain(ChainInput::ArtAdmin {
                    call: ArtAdmin::SealReleaseScript { release_id: 1 },
                }),
            ],
        ),
        (
            k.time_ms,
            [2; 32],
            vec![mine_kernel::Item::Tx(mine_kernel::Tx {
                signer: u1,
                nonce: 0,
                body: TxBody::ArtMint {
                    release: 1,
                    count: 2,
                    max_cost: 500 * MINE,
                },
            })],
        ),
        (
            k.time_ms,
            [3; 32],
            vec![
                mine_kernel::Item::Tx(mine_kernel::Tx {
                    signer: u2,
                    nonce: 0,
                    body: TxBody::ArtMint {
                        release: 1,
                        count: 1,
                        max_cost: 500 * MINE,
                    },
                }),
                mine_kernel::Item::Tx(mine_kernel::Tx {
                    signer: u1,
                    nonce: 1,
                    body: TxBody::ArtList {
                        release: 1,
                        serial: 1,
                        ask: 300 * MINE,
                    },
                }),
            ],
        ),
        (
            k.time_ms,
            [4; 32],
            vec![
                mine_kernel::Item::Tx(mine_kernel::Tx {
                    signer: u3,
                    nonce: 0,
                    body: TxBody::ArtBuy {
                        release: 1,
                        serial: 1,
                        max_price: 350 * MINE,
                    },
                }),
                mine_kernel::Item::Tx(mine_kernel::Tx {
                    signer: u2,
                    nonce: 1,
                    body: TxBody::ArtBurn {
                        release: 1,
                        serial: 3,
                        min_proceeds: 0,
                    },
                }),
            ],
        ),
        (
            k.time_ms + params.day_epochs * params.epoch_ms,
            [5; 32],
            vec![],
        ),
        (
            k.time_ms + 2 * params.day_epochs * params.epoch_ms,
            [6; 32],
            vec![mine_kernel::Item::Tx(mine_kernel::Tx {
                signer: u1,
                nonce: 2,
                body: TxBody::PoolClaim {
                    business: ART_BUSINESS_ID,
                },
            })],
        ),
    ];

    // Path A: Full continuous replay from genesis, landing a chain beacon on block 2.
    let landed_beacon = [0xBE; 32];
    let beacon_for = |height: u64| {
        if height == 2 {
            Some(Beacon {
                epoch: 0,
                value: landed_beacon,
            })
        } else {
            None
        }
    };
    let mut continuous = k.clone();
    for (idx, (time_ms, seed, items)) in blocks.iter().enumerate() {
        let height = (idx + 1) as u64;
        let inputs = mine_kernel::BlockInputs {
            height,
            time_ms: *time_ms,
            beacon: beacon_for(height),
            seed: *seed,
            items: items.clone(),
        };
        let (next, _) = mine_kernel::apply(&continuous, &inputs);
        continuous = next;
    }

    // Path B: Mid-stream snapshot -> serialize via KernelBytes -> restore -> replay remaining blocks.
    let mut split = k.clone();
    for (idx, (time_ms, seed, items)) in blocks[..3].iter().enumerate() {
        let height = (idx + 1) as u64;
        let inputs = mine_kernel::BlockInputs {
            height,
            time_ms: *time_ms,
            beacon: beacon_for(height),
            seed: *seed,
            items: items.clone(),
        };
        let (next, _) = mine_kernel::apply(&split, &inputs);
        split = next;
    }
    let snap = split.to_bytes();
    let mut restored = State::from_bytes(params.clone(), &snap).expect("snapshot restores");
    assert_eq!(restored, split);
    assert_eq!(restored.last_beacon, landed_beacon);
    for (idx, (time_ms, seed, items)) in blocks[3..].iter().enumerate() {
        let height = (idx + 4) as u64;
        let inputs = mine_kernel::BlockInputs {
            height,
            time_ms: *time_ms,
            beacon: beacon_for(height),
            seed: *seed,
            items: items.clone(),
        };
        let (next, _) = mine_kernel::apply(&restored, &inputs);
        restored = next;
    }

    // Verify exact kernel state identity, delayed-reveal beacon-derived token seed (block 3),
    // AND Chain Merkle root identity!
    assert_eq!(restored, continuous);
    assert_eq!(continuous.last_beacon, landed_beacon);
    assert!(continuous.art_tokens[&(1, 1)].revealed);
    assert_eq!(
        continuous.art_tokens[&(1, 1)].seed,
        derive_token_seed(&derive_beacon_entropy(&landed_beacon, &[3; 32]), 1, 1)
    );
    chain.kernel = continuous.clone();
    let root_a = chain.rebuilt_root();
    let bytes_a = chain.state_bytes();
    let restored_chain = chain.restore(&bytes_a).expect("Chain::restore succeeds");
    assert_eq!(restored_chain.kernel, continuous);
    assert_eq!(restored_chain.root(), root_a);
    assert_eq!(restored_chain.rebuilt_root(), root_a);

    // Every `ka` ART leaf in `restored_chain` is directly retrievable & matches 194B/158B bytes!
    let rel_leaf = restored_chain
        .leaf(&art_release_key(1))
        .expect("ka release leaf present");
    assert_eq!(rel_leaf.len(), 194);
    assert_eq!(
        rel_leaf,
        phase0_encode_release_leaf(&continuous.art_releases[&1])
    );
    for serial in 1..=2 {
        let tok_leaf = restored_chain
            .leaf(&art_token_key(1, serial))
            .expect("ka token leaf present");
        assert_eq!(tok_leaf.len(), 158);
        assert_eq!(
            tok_leaf,
            phase0_encode_token_leaf(&continuous.art_tokens[&(1, serial)])
        );
    }
    // Serial 3 was burned: D-505 art_burn_bitmap replaces tombstoned ka\x02 token leaf.
    assert!(restored_chain.leaf(&art_token_key(1, 3)).is_none());
    assert!(mine_kernel::art_is_burned(&restored_chain.kernel, 1, 3));
    // Verify on-chain script, chunk, and dependency leaves survive snapshot/restore identically!
    assert_eq!(
        kcodec::read_art_release_script(
            &restored_chain
                .leaf(&art_release_script_key(1))
                .expect("ka\x04 script leaf present")
        ),
        Some(continuous.art_release_scripts[&1].clone())
    );
    assert_eq!(
        restored_chain
            .leaf(&art_release_script_chunk_key(1, 0))
            .expect("ka\x05 chunk leaf present"),
        bundle
    );
    assert_eq!(
        kcodec::read_art_dependency(
            &restored_chain
                .leaf(&art_dependency_key(1))
                .expect("ka\x06 dep leaf present")
        ),
        Some(continuous.art_dependencies[&1].clone())
    );
    assert_eq!(
        restored_chain
            .leaf(&art_dependency_chunk_key(1, 0))
            .expect("ka\x07 dep chunk leaf present"),
        dep_bytes
    );
    // D-382: Release 1 routed 0 to artist payables and 100% of fees into ART Holder Pool.
    assert_eq!(continuous.biz_pools[&ART_BUSINESS_ID].payables_in, 0);
    assert_eq!(continuous.biz_pools[&ART_BUSINESS_ID].payables_unpaid, 0);
}
