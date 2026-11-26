//! Property & fuzz-style tests for ART bonding curves, once-per-block clearing, ART Business
//! Pool (`BusinessId(4)`), and executable invariants `A1–A8` + `C1–C10`.

mod common;

use common::*;
use mine_kernel::art::{
    art_pool_manifest, ArtAdmin, ArtReleaseSpec, ART_BUSINESS_ID, CURVE_EXPONENTIAL, CURVE_LINEAR,
    CURVE_RATIONAL_SIGMOID, DEFAULT_ARTIST_BURN_BPS, DEFAULT_ARTIST_MINT_BPS,
    DEFAULT_ARTIST_SECONDARY_BPS, DEFAULT_BURN_FEE_BPS, DEFAULT_MINT_FEE_BPS,
    DEFAULT_SECONDARY_FEE_BPS, EXP_R_STEP_RELEASE1, SIGMOID_HILL_N,
};
use mine_kernel::biz::{GatesEvidence, PayeeRef, PoolAdmin};
use mine_kernel::invariants::{check_art, check_block, check_state};
use mine_kernel::{apply, AccountId, Amount, BlockInputs, ChainInput, Item, Tx, TxBody, MINE};
use proptest::prelude::*;

const GATES: GatesEvidence = GatesEvidence {
    solvency: [1; 32],
    product_risk: [2; 32],
    authority: [3; 32],
};

#[derive(Clone, Debug)]
enum Action {
    /// Concurrent block of 1..=3 mints and/or burns.
    BatchMintBurn {
        mints: Vec<(u8, u8, u64)>, // (user_idx, count, max_cost_mine)
        burns: Vec<(u8, u64)>,     // (token_pick, min_proceeds_mine)
        seed_byte: u8,
    },
    Transfer {
        token_pick: u8,
        to_user: u8,
    },
    List {
        token_pick: u8,
        ask_mine: u64,
    },
    ListCurvePlus {
        token_pick: u8,
        premium_mine: u64,
    },
    Unlist {
        token_pick: u8,
    },
    /// Concurrent P2P Vickrey bids in one block.
    BatchBuy {
        token_pick: u8,
        bids: Vec<(u8, u64)>,
        seed_byte: u8,
    },
    TogglePause(bool),
    AdvanceDay,
    ClaimPool(u8),
    DrainArtist,
}

fn action_strategy() -> impl Strategy<Value = Action> {
    prop_oneof![
        4 => (
            prop::collection::vec((1u8..=4, 1u8..=4, 1u64..=10_000), 1..=3),
            prop::collection::vec((0u8..=31, 0u64..=2_000), 0..=2),
            any::<u8>(),
        ).prop_map(|(mints, burns, seed_byte)| Action::BatchMintBurn { mints, burns, seed_byte }),
        2 => (0u8..=31, 1u8..=4).prop_map(|(token_pick, to_user)| Action::Transfer { token_pick, to_user }),
        2 => (0u8..=31, 1u64..=2_000).prop_map(|(token_pick, ask_mine)| Action::List { token_pick, ask_mine }),
        2 => (0u8..=31, 0u64..=250).prop_map(|(token_pick, premium_mine)| Action::ListCurvePlus { token_pick, premium_mine }),
        1 => (0u8..=31).prop_map(|token_pick| Action::Unlist { token_pick }),
        3 => (
            0u8..=31,
            prop::collection::vec((1u8..=4, 1u64..=3_000), 1..=3),
            any::<u8>(),
        ).prop_map(|(token_pick, bids, seed_byte)| Action::BatchBuy { token_pick, bids, seed_byte }),
        1 => any::<bool>().prop_map(Action::TogglePause),
        2 => Just(Action::AdvanceDay),
        1 => (1u8..=4).prop_map(Action::ClaimPool),
        1 => Just(Action::DrainArtist),
    ]
}

