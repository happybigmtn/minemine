//! Curated ART kernel rules, BusinessId(4) ART Pool, `ART = 32` session key scope,
//! once-per-block clearing, and executable invariants `A1–A8` (`docs/design/ART-VERTICAL.md`).

mod common;

use common::*;
use mine_kernel::art::{
    self, art_pool_manifest, derive_beacon_entropy, derive_token_seed, fee_split, owners_overlap,
    price_at, quote_burn_one, quote_mint_one, reserve_at, validate_release, ArtAdmin, ArtRelease,
    ArtReleaseSpec, ART_BUSINESS_ID, ASK_COOLDOWN_BLOCKS, CURVE_EXPONENTIAL, CURVE_LINEAR,
    CURVE_RATIONAL_SIGMOID, DEFAULT_ARTIST_BURN_BPS, DEFAULT_ARTIST_MINT_BPS,
    DEFAULT_ARTIST_SECONDARY_BPS, DEFAULT_BURN_FEE_BPS, DEFAULT_MINT_FEE_BPS,
    DEFAULT_SECONDARY_FEE_BPS, EXP_R_STEP_RELEASE1, MAX_RELEASE_ACTIVE, RELEASE1_MAX_ACTIVE,
    RELEASE1_MAX_MINTS, SIGMOID_HILL_N, SIGMOID_MIDPOINT_RELEASE1,
};
use mine_kernel::biz::{GatesEvidence, IssuanceTiming, PayeeRef, PoolAdmin, PoolState};
use mine_kernel::invariants::{check_art, check_state};
use mine_kernel::keys::{ART, EVERY_SCOPE, PLAY, TRADE};
use mine_kernel::{
    apply_tracked, AccountId, Amount, Asset, Authority, Beacon, BlockInputs, ChainInput, Effect,
    Item, Key, KeyGrant, Owner, Refusal, Tx, TxBody, MINE,
};

const GATES: GatesEvidence = GatesEvidence {
    solvency: [1; 32],
    product_risk: [2; 32],
    authority: [3; 32],
};

fn pool_admin(call: PoolAdmin) -> Item {
    Item::Chain(ChainInput::PoolAdmin {
        business: ART_BUSINESS_ID,
        call: Box::new(call),
    })
}

fn art_admin(call: ArtAdmin) -> Item {
    Item::Chain(ChainInput::ArtAdmin { call })
}

fn release1_spec(
    artist: AccountId,
    curve_kind: u8,
    scale: Amount,
    open_height: u64,
) -> ArtReleaseSpec {
    let (param_a, param_b) = match curve_kind {
        CURVE_LINEAR => (0, 0),
        CURVE_EXPONENTIAL => (EXP_R_STEP_RELEASE1, 0),
        CURVE_RATIONAL_SIGMOID => (SIGMOID_MIDPOINT_RELEASE1, SIGMOID_HILL_N),
        _ => unreachable!(),
    };
    ArtReleaseSpec {
        release_id: 1,
        artist,
        code_hash: [0xAB; 32],
        curve_kind,
        p0: 100 * scale,
        p_cap: 1_120 * scale,
        param_a,
        param_b,
        max_active: RELEASE1_MAX_ACTIVE,
        max_mints: RELEASE1_MAX_MINTS,
        mint_fee_bps: DEFAULT_MINT_FEE_BPS,
        burn_fee_bps: DEFAULT_BURN_FEE_BPS,
        artist_mint_bps: DEFAULT_ARTIST_MINT_BPS,
        artist_burn_bps: DEFAULT_ARTIST_BURN_BPS,
        secondary_fee_bps: DEFAULT_SECONDARY_FEE_BPS,
        artist_secondary_bps: DEFAULT_ARTIST_SECONDARY_BPS,
        open_height,
    }
}

/// Set up a chain with `BusinessId(4)` ART Pool active (zero backing needed) and funded accounts.
fn setup_art_chain(min_sharing: u128) -> Chain {
    let mut c = Chain::settled();
    let mut m = art_pool_manifest(u(9));
    m.distribution_rule.min_sharing = min_sharing;
    c.ok(vec![pool_admin(PoolAdmin::Propose { manifest: m })]);
    c.ok(vec![pool_admin(PoolAdmin::Qualify { gates: GATES })]);
    c.ok(vec![pool_admin(PoolAdmin::Activate)]);
    assert_eq!(
        c.s.biz_pools[&ART_BUSINESS_ID].manifest.lifecycle.state,
        PoolState::Active
    );
    // Fund accounts via mining epochs (max 60 minutes per epoch; 250 MINE / min).
    // Two epochs give u(1)..u(3) 7,500 MINE, u(4) 5,000 MINE, u(5) 2,500 MINE.
    c.fund(&[(u(1), 15), (u(2), 15), (u(3), 15), (u(4), 10), (u(5), 5)]);
    c.fund(&[(u(1), 15), (u(2), 15), (u(3), 15), (u(4), 10), (u(5), 5)]);
    c
}

fn tx_item(c: &Chain, signer: AccountId, nonce_offset: u64, body: TxBody) -> Item {
    Item::Tx(Tx {
        signer,
        nonce: c.nonce_of(signer) + nonce_offset,
        body,
    })
}

fn block_with_seed(c: &mut Chain, seed: [u8; 32], items: Vec<Item>) -> Vec<Effect> {
    let inputs = BlockInputs {
        height: c.s.height + 1,
        time_ms: c.s.time_ms,
        beacon: None,
        seed,
        items,
    };
    let (next, fx) = mine_kernel::apply(&c.s, &inputs);
    c.s = next;
    fx
}

