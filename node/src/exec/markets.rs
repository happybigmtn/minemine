//! Optional market calls committed into a fresh network's genesis identity.

use crate::codec::{Reader, Writer};
use crate::exec::{decode_chain_input, encode_chain_input};
use mine_core::{keccak256, parse_hex, Hash};
use mine_kernel::art::ArtAdmin;
use mine_kernel::biz::{IssuanceBasis, IssuanceTiming};
use mine_kernel::perp::{
    PayoutConvention, PerpCall, PerpIssuance, PerpRules, LAUNCH_MAINTENANCE_BPS,
    LAUNCH_POSITION_CAP,
};
use mine_kernel::underlier::{
    GapSamples, LiabilityBound, MarkTransform, NdfManifest, StaleLiqPolicy,
};
use mine_kernel::{
    AccountId, BusinessId, ChainInput, GameId, HousePredicate, Item, OddsSource, ProductId,
    QuotedMarket, SpotAsset, MINE, PERP_BUSINESS_ID,
};

const LAUNCH_MAX_LEVERAGE: u32 = 2;

/// Number of curated house markets in the ODDS v1 genesis slate (`docs/build/ODDS-GENESIS-SLATE.md`).
pub const ODDS_GENESIS_MARKET_COUNT: u32 = 20;

/// Returns the genesis `ChainInput` sequence that activates the shared protocol quoting vault,
/// NDF VWAP guard (eligible SPOT prints, volume floor, OI cap), HIP-2 0.3% SPOT ladder (3s),
/// per-market vault inventory caps, and all 20 curated ODDS v1 house markets.
pub fn launch_liquidity_rules_and_odds_slate() -> Vec<ChainInput> {
    let mut calls = Vec::with_capacity(48);
    // 1. Activate shared protocol vault: 20% published vault share, 50% of net fees to two-sided
    //    depth maker rebates (strictly <= 90% cap), remainder 50/50 product/MINE stakers, 0 burn.
    calls.push(ChainInput::VaultConfigure {
        vault_fee_bps: 2_000,
        maker_rebate_bps: 5_000,
    });
    // 2. Configure NDF VWAP guard: settle on eligible SPOT prints (vault + contracted makers
    //    excluded), 10,000 MINE daily volume floor, 50% OI cap of trailing 30d eligible spot volume.
    calls.push(ChainInput::NdfConfigureGuard {
        use_spot_vwap: true,
        daily_volume_floor_mine: 10_000 * MINE,
        oi_cap_bps: 5_000,
        trailing_window_days: 30,
    });
    // 3. Register per-market vault inventory caps for NDF, PERP, and SPOT (EDGE/MINE).
    calls.push(ChainInput::VaultRegisterMarket {
        market: QuotedMarket::Ndf,
        max_mine_inventory: 2_000_000 * MINE,
        max_base_inventory: 0,
        min_quote_mine: 100_000 * MINE,
    });
    calls.push(ChainInput::VaultRegisterMarket {
        market: QuotedMarket::Perp(ProductId(1)),
        max_mine_inventory: 2_000_000 * MINE,
        max_base_inventory: 0,
        min_quote_mine: 100_000 * MINE,
    });
    calls.push(ChainInput::VaultRegisterMarket {
        market: QuotedMarket::Spot(SpotAsset::Edge),
        max_mine_inventory: 2_000_000 * MINE,
        max_base_inventory: 2_000_000 * MINE,
        min_quote_mine: 100_000 * MINE,
    });
    // 4. Configure operator-free HIP-2 SPOT ladder: 0.3% geometric grid, 3-second refresh cadence.
    calls.push(ChainInput::SpotConfigureLadder {
        asset: SpotAsset::Edge,
        anchor_price: mine_kernel::params::PRICE_ONE,
        order_size_base: 500 * MINE,
        levels_per_side: 10,
        refresh_ms: mine_kernel::quoting_vault::HIP2_MIN_REFRESH_MS,
        fee_bps: 25,
        seed_mine: 500_000 * MINE,
    });
    // 5. Register caps and open all 20 curated ODDS v1 house markets (ODDS-GENESIS-SLATE.md).
    let house_games = [
        GameId(104), // Blackjack / Span
        GameId(102), // Craps / Ridge
        GameId(101), // Dragon Tiger
        GameId(100), // Roulette
        GameId(105), // Baccarat / Zenith
    ];
    let trade_until = 500_000u64;
    let resolve_by = 500_100u64;
    let per_odds_cap = 100_000 * MINE;
    let per_odds_seed = 50_000 * MINE;

    // Markets 01–05: RAKE/house seat finishes ahead (`returned > stake`).
    for (idx, &game) in house_games.iter().enumerate() {
        let id = (idx as u32) + 1;
        calls.push(ChainInput::VaultRegisterMarket {
            market: QuotedMarket::Odds(id),
            max_mine_inventory: per_odds_cap,
            max_base_inventory: per_odds_cap,
            min_quote_mine: per_odds_seed,
        });
        calls.push(ChainInput::OddsOpenMarket {
            id,
            source: OddsSource::HouseRound {
                round: 0,
                game,
                predicate: HousePredicate::FinishesAhead,
                excluded: Vec::new(),
            },
            trade_until_height: trade_until,
            resolve_by_height: resolve_by,
            taker_fee_bps: 100,
            vault_seed_mine: per_odds_seed,
        });
    }
    // Markets 06–10: RAKE/house seat returns less than half its stake (`2 * returned < stake`).
    for (idx, &game) in house_games.iter().enumerate() {
        let id = (idx as u32) + 6;
        calls.push(ChainInput::VaultRegisterMarket {
            market: QuotedMarket::Odds(id),
            max_mine_inventory: per_odds_cap,
            max_base_inventory: per_odds_cap,
            min_quote_mine: per_odds_seed,
        });
        calls.push(ChainInput::OddsOpenMarket {
            id,
            source: OddsSource::HouseRound {
                round: 0,
                game,
                predicate: HousePredicate::UnderHalfStake,
                excluded: Vec::new(),
            },
            trade_until_height: trade_until,
            resolve_by_height: resolve_by,
            taker_fee_bps: 100,
            vault_seed_mine: per_odds_seed,
        });
    }
    // Markets 11–16: MYTH fixtures 1..=6 (first seat wins the certified terminal match).
    for fixture in 1u32..=6 {
        let id = 10 + fixture;
        let mut seat_bytes = [0u8; 32];
        seat_bytes[31] = fixture as u8;
        calls.push(ChainInput::VaultRegisterMarket {
            market: QuotedMarket::Odds(id),
            max_mine_inventory: per_odds_cap,
            max_base_inventory: per_odds_cap,
            min_quote_mine: per_odds_seed,
        });
        calls.push(ChainInput::OddsOpenMarket {
            id,
            source: OddsSource::BizMatch {
                business: BusinessId(3),
                product: ProductId(1),
                match_id: u64::from(fixture),
                seat_account: AccountId(seat_bytes),
                excluded: Vec::new(),
            },
            trade_until_height: trade_until,
            resolve_by_height: resolve_by,
            taker_fee_bps: 100,
            vault_seed_mine: per_odds_seed,
        });
    }
    // Markets 17–20: Dated Season checkpoints 1..=3 and final Season winner (market 20).
    for cp in 1u32..=4 {
        let id = 16 + cp;
        let checkpoint_height = u64::from(cp) * 100_000;
        calls.push(ChainInput::VaultRegisterMarket {
            market: QuotedMarket::Odds(id),
            max_mine_inventory: per_odds_cap,
            max_base_inventory: per_odds_cap,
            min_quote_mine: per_odds_seed,
        });
        calls.push(ChainInput::OddsOpenMarket {
            id,
            source: OddsSource::SeasonCheckpoint {
                season_id: 1,
                checkpoint_height,
                is_final: cp == 4,
            },
            trade_until_height: checkpoint_height.saturating_sub(10),
            resolve_by_height: checkpoint_height,
            taker_fee_bps: 100,
            vault_seed_mine: per_odds_seed,
        });
    }
    calls
}