fn setup_release(curve_kind: u8, max_active: u32, max_mints: u32) -> Chain {
    let mut c = Chain::settled();
    let mut m = art_pool_manifest(u(9));
    m.distribution_rule.min_sharing = 1;
    c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
        business: ART_BUSINESS_ID,
        call: Box::new(PoolAdmin::Propose { manifest: m }),
    })]);
    c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
        business: ART_BUSINESS_ID,
        call: Box::new(PoolAdmin::Qualify { gates: GATES }),
    })]);
    c.ok(vec![Item::Chain(ChainInput::PoolAdmin {
        business: ART_BUSINESS_ID,
        call: Box::new(PoolAdmin::Activate),
    })]);
    let (param_a, param_b) = match curve_kind {
        CURVE_LINEAR => (0, 0),
        CURVE_EXPONENTIAL => (EXP_R_STEP_RELEASE1, 0),
        CURVE_RATIONAL_SIGMOID => (u128::from(max_active / 2).max(1), SIGMOID_HILL_N),
        _ => unreachable!(),
    };
    let spec = ArtReleaseSpec {
        release_id: 1,
        artist: u(9),
        code_hash: [0x55; 32],
        curve_kind,
        p0: 100 * MINE,
        p_cap: 1_120 * MINE,
        param_a,
        param_b,
        max_active,
        max_mints,
        mint_fee_bps: DEFAULT_MINT_FEE_BPS,
        burn_fee_bps: DEFAULT_BURN_FEE_BPS,
        artist_mint_bps: DEFAULT_ARTIST_MINT_BPS,
        artist_burn_bps: DEFAULT_ARTIST_BURN_BPS,
        secondary_fee_bps: DEFAULT_SECONDARY_FEE_BPS,
        artist_secondary_bps: DEFAULT_ARTIST_SECONDARY_BPS,
        open_height: 0,
        reveal_delay_blocks: 1,
    };
    c.ok(vec![Item::Chain(ChainInput::ArtAdmin {
        call: ArtAdmin::AdmitRelease {
            spec: Box::new(spec),
        },
    })]);
    for _ in 0..3 {
        c.fund(&[(u(1), 15), (u(2), 15), (u(3), 15), (u(4), 15)]);
    }
    c
}

fn live_tokens(c: &Chain) -> Vec<(u32, AccountId)> {
    c.s.art_tokens
        .values()
        .filter(|t| !t.burned)
        .map(|t| (t.serial, t.owner))
        .collect()
}