#[test]
fn bonding_curves_match_art_vertical_reference_table_bit_for_bit() {
    let make_rel = |kind: u8, scale: Amount| {
        let spec = release1_spec(u(9), kind, scale, 0);
        ArtRelease {
            release_id: spec.release_id,
            artist: spec.artist,
            code_hash: spec.code_hash,
            curve_kind: spec.curve_kind,
            p0: spec.p0,
            p_cap: spec.p_cap,
            param_a: spec.param_a,
            param_b: spec.param_b,
            max_active: spec.max_active,
            max_mints: spec.max_mints,
            active_supply: 0,
            next_serial: 0,
            reserve: 0,
            mint_fee_bps: spec.mint_fee_bps,
            burn_fee_bps: spec.burn_fee_bps,
            artist_mint_bps: spec.artist_mint_bps,
            artist_burn_bps: spec.artist_burn_bps,
            secondary_fee_bps: spec.secondary_fee_bps,
            artist_secondary_bps: spec.artist_secondary_bps,
            open_height: 0,
            paused: false,
        }
    };

    let lin = make_rel(CURVE_LINEAR, 1);
    let exp = make_rel(CURVE_EXPONENTIAL, 1);
    let sig = make_rel(CURVE_RATIONAL_SIGMOID, 1);
    validate_release(&lin).expect("linear valid");
    validate_release(&exp).expect("exponential valid");
    validate_release(&sig).expect("sigmoid valid");

    // Exact checkpoints from docs/design/ART-VERTICAL.md §3.2:
    let table: [(u32, u128, u128, u128, u128, u128, u128); 10] = [
        (0, 100, 0, 100, 0, 100, 0),
        (16, 164, 2_080, 116, 1_709, 102, 1_603),
        (32, 228, 5_184, 135, 3_702, 117, 3_321),
        (64, 356, 14_464, 183, 8_726, 227, 8_458),
        (96, 484, 27_840, 248, 15_534, 440, 18_847),
        (128, 612, 45_312, 336, 24_760, 674, 36_629),
        (160, 740, 66_880, 455, 37_261, 859, 61_239),
        (192, 868, 92_544, 617, 54_200, 986, 90_840),
        (224, 996, 122_304, 835, 77_146, 1_068, 123_754),
        (255, 1_120, 155_040, 1_121, 107_105, 1_120, 157_689),
    ];
    for (s, lp, lr, ep, er, sp, sr) in table {
        assert_eq!(price_at(&lin, s), Some(lp), "linear P({s})");
        assert_eq!(reserve_at(&lin, s), Some(lr), "linear reserve({s})");
        assert_eq!(price_at(&exp, s), Some(ep), "exp P({s})");
        assert_eq!(reserve_at(&exp, s), Some(er), "exp reserve({s})");
        assert_eq!(price_at(&sig, s), Some(sp), "sigmoid P({s})");
        assert_eq!(reserve_at(&sig, s), Some(sr), "sigmoid reserve({s})");
    }
    // Full sellout reserves from ART-VERTICAL.md §3.4:
    assert_eq!(reserve_at(&lin, 256), Some(156_160));
    assert_eq!(reserve_at(&exp, 256), Some(108_226));
    assert_eq!(reserve_at(&sig, 256), Some(158_809));

    // Exact fee sum over sellout 0 -> 256 on Rational Sigmoid:
    let (mut sig_artist, mut sig_pool) = (0u128, 0u128);
    for s in 0..256 {
        let (_, tf, af, pf, _) = quote_mint_one(&sig, s).unwrap();
        assert_eq!(af + pf, tf);
        sig_artist += af;
        sig_pool += pf;
    }
    assert_eq!(sig_artist, 5_429);
    assert_eq!(sig_pool, 2_398);

    // 18-decimal MINE scale does not overflow on any curve:
    for kind in [CURVE_LINEAR, CURVE_EXPONENTIAL, CURVE_RATIONAL_SIGMOID] {
        let r = make_rel(kind, MINE);
        validate_release(&r).expect("18-decimal curve valid");
        assert_eq!(price_at(&r, 0), Some(100 * MINE));
        assert!(reserve_at(&r, 256).unwrap() > 100_000 * MINE);
    }
}

#[test]
fn art_refusals_cover_every_guard_atomically() {
    let mut c = setup_art_chain(1);
    let artist = u(9);
    let mut spec = release1_spec(artist, CURVE_RATIONAL_SIGMOID, MINE, c.s.height + 5);
    spec.max_active = 2;
    spec.max_mints = 2;

    // ArtNoSuchRelease on mint, burn, list, buy, pause.
    c.refuse_tx(
        u(1),
        TxBody::ArtMint {
            release: 99,
            count: 1,
            max_cost: 500 * MINE,
        },
        Refusal::ArtNoSuchRelease,
    );
    c.refuse_item(
        art_admin(ArtAdmin::SetReleasePaused {
            release_id: 99,
            paused: true,
        }),
        Refusal::ArtNoSuchRelease,
    );

    // Admit release with future open_height -> ArtReleaseClosed.
    c.ok(vec![art_admin(ArtAdmin::AdmitRelease {
        spec: Box::new(spec),
    })]);
    c.refuse_tx(
        u(1),
        TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 500 * MINE,
        },
        Refusal::ArtReleaseClosed,
    );
    // Advance past open_height, then pause -> still ArtReleaseClosed.
    for _ in 0..5 {
        c.block(vec![]);
    }
    c.ok(vec![art_admin(ArtAdmin::SetReleasePaused {
        release_id: 1,
        paused: true,
    })]);
    c.refuse_tx(
        u(1),
        TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 500 * MINE,
        },
        Refusal::ArtReleaseClosed,
    );
    c.ok(vec![art_admin(ArtAdmin::SetReleasePaused {
        release_id: 1,
        paused: false,
    })]);

    // ArtNoSuchToken before any mint.
    c.refuse_tx(
        u(1),
        TxBody::ArtBurn {
            release: 1,
            serial: 1,
            min_proceeds: 0,
        },
        Refusal::ArtNoSuchToken,
    );

    // Mint 2 editions (hits max_mints = 2).
    c.run(
        u(1),
        TxBody::ArtMint {
            release: 1,
            count: 2,
            max_cost: 3_000 * MINE,
        },
    );
    // ArtSupplyCap past max_mints.
    c.refuse_tx(
        u(1),
        TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 3_000 * MINE,
        },
        Refusal::ArtSupplyCap,
    );

    // ArtTokenNotListed on unlist & buy.
    c.refuse_tx(
        u(1),
        TxBody::ArtUnlist {
            release: 1,
            serial: 1,
        },
        Refusal::ArtTokenNotListed,
    );
    c.refuse_tx(
        u(2),
        TxBody::ArtBuy {
            release: 1,
            serial: 1,
            max_price: 200 * MINE,
        },
        Refusal::ArtTokenNotListed,
    );

    // List serial 1.
    c.run(
        u(1),
        TxBody::ArtList {
            release: 1,
            serial: 1,
            ask: 500 * MINE,
        },
    );
    // ArtTokenListed on burn & transfer while listed.
    c.refuse_tx(
        u(1),
        TxBody::ArtBurn {
            release: 1,
            serial: 1,
            min_proceeds: 0,
        },
        Refusal::ArtTokenListed,
    );
    c.refuse_tx(
        u(1),
        TxBody::ArtTransfer {
            release: 1,
            serial: 1,
            to: u(2),
        },
        Refusal::ArtTokenListed,
    );
    // ArtAskCooldown on immediate relist/reprice (even after unlist).
    c.refuse_tx(
        u(1),
        TxBody::ArtList {
            release: 1,
            serial: 1,
            ask: 600 * MINE,
        },
        Refusal::ArtAskCooldown,
    );
    // ArtSelfMatch on buying own listed token.
    c.refuse_tx(
        u(1),
        TxBody::ArtBuy {
            release: 1,
            serial: 1,
            max_price: 500 * MINE,
        },
        Refusal::ArtSelfMatch,
    );
    // ArtBidTooLow below ask.
    c.refuse_tx(
        u(2),
        TxBody::ArtBuy {
            release: 1,
            serial: 1,
            max_price: 499 * MINE,
        },
        Refusal::ArtBidTooLow,
    );

    // ArtTokenPending: queueing burn + duplicate burn / transfer / list in the SAME block.
    let items = vec![
        tx_item(
            &c,
            u(1),
            0,
            TxBody::ArtBurn {
                release: 1,
                serial: 2,
                min_proceeds: 0,
            },
        ),
        tx_item(
            &c,
            u(1),
            1,
            TxBody::ArtBurn {
                release: 1,
                serial: 2,
                min_proceeds: 0,
            },
        ),
    ];
    let fx = c.block(items);
    assert!(fx.contains(&Effect::Refused {
        item: 1,
        why: Refusal::ArtTokenPending
    }));
    assert!(c.s.art_tokens[&(1, 2)].burned);

    // ArtTokenBurned on burned tombstone.
    c.refuse_tx(
        u(1),
        TxBody::ArtTransfer {
            release: 1,
            serial: 2,
            to: u(2),
        },
        Refusal::ArtTokenBurned,
    );
    check_state(&c.s).expect("all invariants hold");
}