/// The cash-settled, MINE-margined listing selected by D-493.
pub fn launch_ndf_perp() -> ChainInput {
    ChainInput::Perp {
        call: Box::new(PerpCall::AdmitListing {
            business: PERP_BUSINESS_ID,
            product: ProductId(1),
            manifest: NdfManifest {
                first_contract: 1,
                max_obs_age_blocks: 30,
                gap_samples: GapSamples::CountAsObserved,
                transform: MarkTransform::BandedLive { band_bps: 45 },
                stale_liq_policy: StaleLiqPolicy::SuspendLiquidation,
                max_liquidations_per_block: 8,
                entry_bps: 45,
                exit_bps: 45,
                max_slippage_bps: 200,
                expiry_admission_cutoff: 30,
                max_liability: 200_000 * MINE,
                liability_bound: LiabilityBound::ProportionalMaxWin {
                    max_move_bps: 4_000,
                    max_win: 10_000 * MINE,
                },
                market_budget: 200_000 * MINE,
                aggregate_budget: 500_000 * MINE,
                max_leverage: LAUNCH_MAX_LEVERAGE,
                max_position_margin: LAUNCH_POSITION_CAP,
                max_position_notional: LAUNCH_POSITION_CAP,
                min_depth: 100 * MINE,
                gate_bps: 45,
                min_manip_cost: MINE / 10,
                // At 2×, liquidation is 200 bp away. D-224 bands live marks to 45 bp.
                worst_mark_gap_bps: 100,
                liquidation_buffer_bps: LAUNCH_MAINTENANCE_BPS,
            },
            rules: PerpRules {
                payout: Some(PayoutConvention::LinearReturn),
                issuance: Some(PerpIssuance {
                    timing: IssuanceTiming::AtSettle,
                    basis: IssuanceBasis::ExpectedCost,
                }),
                min_position_margin: 50 * MINE,
                admission_stop_trigger: 25,
                hold_bps: 0,
                vault_bps: 0,
                payee_bps: 0,
                payee: None,
                allow_increase: false,
                force_close_at_cutoff: true,
            },
            rules_hash: keccak256(b"draupnir/genesis/d493/mine-usdc-perp/v1"),
        }),
    }
}