fn listed_tokens(c: &Chain) -> Vec<u32> {
    c.s.art_tokens
        .values()
        .filter(|t| !t.burned && t.listed)
        .map(|t| t.serial)
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn random_art_sequences_preserve_a1_to_a8_and_c1_to_c10_and_full_exit(
        curve_kind in prop_oneof![Just(CURVE_LINEAR), Just(CURVE_EXPONENTIAL), Just(CURVE_RATIONAL_SIGMOID)],
        actions in prop::collection::vec(action_strategy(), 10..40),
    ) {
        let mut c = setup_release(curve_kind, 24, 48);
        let day_ms = c.s.params.day_epochs * c.s.params.epoch_ms;

        for action in actions {
            let before = c.s.clone();
            let mut time_ms = c.s.time_ms;
            let mut seed = [0x11; 32];
            let mut items = Vec::new();
            let mut nonces: std::collections::BTreeMap<AccountId, u64> = std::collections::BTreeMap::new();
            let mut push_tx = |c: &Chain, who: AccountId, body: TxBody| {
                let n = *nonces.entry(who).or_insert_with(|| c.nonce_of(who));
                nonces.insert(who, n + 1);
                items.push(Item::Tx(Tx { signer: who, nonce: n, body }));
            };

            match action {
                Action::BatchMintBurn { mints, burns, seed_byte } => {
                    seed = [seed_byte; 32];
                    let live = live_tokens(&c);
                    for (uid, count, max_m) in mints {
                        push_tx(
                            &c,
                            u(uid),
                            TxBody::ArtMint {
                                release: 1,
                                count,
                                max_cost: Amount::from(max_m) * MINE,
                            },
                        );
                    }
                    if !live.is_empty() {
                        for (pick, min_p) in burns {
                            let (serial, owner) = live[pick as usize % live.len()];
                            push_tx(
                                &c,
                                owner,
                                TxBody::ArtBurn {
                                    release: 1,
                                    serial,
                                    min_proceeds: Amount::from(min_p) * MINE,
                                },
                            );
                        }
                    }
                }
                Action::Transfer { token_pick, to_user } => {
                    let live = live_tokens(&c);
                    if !live.is_empty() {
                        let (serial, owner) = live[token_pick as usize % live.len()];
                        push_tx(&c, owner, TxBody::ArtTransfer { release: 1, serial, to: u(to_user) });
                    }
                }
                Action::List { token_pick, ask_mine } => {
                    let live = live_tokens(&c);
                    if !live.is_empty() {
                        let (serial, owner) = live[token_pick as usize % live.len()];
                        push_tx(&c, owner, TxBody::ArtList { release: 1, serial, ask: Amount::from(ask_mine) * MINE });
                    }
                }
                Action::ListCurvePlus { token_pick, premium_mine } => {
                    let live = live_tokens(&c);
                    if !live.is_empty() {
                        let (serial, owner) = live[token_pick as usize % live.len()];
                        push_tx(&c, owner, TxBody::ArtListCurvePlus { release: 1, serial, premium: Amount::from(premium_mine) * MINE });
                    }
                }
                Action::Unlist { token_pick } => {
                    let live = live_tokens(&c);
                    if !live.is_empty() {
                        let (serial, owner) = live[token_pick as usize % live.len()];
                        push_tx(&c, owner, TxBody::ArtUnlist { release: 1, serial });
                    }
                }
                Action::BatchBuy { token_pick, bids, seed_byte } => {
                    seed = [seed_byte; 32];
                    let listed = listed_tokens(&c);
                    if !listed.is_empty() {
                        let serial = listed[token_pick as usize % listed.len()];
                        for (uid, max_p) in bids {
                            push_tx(
                                &c,
                                u(uid),
                                TxBody::ArtBuy {
                                    release: 1,
                                    serial,
                                    max_price: Amount::from(max_p) * MINE,
                                },
                            );
                        }
                    }
                }
                Action::TogglePause(paused) => {
                    items.push(Item::Chain(ChainInput::ArtAdmin {
                        call: ArtAdmin::SetReleasePaused { release_id: 1, paused },
                    }));
                }
                Action::AdvanceDay => {
                    time_ms += day_ms;
                }
                Action::ClaimPool(uid) => {
                    push_tx(&c, u(uid), TxBody::PoolClaim { business: ART_BUSINESS_ID });
                }
                Action::DrainArtist => {
                    push_tx(
                        &c,
                        u(1),
                        TxBody::PoolPayPayable {
                            business: ART_BUSINESS_ID,
                            payee: PayeeRef::account(u(9)),
                        },
                    );
                }
            }

            let inputs = BlockInputs {
                height: c.s.height + 1,
                time_ms,
                beacon: None,
                seed,
                items,
            };
            let (after, fx) = apply(&c.s, &inputs);
            check_block(&before, &after, &fx).expect("block invariants A1-A8 and C1-C10 hold");
            c.s = after;
        }

        // Advance 1 block so any tokens committed on the last random step auto-reveal before full exit.
        c.block(vec![]);
        // Finally, unlist and burn EVERY remaining live edition and verify exact reserve == 0!
        let remaining = live_tokens(&c);
        for (serial, owner) in remaining {
            if c.s.art_tokens[&(1, serial)].listed {
                c.run(owner, TxBody::ArtUnlist { release: 1, serial });
            }
            c.run(owner, TxBody::ArtBurn { release: 1, serial, min_proceeds: 0 });
        }
        prop_assert_eq!(c.s.art_releases[&1].active_supply, 0);
        prop_assert_eq!(c.s.art_releases[&1].reserve, 0);
        // Owner ruling D-382: Release 1 routes 0 to any artist/founder account and 100% of fees to ART Holder Pool.
        prop_assert_eq!(c.s.biz_pools[&ART_BUSINESS_ID].payables_in, 0);
        prop_assert_eq!(c.s.biz_pools[&ART_BUSINESS_ID].payables_unpaid, 0);
        check_art(&c.s).expect("A1-A8 hold at empty reserve");
        check_state(&c.s).expect("global conservation holds");
    }

    #[test]
    fn concurrent_batch_mint_order_permutation_is_state_invariant(
        max_a in 150u64..=800,
        max_b in 150u64..=800,
        max_c in 150u64..=800,
        count_a in 1u8..=4,
        count_b in 1u8..=4,
        count_c in 1u8..=4,
        seed_byte in any::<u8>(),
    ) {
        let c1 = setup_release(CURVE_RATIONAL_SIGMOID, 32, 64);
        let c2 = setup_release(CURVE_RATIONAL_SIGMOID, 32, 64);
        let seed = [seed_byte; 32];
        let a = Item::Tx(Tx {
            signer: u(1),
            nonce: c1.nonce_of(u(1)),
            body: TxBody::ArtMint { release: 1, count: count_a, max_cost: Amount::from(max_a) * MINE },
        });
        let b = Item::Tx(Tx {
            signer: u(2),
            nonce: c1.nonce_of(u(2)),
            body: TxBody::ArtMint { release: 1, count: count_b, max_cost: Amount::from(max_b) * MINE },
        });
        let d = Item::Tx(Tx {
            signer: u(3),
            nonce: c1.nonce_of(u(3)),
            body: TxBody::ArtMint { release: 1, count: count_c, max_cost: Amount::from(max_c) * MINE },
        });
        let (s1, fx1) = apply(&c1.s, &BlockInputs {
            height: c1.s.height + 1,
            time_ms: c1.s.time_ms,
            beacon: None,
            seed,
            items: vec![a.clone(), b.clone(), d.clone()],
        });
        let (s2, fx2) = apply(&c2.s, &BlockInputs {
            height: c2.s.height + 1,
            time_ms: c2.s.time_ms,
            beacon: None,
            seed,
            items: vec![d, a, b],
        });
        prop_assert_eq!(s1, s2);
        prop_assert_eq!(fx1, fx2);
    }
}