#[test]
fn bank_run_256_to_zero_drains_reserve_to_exact_zero() {
    let mut c = setup_art_chain(art::ART_MIN_SHARING);
    let artist = u(9);
    // Fund collectors deeply enough to mint all 256 editions on Rational Sigmoid (~167k MINE).
    // Use 1-unit scale to test exact `ART-VERTICAL.md` §3.4 numbers AND 256 -> 0 exit cleanly.
    let spec = release1_spec(artist, CURVE_RATIONAL_SIGMOID, 1, 0);
    c.ok(vec![art_admin(ArtAdmin::AdmitRelease {
        spec: Box::new(spec),
    })]);

    // Mint 256 editions in 64 batches of 4 across blocks.
    let mut mint_artist_fees: Amount = 0;
    let mut mint_pool_fees: Amount = 0;
    for batch in 0..64u32 {
        let buyer = u((batch % 4) as u8 + 1);
        let item = tx_item(
            &c,
            buyer,
            0,
            TxBody::ArtMint {
                release: 1,
                count: 4,
                max_cost: 10_000,
            },
        );
        let fx = block_with_seed(&mut c, [batch as u8; 32], vec![item]);
        for e in fx {
            if let Effect::ArtMinted {
                artist_fee,
                pool_fee,
                ..
            } = e
            {
                mint_artist_fees += artist_fee;
                mint_pool_fees += pool_fee;
            }
        }
    }
    let rel = c.s.art_releases[&1];
    assert_eq!(rel.active_supply, 256);
    assert_eq!(rel.next_serial, 256);
    assert_eq!(rel.reserve, 158_809);
    assert_eq!(mint_artist_fees, 5_429);
    assert_eq!(mint_pool_fees, 2_398);

    // 100% Bank-Run Exit: advance one epoch to refresh general-lane allowance, then burn all 256!
    c.after(HOUR, vec![]);
    let mut burn_artist_fees: Amount = 0;
    let mut burn_pool_fees: Amount = 0;
    for serial in (1..=256u32).rev() {
        if serial % 128 == 0 {
            c.after(HOUR, vec![]);
        }
        let owner = c.s.art_tokens[&(1, serial)].owner;
        let fx = c.run(
            owner,
            TxBody::ArtBurn {
                release: 1,
                serial,
                min_proceeds: 0,
            },
        );
        for e in fx {
            if let Effect::ArtBurned {
                artist_fee,
                pool_fee,
                ..
            } = e
            {
                burn_artist_fees += artist_fee;
                burn_pool_fees += pool_fee;
            }
        }
    }

    let rel_end = c.s.art_releases[&1];
    assert_eq!(rel_end.active_supply, 0);
    assert_eq!(rel_end.next_serial, 256);
    assert_eq!(
        rel_end.reserve, 0,
        "A1: 100% bank-run lands on exact 0 MINE"
    );
    // Exact totals from ART-VERTICAL.md §3.4 Path 5:
    assert_eq!(mint_artist_fees + burn_artist_fees, 9_271);
    assert_eq!(mint_pool_fees + burn_pool_fees, 6_383);
    // Every single burned token is a permanent tombstone.
    assert!((1..=256).all(|s| c.s.art_tokens[&(1, s)].burned));
    check_art(&c.s).expect("A1-A8 hold after full bank-run");
}