/// Reviewed launch calls in the order in which genesis applies them.
#[derive(Debug)]
pub struct MarketLaunch {
    calls: Vec<ChainInput>,
}

impl MarketLaunch {
    /// Parses canonical chain input hex, one call per line.
    /// The built-in D-493 listing can also be named as `d493-mine-usdc-perp`.
    ///
    /// # Errors
    ///
    /// Refuses noncanonical calls, duplicate listings, and incomplete ART bundles.
    pub fn from_hex(text: &str) -> Result<Self, String> {
        let mut calls = Vec::new();
        let mut ndf_perp = false;
        let mut art = ArtStage::Admit;
        let mut meme = false;
        let mut liquidity_rules = false;
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            if line == "d493-liquidity-rules" {
                if liquidity_rules {
                    return Err(format!(
                        "market launch line {number}: duplicate d493-liquidity-rules"
                    ));
                }
                liquidity_rules = true;
                calls.extend(launch_liquidity_rules_and_odds_slate());
                continue;
            }
            let bytes = if line == "d493-mine-usdc-perp" {
                let mut encoded = Writer::default();
                encode_chain_input(&mut encoded, &launch_ndf_perp());
                encoded.0
            } else if line == "d495-meme" {
                let mut encoded = Writer::default();
                encode_chain_input(&mut encoded, &ChainInput::MemeLaunch);
                encoded.0
            } else {
                parse_hex(line)
                    .ok_or_else(|| format!("market launch line {number}: invalid hex"))?
            };
            let mut reader = Reader::new(&bytes);
            let call = decode_chain_input(&mut reader)
                .filter(|_| reader.done())
                .ok_or_else(|| format!("market launch line {number}: invalid chain input"))?;
            let mut canonical = Writer::default();
            encode_chain_input(&mut canonical, &call);
            if canonical.0 != bytes {
                return Err(format!(
                    "market launch line {number}: noncanonical chain input"
                ));
            }

            match &call {
                ChainInput::MemeLaunch if !meme => meme = true,
                ChainInput::Perp { call } if !ndf_perp => match call.as_ref() {
                    PerpCall::AdmitListing {
                        business,
                        product,
                        manifest,
                        ..
                    } if *business == PERP_BUSINESS_ID && *product == ProductId(1) => {
                        if !(1..=LAUNCH_MAX_LEVERAGE).contains(&manifest.max_leverage) {
                            return Err(format!(
                                "market launch line {number}: MINE/USDC PERP leverage must be 1–{LAUNCH_MAX_LEVERAGE}×"
                            ));
                        }
                        ndf_perp = true;
                    }
                    _ => {
                        return Err(format!(
                            "market launch line {number}: expected MINE/USDC PERP admission"
                        ))
                    }
                },
                ChainInput::ArtAdmin { call } => {
                    art = match (art, call) {
                        (ArtStage::Admit, ArtAdmin::AdmitRelease { spec })
                            if spec.release_id == 1 && spec.open_height <= 1 =>
                        {
                            ArtStage::Register
                        }
                        (ArtStage::Register, ArtAdmin::RegisterReleaseScript { script })
                            if script.release_id == 1 && script.dependency_ids.is_empty() =>
                        {
                            ArtStage::Upload {
                                next: 0,
                                count: script.chunk_count,
                            }
                        }
                        (
                            ArtStage::Upload { next, count },
                            ArtAdmin::UploadReleaseScriptChunk {
                                release_id: 1,
                                chunk_index,
                                ..
                            },
                        ) if *chunk_index == next && next < count => ArtStage::Upload {
                            next: next + 1,
                            count,
                        },
                        (
                            ArtStage::Upload { next, count },
                            ArtAdmin::SealReleaseScript { release_id: 1 },
                        ) if next == count && count > 0 => ArtStage::Sealed,
                        _ => {
                            return Err(format!(
                                "market launch line {number}: invalid ART bootstrap order"
                            ))
                        }
                    };
                }
                ChainInput::VaultConfigure { .. }
                | ChainInput::VaultRegisterMarket { .. }
                | ChainInput::VaultSetContractedMaker { .. }
                | ChainInput::SpotConfigureLadder { .. }
                | ChainInput::NdfConfigureGuard { .. }
                | ChainInput::OddsOpenMarket { .. }
                | ChainInput::OddsUpdateSeason { .. } => {}
                _ => {
                    return Err(format!(
                        "market launch line {number}: unsupported or duplicate call"
                    ))
                }
            }
            calls.push(call);
        }
        if calls.is_empty() {
            return Err("market launch file is empty".into());
        }
        if !matches!(art, ArtStage::Admit | ArtStage::Sealed) {
            return Err("market launch must seal ART Release 1".into());
        }
        Ok(Self { calls })
    }

    /// Parses genesis market launch lines (one canonical ChainInput hex or named bundle per line).
    ///
    /// # Errors
    ///
    /// Returns an error if any line contains embedded newlines, invalid calls, or incomplete ART
    /// bundles.
    pub fn from_lines(lines: &[String]) -> Result<Option<Self>, String> {
        if lines.is_empty() {
            return Ok(None);
        }
        for (i, line) in lines.iter().enumerate() {
            if line.contains('\n') || line.contains('\r') {
                return Err(format!(
                    "market launch line {}: must not contain line breaks",
                    i + 1
                ));
            }
        }
        Self::from_hex(&lines.join("\n")).map(Some)
    }

    /// Adds the planned calls to genesis bootstrap in execution order.
    pub fn append_to(self, bootstrap: &mut Vec<Item>) {
        bootstrap.extend(self.calls.into_iter().map(Item::Chain));
    }
}