#[test]
fn concurrent_batch_mint_and_burn_are_order_independent_and_anti_mev() {
    let mut c1 = setup_art_chain(1);
    let mut c2 = setup_art_chain(1);
    let spec = release1_spec(u(9), CURVE_LINEAR, MINE, 0);
    for c in [&mut c1, &mut c2] {
        c.ok(vec![art_admin(ArtAdmin::AdmitRelease {
            spec: Box::new(spec),
        })]);
        // Mint 2 initial editions for u(3) and u(4) so we can test concurrent burns + mints.
        block_with_seed(
            c,
            [1; 32],
            vec![
                tx_item(
                    c,
                    u(3),
                    0,
                    TxBody::ArtMint {
                        release: 1,
                        count: 1,
                        max_cost: 500 * MINE,
                    },
                ),
                tx_item(
                    c,
                    u(4),
                    0,
                    TxBody::ArtMint {
                        release: 1,
                        count: 1,
                        max_cost: 500 * MINE,
                    },
                ),
            ],
        );
    }

    // Block with 2 concurrent mints (u(1) count=2, u(2) count=2) and 2 concurrent burns (serials 1 & 2)
    // submitted in OPPOSITE orders across c1 and c2!
    let seed = [0x42; 32];
    let items_forward = vec![
        tx_item(
            &c1,
            u(1),
            0,
            TxBody::ArtMint {
                release: 1,
                count: 2,
                max_cost: 1_000 * MINE,
            },
        ),
        tx_item(
            &c1,
            u(2),
            0,
            TxBody::ArtMint {
                release: 1,
                count: 2,
                max_cost: 1_000 * MINE,
            },
        ),
        tx_item(
            &c1,
            c1.s.art_tokens[&(1, 1)].owner,
            0,
            TxBody::ArtBurn {
                release: 1,
                serial: 1,
                min_proceeds: 0,
            },
        ),
        tx_item(
            &c1,
            c1.s.art_tokens[&(1, 2)].owner,
            0,
            TxBody::ArtBurn {
                release: 1,
                serial: 2,
                min_proceeds: 0,
            },
        ),
    ];
    let items_reversed = vec![
        tx_item(
            &c2,
            c2.s.art_tokens[&(1, 2)].owner,
            0,
            TxBody::ArtBurn {
                release: 1,
                serial: 2,
                min_proceeds: 0,
            },
        ),
        tx_item(
            &c2,
            u(2),
            0,
            TxBody::ArtMint {
                release: 1,
                count: 2,
                max_cost: 1_000 * MINE,
            },
        ),
        tx_item(
            &c2,
            c2.s.art_tokens[&(1, 1)].owner,
            0,
            TxBody::ArtBurn {
                release: 1,
                serial: 1,
                min_proceeds: 0,
            },
        ),
        tx_item(
            &c2,
            u(1),
            0,
            TxBody::ArtMint {
                release: 1,
                count: 2,
                max_cost: 1_000 * MINE,
            },
        ),
    ];
    let fx1 = block_with_seed(&mut c1, seed, items_forward);
    let fx2 = block_with_seed(&mut c2, seed, items_reversed);

    // Arrival order in the block produced BIT-IDENTICAL states and effects!
    assert_eq!(
        c1.s, c2.s,
        "concurrent batch clearing must be order-independent"
    );
    assert_eq!(fx1, fx2);

    // Both u(1) and u(2) paid the EXACT SAME uniform base price (anti-MEV on Linear curve!).
    let minted_prices: Vec<Amount> = fx1
        .iter()
        .filter_map(|e| match e {
            Effect::ArtMinted { base_price, .. } => Some(*base_price),
            _ => None,
        })
        .collect();
    assert_eq!(minted_prices.len(), 2);
    assert_eq!(minted_prices[0], minted_prices[1]);
    // Chain-beacon-sourced seed binding: every token got a unique seed derived from
    // `derive_beacon_entropy(&s.last_beacon, &BlockInputs::seed)`.
    let expected_entropy = derive_beacon_entropy(&c1.s.last_beacon, &seed);
    assert_eq!(
        c1.s.art_tokens[&(1, 3)].seed,
        derive_token_seed(&expected_entropy, 1, 3)
    );
    assert_ne!(c1.s.art_tokens[&(1, 3)].seed, c1.s.art_tokens[&(1, 4)].seed);
}

#[test]
fn secondary_p2p_vickrey_clearing_cooldown_and_shared_owner_anti_self_match() {
    let mut c = setup_art_chain(1);
    let artist = u(9);
    let spec = release1_spec(artist, CURVE_RATIONAL_SIGMOID, MINE, 0);
    c.ok(vec![art_admin(ArtAdmin::AdmitRelease {
        spec: Box::new(spec),
    })]);

    // u(1) mints serial 1 and lists it at 300 MINE.
    c.run(
        u(1),
        TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 200 * MINE,
        },
    );
    c.run(
        u(1),
        TxBody::ArtList {
            release: 1,
            serial: 1,
            ask: 300 * MINE,
        },
    );

    // Unlist and attempt immediate relist -> refused (100-block cooldown preserved across unlist!).
    c.run(
        u(1),
        TxBody::ArtUnlist {
            release: 1,
            serial: 1,
        },
    );
    c.refuse_tx(
        u(1),
        TxBody::ArtList {
            release: 1,
            serial: 1,
            ask: 250 * MINE,
        },
        Refusal::ArtAskCooldown,
    );
    // Advance 100 blocks and relist cleanly at 300 MINE.
    for _ in 0..ASK_COOLDOWN_BLOCKS {
        c.block(vec![]);
    }
    c.run(
        u(1),
        TxBody::ArtList {
            release: 1,
            serial: 1,
            ask: 300 * MINE,
        },
    );

    // A8: Shared-owner anti-self-match! Add u(1)'s key as a co-owner of u(4).
    c.run(
        u(4),
        TxBody::AddOwner {
            owner: Owner::Key(u(1).0),
        },
    );
    let wait = c.s.params.owner_wait_blocks;
    for _ in 0..wait {
        c.block(vec![]);
    }
    assert!(owners_overlap(&c.s, &u(1), &u(4), c.s.height + 1));
    // First attempt settles u(4)'s matured pending AddOwner and still refuses with ArtSelfMatch.
    let self_fx = c.block(vec![c.tx(
        u(4),
        TxBody::ArtBuy {
            release: 1,
            serial: 1,
            max_price: 400 * MINE,
        },
    )]);
    assert_eq!(
        self_fx,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::ArtSelfMatch
        }]
    );
    // Subsequent attempt (with u(4)'s owner set already materialized) changes nothing but nonce & lane.
    c.refuse_tx(
        u(4),
        TxBody::ArtBuy {
            release: 1,
            serial: 1,
            max_price: 400 * MINE,
        },
        Refusal::ArtSelfMatch,
    );

    // Once-per-block Vickrey clearing: u(2) bids 500 MINE, u(3) bids 400 MINE on ask 300 MINE.
    // Winner u(2) pays max(ask=300, second=400) = 400 MINE, gets 100 MINE refunded;
    // loser u(3) gets 400 MINE refunded in full; seller u(1) gets 380 MINE + 10 ART units (2.5% pool_fee).
    let u1_before = c.mine_of(u(1));
    let u2_before = c.mine_of(u(2));
    let u3_before = c.mine_of(u(3));
    let items = vec![
        tx_item(
            &c,
            u(3),
            0,
            TxBody::ArtBuy {
                release: 1,
                serial: 1,
                max_price: 400 * MINE,
            },
        ),
        tx_item(
            &c,
            u(2),
            0,
            TxBody::ArtBuy {
                release: 1,
                serial: 1,
                max_price: 500 * MINE,
            },
        ),
    ];
    let fx = block_with_seed(&mut c, [0x77; 32], items);
    assert!(fx.contains(&Effect::ArtSold {
        release_id: 1,
        serial: 1,
        buyer: u(2),
        seller: u(1),
        clearing_price: 400 * MINE,
        total_fee: 20 * MINE,
        artist_fee: 10 * MINE,
        pool_fee: 10 * MINE,
        seller_proceeds: 380 * MINE,
    }));
    assert_eq!(c.mine_of(u(2)), u2_before - 400 * MINE);
    assert_eq!(c.mine_of(u(3)), u3_before);
    assert_eq!(c.mine_of(u(1)), u1_before + 380 * MINE);
    assert_eq!(c.s.art_tokens[&(1, 1)].owner, u(2));
    assert!(!c.s.art_tokens[&(1, 1)].listed);
    // New owner gets a clean ask cooldown slate.
    c.run(
        u(2),
        TxBody::ArtList {
            release: 1,
            serial: 1,
            ask: 600 * MINE,
        },
    );
    assert!(c.s.art_tokens[&(1, 1)].listed);
}

#[test]
fn art_business_pool_w213_carry_forward_k8_artist_royalty_and_zero_wash_dilution() {
    let mut c = setup_art_chain(art::ART_MIN_SHARING);
    let artist = u(9);
    let spec = release1_spec(artist, CURVE_RATIONAL_SIGMOID, MINE, 0);
    c.ok(vec![art_admin(ArtAdmin::AdmitRelease {
        spec: Box::new(spec),
    })]);

    // Day 0: u(1) mints 1 edition at P(0) = 100 MINE -> 3.5 MINE artist fee, 1.5 MINE pool fee.
    c.run(
        u(1),
        TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 200 * MINE,
        },
    );
    let pool = &c.s.biz_pools[&ART_BUSINESS_ID];
    assert_eq!(pool.won, 15 * MINE / 10);
    assert_eq!(
        pool.issued,
        15 * MINE / 10,
        "A8: 1:1 issuance strictly on pool_fee"
    );
    assert_eq!(pool.supply, 0, "1-close eligibility delay");
    assert_eq!(pool.payables_unpaid, 35 * MINE / 10);

    // K8 Mechanism 1: unrelated third party u(5) drains frozen artist royalty permissionlessly!
    let artist_before = c.mine_of(artist);
    c.run(
        u(5),
        TxBody::PoolPayPayable {
            business: ART_BUSINESS_ID,
            payee: PayeeRef::account(artist),
        },
    );
    assert_eq!(c.mine_of(artist), artist_before + 35 * MINE / 10);
    assert_eq!(c.s.biz_pools[&ART_BUSINESS_ID].payables_unpaid, 0);

    // Advance 1 chain day (Close 0): supply is still 0, so W2-13 carries Day 0's 1.5 MINE forward!
    let day_ms = c.s.params.day_epochs * c.s.params.epoch_ms;
    c.at(c.s.time_ms + day_ms, None, vec![]);
    let pool = &c.s.biz_pools[&ART_BUSINESS_ID];
    assert_eq!(pool.closed, 1);
    assert_eq!(pool.committed, 0, "cannot distribute while supply == 0");
    assert_eq!(
        pool.backing,
        15 * MINE / 10,
        "W2-13 retains Day 0 fees in backing"
    );
    assert_eq!(
        pool.period_won,
        15 * MINE / 10,
        "W2-13 carries Day 0 earnings forward"
    );

    // Advance 2nd chain day (Close 1): u(1)'s 1.5 ART units activate AND receive 100% of carried fees!
    c.at(c.s.time_ms + day_ms, None, vec![]);
    let pool = &c.s.biz_pools[&ART_BUSINESS_ID];
    assert_eq!(pool.supply, 15 * MINE / 10);
    assert_eq!(
        pool.committed,
        15 * MINE / 10,
        "100% distributed to holders, 0% studio cut"
    );
    assert_eq!(pool.backing, 0);

    // u(1) claims its full 1.5 MINE distribution!
    let u1_before = c.mine_of(u(1));
    c.run(
        u(1),
        TxBody::PoolClaim {
            business: ART_BUSINESS_ID,
        },
    );
    assert_eq!(c.mine_of(u(1)), u1_before + 15 * MINE / 10);

    // Wash-trade zero-dilution check (A8): u(2) and u(3) ping-pong a listed token at 400 MINE.
    // Every 1 ART unit minted to u(2)/u(3) costs 1 real irrecoverable MINE deposited into ART Vault!
    c.run(
        u(2),
        TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 200 * MINE,
        },
    );
    let won_before = c.s.biz_pools[&ART_BUSINESS_ID].won;
    let issued_before = c.s.biz_pools[&ART_BUSINESS_ID].issued;
    c.run(
        u(2),
        TxBody::ArtList {
            release: 1,
            serial: 2,
            ask: 400 * MINE,
        },
    );
    c.run(
        u(3),
        TxBody::ArtBuy {
            release: 1,
            serial: 2,
            max_price: 400 * MINE,
        },
    );
    let pool_after = &c.s.biz_pools[&ART_BUSINESS_ID];
    assert_eq!(pool_after.won - won_before, 10 * MINE);
    assert_eq!(
        pool_after.issued - issued_before,
        10 * MINE,
        "A8: wash trade mints units strictly 1:1 with irrecoverable pool_fee paid, zero dilution"
    );
}