fn market_call(item: &Item) -> Option<&ChainInput> {
    match item {
        Item::Chain(
            call @ (ChainInput::Perp { .. }
            | ChainInput::ArtAdmin { .. }
            | ChainInput::MemeLaunch
            | ChainInput::VaultConfigure { .. }
            | ChainInput::VaultRegisterMarket { .. }
            | ChainInput::VaultSetContractedMaker { .. }
            | ChainInput::SpotConfigureLadder { .. }
            | ChainInput::NdfConfigureGuard { .. }
            | ChainInput::OddsOpenMarket { .. }
            | ChainInput::OddsUpdateSeason { .. }),
        ) => Some(call),
        _ => None,
    }
}

pub(super) fn commitment(bootstrap: &[Item]) -> Option<Hash> {
    let mut calls = bootstrap.iter().filter_map(market_call).peekable();
    calls.peek()?;
    let mut sequence = Writer::default();
    if bootstrap.iter().filter_map(market_call).any(|call| {
        matches!(
            call,
            ChainInput::VaultConfigure { .. }
                | ChainInput::VaultRegisterMarket { .. }
                | ChainInput::SpotConfigureLadder { .. }
                | ChainInput::NdfConfigureGuard { .. }
                | ChainInput::OddsOpenMarket { .. }
        )
    }) {
        sequence.fixed(b"draupnir/genesis/markets/v4");
    } else if bootstrap
        .iter()
        .filter_map(market_call)
        .any(|call| matches!(call, ChainInput::MemeLaunch))
    {
        sequence.fixed(b"draupnir/genesis/markets/v3");
    } else if admits_forward_market(bootstrap) {
        sequence.fixed(b"draupnir/genesis/markets/v2");
    } else {
        sequence.fixed(b"draupnir/genesis/markets/v1");
    }
    for call in calls {
        let mut encoded = Writer::default();
        encode_chain_input(&mut encoded, call);
        sequence.bytes(&encoded.0);
    }
    Some(keccak256(&sequence.0))
}

pub(super) fn admits_forward_market(bootstrap: &[Item]) -> bool {
    bootstrap.iter().filter_map(market_call).any(|item| {
        matches!(item, ChainInput::Perp { call } if matches!(
            call.as_ref(),
            PerpCall::AdmitListing { business, product: ProductId(1), .. } if *business == PERP_BUSINESS_ID
        ))
    })
}

pub(super) fn art_artist(bootstrap: &[Item]) -> Option<AccountId> {
    bootstrap
        .iter()
        .filter_map(market_call)
        .find_map(|call| match call {
            ChainInput::ArtAdmin {
                call: ArtAdmin::AdmitRelease { spec },
            } if spec.release_id == 1 => Some(spec.artist),
            _ => None,
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArtStage {
    Admit,
    Register,
    Upload { next: u32, count: u32 },
    Sealed,
}