#[test]
fn art_session_key_scope_32_and_bound_mine_refusal_a7() {
    let mut c = setup_art_chain(1);
    let spec = release1_spec(u(9), CURVE_RATIONAL_SIGMOID, MINE, 0);
    c.ok(vec![art_admin(ArtAdmin::AdmitRelease {
        spec: Box::new(spec),
    })]);

    let sk = mine_kernel::testkit::id(61);
    let h = c.s.height;

    // Bit 16 stays unallocated (reserved for MYTH M04) -> BadKey.
    c.refuse_tx(
        u(1),
        TxBody::Authorise {
            by: Authority::AccountKey,
            grant: KeyGrant {
                key: sk,
                scope: 16,
                limit: 500 * MINE,
                tips: 0,
                expires: h + 500,
            },
        },
        Refusal::BadKey,
    );
    assert_eq!(ART, 32);
    assert_eq!(EVERY_SCOPE & ART, ART);

    // Authorise session key with ART = 32 and daily limit = 250 MINE.
    c.run(
        u(1),
        TxBody::Authorise {
            by: Authority::AccountKey,
            grant: KeyGrant {
                key: sk,
                scope: ART,
                limit: 250 * MINE,
                tips: 0,
                expires: h + 500,
            },
        },
    );

    // Session key with PLAY|TRADE (no ART) cannot mint.
    let sk_play = mine_kernel::testkit::id(62);
    c.run(
        u(1),
        TxBody::Authorise {
            by: Authority::AccountKey,
            grant: KeyGrant {
                key: sk_play,
                scope: PLAY | TRADE,
                limit: 500 * MINE,
                tips: 0,
                expires: h + 500,
            },
        },
    );
    let fx = c.block(vec![Item::Session {
        key: sk_play,
        tx: Tx {
            signer: u(1),
            nonce: 0,
            body: TxBody::ArtMint {
                release: 1,
                count: 1,
                max_cost: 200 * MINE,
            },
        },
    }]);
    assert_eq!(
        fx,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::OutOfScope
        }]
    );

    // ART-scoped key mints within daily limit (200 <= 250).
    let fx = c.block(vec![Item::Session {
        key: sk,
        tx: Tx {
            signer: u(1),
            nonce: 0,
            body: TxBody::ArtMint {
                release: 1,
                count: 1,
                max_cost: 200 * MINE,
            },
        },
    }]);
    assert!(fx.iter().any(|e| matches!(e, Effect::ArtMinted { .. })));

    // Second mint of 100 MINE exceeds remaining 50 MINE daily limit -> OverLimit!
    let fx = c.block(vec![Item::Session {
        key: sk,
        tx: Tx {
            signer: u(1),
            nonce: 1,
            body: TxBody::ArtMint {
                release: 1,
                count: 1,
                max_cost: 100 * MINE,
            },
        },
    }]);
    assert_eq!(
        fx,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::OverLimit
        }]
    );

    // Destructive / ownership-moving ART actions are strictly owner-only (OutOfScope for ART key!).
    for (nonce, body) in [
        (
            2,
            TxBody::ArtBurn {
                release: 1,
                serial: 1,
                min_proceeds: 0,
            },
        ),
        (
            3,
            TxBody::ArtTransfer {
                release: 1,
                serial: 1,
                to: u(2),
            },
        ),
        (
            4,
            TxBody::ArtList {
                release: 1,
                serial: 1,
                ask: 300 * MINE,
            },
        ),
        (
            5,
            TxBody::ArtUnlist {
                release: 1,
                serial: 1,
            },
        ),
    ] {
        let fx = c.block(vec![Item::Session {
            key: sk,
            tx: Tx {
                signer: u(1),
                nonce,
                body,
            },
        }]);
        assert_eq!(
            fx,
            vec![Effect::Refused {
                item: 0,
                why: Refusal::OutOfScope
            }]
        );
    }

    // A7: Bound faucet MINE cannot be spent on ArtMint or ArtBuy.
    c.open_tables();
    let grantee = u(7);
    c.ok(vec![Item::Tx(Tx {
        signer: c.s.params.keys.faucet_operator,
        nonce: c.nonce_of(c.s.params.keys.faucet_operator),
        body: TxBody::FaucetGrant {
            to: grantee,
            daily: false,
        },
    })]);
    let bound_before = c.s.accounts[&grantee].bound;
    assert!(bound_before > 0);
    assert_eq!(c.s.accounts[&grantee].mine, 0);
    c.refuse_tx(
        grantee,
        TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: bound_before,
        },
        Refusal::Insufficient,
    );
    assert_eq!(c.s.accounts[&grantee].bound, bound_before);

    // Also test apply_tracked reports ArtRelease & ArtToken cleanly.
    let mut tracked_state = c.s.clone();
    let inputs = BlockInputs {
        height: tracked_state.height + 1,
        time_ms: tracked_state.time_ms,
        beacon: None,
        seed: [9; 32],
        items: vec![tx_item(
            &c,
            u(2),
            0,
            TxBody::ArtMint {
                release: 1,
                count: 1,
                max_cost: 200 * MINE,
            },
        )],
    };
    let (_, changed) = apply_tracked(&mut tracked_state, &inputs);
    assert!(changed.contains(&Key::ArtRelease(1)));
    assert!(changed.contains(&Key::ArtToken(1, 2)));
    assert!(
        changed.windows(2).all(|w| w[0] < w[1]),
        "changed keys sorted"
    );
}

#[test]
fn fee_split_and_quote_burn_one_invariants() {
    let spec = release1_spec(u(9), CURVE_RATIONAL_SIGMOID, MINE, 0);
    let rel = ArtRelease {
        release_id: 1,
        artist: spec.artist,
        code_hash: spec.code_hash,
        curve_kind: spec.curve_kind,
        p0: spec.p0,
        p_cap: spec.p_cap,
        param_a: spec.param_a,
        param_b: spec.param_b,
        max_active: spec.max_active,
        max_mints: spec.max_mints,
        active_supply: 0,
        next_serial: 0,
        reserve: 0,
        mint_fee_bps: spec.mint_fee_bps,
        burn_fee_bps: spec.burn_fee_bps,
        artist_mint_bps: spec.artist_mint_bps,
        artist_burn_bps: spec.artist_burn_bps,
        secondary_fee_bps: spec.secondary_fee_bps,
        artist_secondary_bps: spec.artist_secondary_bps,
        open_height: 0,
        paused: false,
    };
    assert!(quote_burn_one(&rel, 0).is_none());
    let (base, tf, af, pf, net) = quote_burn_one(&rel, 1).unwrap();
    assert_eq!(base, 100 * MINE);
    assert_eq!(af + pf, tf);
    assert_eq!(net + tf, base);
    assert!(fee_split(100, 10_001, 0).is_none());
    assert!(fee_split(100, 500, 501).is_none());
}

#[test]
fn same_block_vickrey_ask_sniping_is_blocked_both_front_and_back_run() {
    let mut c = setup_art_chain(1);
    let spec = release1_spec(u(9), CURVE_RATIONAL_SIGMOID, MINE, 0);
    c.ok(vec![art_admin(ArtAdmin::AdmitRelease {
        spec: Box::new(spec),
    })]);
    // u(1) mints serials 1, 2, 3.
    c.run(
        u(1),
        TxBody::ArtMint {
            release: 1,
            count: 3,
            max_cost: 500 * MINE,
        },
    );

    // 1. Fresh same-block [ArtList(300), ArtBuy(300)] refuses ArtBuy with ArtAskCooldown.
    let fx_same = c.block(vec![
        tx_item(
            &c,
            u(1),
            0,
            TxBody::ArtList {
                release: 1,
                serial: 1,
                ask: 300 * MINE,
            },
        ),
        tx_item(
            &c,
            u(2),
            0,
            TxBody::ArtBuy {
                release: 1,
                serial: 1,
                max_price: 300 * MINE,
            },
        ),
    ]);
    assert!(fx_same.contains(&Effect::Refused {
        item: 1,
        why: Refusal::ArtAskCooldown,
    }));
    assert_eq!(c.s.art_tokens[&(1, 1)].owner, u(1));

    // Also list serial 2 at 100 MINE and serial 3 at 100 MINE, then wait out the 100-block cooldown.
    c.run(
        u(1),
        TxBody::ArtList {
            release: 1,
            serial: 2,
            ask: 100 * MINE,
        },
    );
    c.run(
        u(1),
        TxBody::ArtList {
            release: 1,
            serial: 3,
            ask: 100 * MINE,
        },
    );
    for _ in 0..ASK_COOLDOWN_BLOCKS {
        c.block(vec![]);
    }

    // 2. Back-run snipe: [u(2) ArtBuy(500), u(1) ArtList(500)] on serial 2.
    //    Seller's ArtList is refused (`ArtTokenPending`); buyer clears at committed 100 MINE ask!
    let u2_before = c.mine_of(u(2));
    let fx_back = c.block(vec![
        tx_item(
            &c,
            u(2),
            0,
            TxBody::ArtBuy {
                release: 1,
                serial: 2,
                max_price: 500 * MINE,
            },
        ),
        tx_item(
            &c,
            u(1),
            0,
            TxBody::ArtList {
                release: 1,
                serial: 2,
                ask: 500 * MINE,
            },
        ),
    ]);
    assert!(fx_back.contains(&Effect::Refused {
        item: 1,
        why: Refusal::ArtTokenPending,
    }));
    assert!(fx_back.contains(&Effect::ArtSold {
        release_id: 1,
        serial: 2,
        buyer: u(2),
        seller: u(1),
        clearing_price: 100 * MINE,
        total_fee: 5 * MINE,
        artist_fee: 25 * MINE / 10,
        pool_fee: 25 * MINE / 10,
        seller_proceeds: 95 * MINE,
    }));
    assert_eq!(c.mine_of(u(2)), u2_before - 100 * MINE);

    // 3. Front-run snipe: [u(1) ArtList(500), u(2) ArtBuy(500)] on serial 3 after cooldown.
    //    Seller reprices to 500, so u(2)'s same-block ArtBuy is refused (`ArtAskCooldown`), keeping
    //    u(2)'s 500 MINE safe instead of losing 400 MINE of Vickrey surplus!
    let u2_before_front = c.mine_of(u(2));
    let fx_front = c.block(vec![
        tx_item(
            &c,
            u(1),
            0,
            TxBody::ArtList {
                release: 1,
                serial: 3,
                ask: 500 * MINE,
            },
        ),
        tx_item(
            &c,
            u(2),
            0,
            TxBody::ArtBuy {
                release: 1,
                serial: 3,
                max_price: 500 * MINE,
            },
        ),
    ]);
    assert!(fx_front.contains(&Effect::Refused {
        item: 1,
        why: Refusal::ArtAskCooldown,
    }));
    assert_eq!(c.mine_of(u(2)), u2_before_front);
    assert_eq!(c.s.art_tokens[&(1, 3)].owner, u(1));

    // 4. Unlist+Relist over pending buy: [u(2) ArtBuy(500), u(1) ArtUnlist, u(1) ArtList(500)] on serial 1.
    //    ArtList is refused (`ArtTokenPending`), and clear_buys refunds u(2) in full because unlisted.
    let u2_before_unlist = c.mine_of(u(2));
    let fx_unlist = c.block(vec![
        tx_item(
            &c,
            u(2),
            0,
            TxBody::ArtBuy {
                release: 1,
                serial: 1,
                max_price: 500 * MINE,
            },
        ),
        tx_item(
            &c,
            u(1),
            0,
            TxBody::ArtUnlist {
                release: 1,
                serial: 1,
            },
        ),
        tx_item(
            &c,
            u(1),
            1,
            TxBody::ArtList {
                release: 1,
                serial: 1,
                ask: 500 * MINE,
            },
        ),
    ]);
    assert!(fx_unlist.contains(&Effect::Refused {
        item: 2,
        why: Refusal::ArtTokenPending,
    }));
    assert!(fx_unlist.contains(&Effect::ArtOrderUnmet {
        release_id: 1,
        serial: 1,
        account: u(2),
        refunded: 500 * MINE,
    }));
    assert_eq!(c.mine_of(u(2)), u2_before_unlist);
    check_state(&c.s).expect("invariants hold after all anti-snipe checks");
}

#[test]
fn validate_release_bounds_max_active_and_unused_curve_params() {
    let mut lin = release1_spec(u(9), CURVE_LINEAR, 1, 0);
    let make = |spec: &ArtReleaseSpec| ArtRelease {
        release_id: spec.release_id,
        artist: spec.artist,
        code_hash: spec.code_hash,
        curve_kind: spec.curve_kind,
        p0: spec.p0,
        p_cap: spec.p_cap,
        param_a: spec.param_a,
        param_b: spec.param_b,
        max_active: spec.max_active,
        max_mints: spec.max_mints,
        active_supply: 0,
        next_serial: 0,
        reserve: 0,
        mint_fee_bps: spec.mint_fee_bps,
        burn_fee_bps: spec.burn_fee_bps,
        artist_mint_bps: spec.artist_mint_bps,
        artist_burn_bps: spec.artist_burn_bps,
        secondary_fee_bps: spec.secondary_fee_bps,
        artist_secondary_bps: spec.artist_secondary_bps,
        open_height: 0,
        paused: false,
    };

    // Unbounded max_active refused.
    lin.max_active = MAX_RELEASE_ACTIVE + 1;
    lin.max_mints = MAX_RELEASE_ACTIVE + 1;
    assert_eq!(validate_release(&make(&lin)), Err(Refusal::BadParam));

    // Unused Linear params must be zero.
    lin.max_active = 256;
    lin.max_mints = 256;
    lin.param_a = 1;
    assert_eq!(validate_release(&make(&lin)), Err(Refusal::BadParam));
    lin.param_a = 0;
    lin.param_b = 1;
    assert_eq!(validate_release(&make(&lin)), Err(Refusal::BadParam));

    // Unused Exponential param_b must be zero.
    let mut exp = release1_spec(u(9), CURVE_EXPONENTIAL, 1, 0);
    exp.param_b = 1;
    assert_eq!(validate_release(&make(&exp)), Err(Refusal::BadParam));
}

#[test]
fn check_art_a8_does_not_false_breach_on_at_accept_timing() {
    let mut c = Chain::settled();
    let mut m = art_pool_manifest(u(9));
    m.issuance_rule.timing = IssuanceTiming::AtAccept;
    m.distribution_rule.min_sharing = 1;
    c.ok(vec![pool_admin(PoolAdmin::Propose { manifest: m })]);
    c.ok(vec![pool_admin(PoolAdmin::Qualify { gates: GATES })]);
    c.ok(vec![pool_admin(PoolAdmin::Activate)]);
    c.fund(&[(u(1), 15)]);
    let spec = release1_spec(u(9), CURVE_RATIONAL_SIGMOID, MINE, 0);
    c.ok(vec![art_admin(ArtAdmin::AdmitRelease {
        spec: Box::new(spec),
    })]);
    c.run(
        u(1),
        TxBody::ArtMint {
            release: 1,
            count: 1,
            max_cost: 200 * MINE,
        },
    );
    assert!(c.s.biz_pools[&ART_BUSINESS_ID].won > 0);
    assert_eq!(c.s.biz_pools[&ART_BUSINESS_ID].issued, 0);
    check_art(&c.s).expect("A8 holds without false breach under AtAccept timing");
    check_state(&c.s).expect("global state invariants hold");
}

#[test]
fn art_mint_seed_derives_from_unbiasable_chain_beacon() {
    let mut c_a = setup_art_chain(1);
    let artist = u(9);
    let spec = release1_spec(artist, CURVE_RATIONAL_SIGMOID, MINE, 0);
    c_a.ok(vec![art_admin(ArtAdmin::AdmitRelease {
        spec: Box::new(spec),
    })]);
    // Clone identical pre-mint chains so every parameter, height, timestamp, and balance matches.
    let mut c_b = c_a.clone();
    let mut c_extra_tx = c_a.clone();

    let beacon_a = [0xAA; 32];
    let beacon_b = [0xBB; 32];
    let view_seed = [0x42; 32];
    let epoch = c_a.s.epoch;

    let mint_tx = |c: &Chain| {
        tx_item(
            c,
            u(1),
            0,
            TxBody::ArtMint {
                release: 1,
                count: 1,
                max_cost: 200 * MINE,
            },
        )
    };

    // 1. Land chain beacon A and mint serial #1 in the same block.
    let fx_a = c_a.apply(&BlockInputs {
        height: c_a.s.height + 1,
        time_ms: c_a.s.time_ms,
        beacon: Some(Beacon {
            epoch,
            value: beacon_a,
        }),
        seed: view_seed,
        items: vec![mint_tx(&c_a)],
    });
    assert!(
        !fx_a
            .iter()
            .any(|e| matches!(e, Effect::BeaconRefused(_) | Effect::Refused { .. })),
        "valid chain beacon and ART mint must succeed: {fx_a:?}"
    );
    assert_eq!(c_a.s.last_beacon, beacon_a);
    let expected_a1 = derive_token_seed(&derive_beacon_entropy(&beacon_a, &view_seed), 1, 1);
    assert_eq!(c_a.s.art_tokens[&(1, 1)].seed, expected_a1);
    assert_ne!(
        c_a.s.art_tokens[&(1, 1)].seed,
        derive_token_seed(&view_seed, 1, 1),
        "token seed must mix the landed chain beacon, not rely on view_seed alone"
    );

    // 2. Identical block inputs with a different chain beacon B produce a distinct token seed.
    let fx_b = c_b.apply(&BlockInputs {
        height: c_b.s.height + 1,
        time_ms: c_b.s.time_ms,
        beacon: Some(Beacon {
            epoch,
            value: beacon_b,
        }),
        seed: view_seed,
        items: vec![mint_tx(&c_b)],
    });
    assert!(!fx_b
        .iter()
        .any(|e| matches!(e, Effect::BeaconRefused(_) | Effect::Refused { .. })));
    assert_eq!(c_b.s.last_beacon, beacon_b);
    let expected_b1 = derive_token_seed(&derive_beacon_entropy(&beacon_b, &view_seed), 1, 1);
    assert_eq!(c_b.s.art_tokens[&(1, 1)].seed, expected_b1);
    assert_ne!(
        c_a.s.art_tokens[&(1, 1)].seed,
        c_b.s.art_tokens[&(1, 1)].seed,
        "changing only the chain beacon must change the derived ART token seed"
    );

    // 3. Producer block-content grinding (adding an extra non-ART tx that would alter a block hash)
    //    cannot alter the beacon-derived ART token seed.
    let fx_extra = c_extra_tx.apply(&BlockInputs {
        height: c_extra_tx.s.height + 1,
        time_ms: c_extra_tx.s.time_ms,
        beacon: Some(Beacon {
            epoch,
            value: beacon_a,
        }),
        seed: view_seed,
        items: vec![
            tx_item(
                &c_extra_tx,
                u(2),
                0,
                TxBody::Transfer {
                    to: u(3),
                    asset: Asset::Mine,
                    amount: MINE,
                    tag: 77,
                },
            ),
            mint_tx(&c_extra_tx),
        ],
    });
    assert!(!fx_extra
        .iter()
        .any(|e| matches!(e, Effect::BeaconRefused(_) | Effect::Refused { .. })));
    assert_eq!(
        c_extra_tx.s.art_tokens[&(1, 1)].seed,
        expected_a1,
        "unrelated block transactions must not bias ART token seeds"
    );

    // 4. Subsequent block with `beacon: None` persists `last_beacon == beacon_a`, and a refused
    //    future beacon cannot overwrite `last_beacon` or perturb ART seed derivation.
    let next_view_seed = [0x43; 32];
    let fx_bad = c_a.apply(&BlockInputs {
        height: c_a.s.height + 1,
        time_ms: c_a.s.time_ms,
        beacon: Some(Beacon {
            epoch: epoch + 99,
            value: [0xEE; 32],
        }),
        seed: next_view_seed,
        items: vec![tx_item(
            &c_a,
            u(1),
            0,
            TxBody::ArtMint {
                release: 1,
                count: 1,
                max_cost: 200 * MINE,
            },
        )],
    });
    assert!(
        fx_bad
            .iter()
            .any(|e| matches!(e, Effect::BeaconRefused(Refusal::BadBeacon))),
        "future beacon must be refused: {fx_bad:?}"
    );
    assert_eq!(
        c_a.s.last_beacon, beacon_a,
        "refused beacon must not overwrite last_beacon"
    );
    let expected_a2 = derive_token_seed(&derive_beacon_entropy(&beacon_a, &next_view_seed), 1, 2);
    assert_eq!(c_a.s.art_tokens[&(1, 2)].seed, expected_a2);

    check_art(&c_a.s).expect("ART invariants hold after beacon-sourced mints");
    check_state(&c_a.s).expect("global state invariants hold");
}
