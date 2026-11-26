//! The chain described as data (GDD section 11, "A machine-readable constitution"; 11A, "A
//! self-describing chain"): every parameter, the table layer's rules, the game catalogue with
//! the hash of each crate, the transaction schema, the refusal codes, and two hashes. The hash
//! of the rules is what a buy-in pins. The hash of the frozen rules covers only what section
//! 10.6 freezes from the first block.
use crate::wallet::WalletRules;
use mine_core::{hex, keccak256, Hash, Json};
use mine_kernel::{AccountId, Params};
use mine_table::{games, Rules};

fn amount(v: u128) -> Json {
    Json::from(v.to_string())
}

fn key(a: &AccountId) -> Json {
    Json::from(hex(&a.0))
}

/// The kernel's parameters that section 10.6 freezes from the first block.
pub fn frozen(p: &Params) -> Json {
    Json::obj([
        ("poolMine", amount(p.pool_mine)),
        ("perpHouseMine", amount(p.perp_house_mine)),
        ("spotLiquidityMine", amount(p.spot_liquidity_mine)),
        ("mmGuardMine", amount(p.mm_guard_mine)),
        ("botsGenesisMine", amount(p.bots_genesis_mine)),
        ("treasuryGenesisMine", amount(p.treasury_genesis_mine)),
        ("spotGenesisPoolMine", amount(p.spot_genesis_pool_mine)),
        ("gradTreasuryMine", amount(p.grad_treasury_mine)),
        ("perpLpTarget", amount(p.perp_lp_target)),
        ("perpKMin", amount(p.perp_k_min)),
        (
            "dailyFeeMintCapPerAccount",
            amount(p.daily_fee_mint_cap_per_account),
        ),
        ("thinDropMinDailyCap", amount(p.thin_drop_min_daily_cap)),
        (
            "thinDropFeeCapBps",
            Json::from(u32::from(p.thin_drop_fee_cap_bps)),
        ),
        (
            "preGradDailyFeeMintCap",
            amount(p.pre_grad_daily_fee_mint_cap),
        ),
        (
            "perpMarkDailyClampBps",
            Json::from(u32::from(p.perp_mark_daily_clamp_bps)),
        ),
        (
            "artBurnLockoutDays",
            Json::from(p.art_burn_lockout_days.to_string()),
        ),
        (
            "artRoyaltyEscrowDays",
            Json::from(p.art_royalty_escrow_days.to_string()),
        ),
        (
            "artCostBasisBurnCap",
            Json::Bool(p.art_cost_basis_burn_cap),
        ),
        (
            "dropGraduationEnabled",
            Json::Bool(p.drop_graduation_enabled),
        ),
        ("oddsActive", Json::Bool(p.odds_active)),
        ("veMinWeight", amount(p.ve_min_weight)),
        ("lpFeeShareBps", Json::from(p.lp_fee_share_bps as u32)),
        ("lpRewardWarmupEpochs", Json::from(p.lp_reward_warmup_epochs.to_string())),
        ("lossClaimMine", amount(p.loss_claim_mine)),
        ("season1PointsMine", amount(p.season1_points_mine)),
        ("feeMintTwapBps", Json::from(u32::from(p.fee_mint_twap_bps))),
        ("treasuryEqualCredit", Json::Bool(p.treasury_equal_credit)),
        ("feeRouterEnabled", Json::Bool(p.fee_router_enabled)),
        ("faucetTopUp", Json::Bool(p.faucet_top_up)),
        ("miningDailyCap", amount(p.mining_daily_cap)),
        ("miningStreakBoostBps", Json::from(p.mining_streak_boost_bps)),
        ("miningStreakDays", Json::from(p.mining_streak_days as u32)),
        ("effectiveMinedCap", amount(p.effective_mined_cap())),
        // The faucet's genesis reserve (D-418): part of the supply split, an advance on the
        // treasury's equal credit.
        ("faucetReserve", amount(p.faucet_reserve)),
        ("minedCap", amount(p.mined_cap)),
        ("epochPool", amount(p.epoch_pool)),
        ("halvingEpochs", Json::from(p.halving_epochs.to_string())),
        // D-469 / MINE V2 genesis-fixed economy parameters.
        ("fullCrowd", Json::from(p.full_crowd)),
        ("feeBurnBps", Json::from(p.fee_burn_bps)),
        (
            "receiptsNonTransferable",
            Json::Bool(p.receipts_non_transferable),
        ),
        (
            "treasuryHeldBackBps",
            Json::from(p.treasury_shares.held_back),
        ),
        ("minutes", Json::from(p.minutes)),
        (
            "creditAfterEpochs",
            Json::from(p.credit_after_epochs.to_string()),
        ),
        ("poolEmbers", amount(p.pool_embers)),
        ("bankEmbers", amount(p.bank_embers)),
        ("incentiveEmbers", amount(p.incentive_embers)),
        ("swapFeeBps", Json::from(p.swap_fee_bps)),
        ("backstopEpoch", Json::from(p.backstop_epoch.to_string())),
        (
            "rakeBps",
            Json::from(p.rake_burn_bps + p.rake_places_bps + p.rake_stakers_bps),
        ),
        ("rakeBurnBps", Json::from(p.rake_burn_bps)),
        ("actionFee", Json::from("0")),
        ("maxMonths", Json::from(p.max_months as u32)),
        ("monthDays", Json::from(p.month_days.to_string())),
        ("treasuryCapBps", Json::from(p.treasury_cap_bps)),
        ("placesAreEqualAndNeverBought", Json::Bool(true)),
    ])
}

/// The forward's parameters (GDD 9.5; `mine_kernel::ForwardParams`). A price is in 10^-12 USDC
/// for one MINE and a unit of notional is 10^-9 USDC.
pub fn forward(p: &Params) -> Json {
    let f = &p.forward;
    let n = |v: u64| Json::from(v.to_string());
    Json::obj([
        ("on", Json::Bool(f.on())),
        ("makerMine", amount(f.maker_mine)),
        ("bankMine", amount(f.bank_mine)),
        ("rewardMine", amount(f.reward_mine)),
        ("openPrice", amount(f.open_price)),
        ("feeBps", Json::from(p.swap_fee_bps)),
        ("stepFloors", Json::from(f.step_floors)),
        ("windowDays", Json::from(f.window_days)),
        ("depthBps", Json::from(f.depth_bps)),
        ("depthLeast", amount(f.depth_least)),
        ("depthMost", amount(f.depth_most)),
        ("depthDays", Json::from(f.depth_days)),
        ("makerMostBps", Json::from(f.maker_most_bps)),
        ("bankCalmBps", Json::from(f.bank_calm_bps)),
        ("bankBusyBps", Json::from(f.bank_busy_bps)),
        ("bankOwnCalmBps", Json::from(f.bank_own_calm_bps)),
        ("bankOwnBusyBps", Json::from(f.bank_own_busy_bps)),
        ("bankLeanBps", Json::from(f.bank_lean_bps)),
        ("bankLeanAtBps", Json::from(f.bank_lean_at_bps)),
        ("minTrade", amount(f.min_trade)),
        ("depthBandBps", Json::from(f.depth_band_bps)),
        ("depthBlocks", Json::from(f.depth_blocks)),
        ("openMs", n(f.open_ms)),
        ("dayMs", n(f.day_ms)),
        ("lifeDays", n(f.life_days)),
        ("bankBlocks", n(f.bank_blocks)),
        ("positionBps", Json::from(f.position_bps)),
        ("openCapBps", Json::from(f.open_cap_bps)),
        ("tradeCapBps", Json::from(f.trade_cap_bps)),
        ("kMin", amount(f.k_min)),
        // The whole supply a price is quoted against (GDD 9.1, decision 143): `all_mine` beside
        // the house's genesis allocation.
        ("allMine", amount(p.all_mine + p.house.allocation)),
    ])
}

/// Every parameter of the kernel.
pub fn params(p: &Params) -> Json {
    let s = &p.treasury_shares;
    Json::obj([
        ("frozen", frozen(p)),
        ("treasury", key(&p.keys.treasury)),
        ("faucetOperator", key(&p.keys.faucet_operator)),
        ("bots", Json::Arr(p.keys.bots.iter().map(key).collect())),
        ("fleet", Json::Arr(p.keys.fleet.iter().map(key).collect())),
        ("genesisMs", Json::from(p.genesis_ms.to_string())),
        ("epochMs", Json::from(p.epoch_ms.to_string())),
        ("dayEpochs", Json::from(p.day_epochs.to_string())),
        ("investorsMine", amount(p.investors_mine)),
        ("teamMine", amount(p.team_mine)),
        ("forward", forward(p)),
        (
            "mmGuard",
            Json::obj([
                ("enabled", Json::Bool(p.mm_guard.enabled)),
                (
                    "windowBlocks",
                    Json::from(p.mm_guard.window_blocks.to_string()),
                ),
                ("thresholdBps", Json::from(p.mm_guard.threshold_bps)),
                (
                    "liqClusterThresholdBps",
                    Json::from(p.mm_guard.liq_cluster_threshold_bps),
                ),
                (
                    "liqClusterBandBps",
                    Json::from(p.mm_guard.liq_cluster_band_bps),
                ),
                ("windowBudgetMine", amount(p.mm_guard.window_budget_mine)),
                (
                    "ndfWindowBudgetMine",
                    amount(p.mm_guard.ndf_window_budget_mine),
                ),
                (
                    "spotWindowBudgetMine",
                    amount(p.mm_guard.spot_window_budget_mine),
                ),
                ("maxTradeMine", amount(p.mm_guard.max_trade_mine)),
                (
                    "cooldownBlocks",
                    Json::from(p.mm_guard.cooldown_blocks.to_string()),
                ),
                (
                    "anchorStepClampBps",
                    Json::from(p.mm_guard.anchor_step_clamp_bps),
                ),
            ]),
        ),
        (
            "house",
            Json::obj([
                ("allocation", amount(p.house.allocation)),
                ("lpTarget", amount(p.house.lp_target)),
                ("tier2From", amount(p.house.tier2_from)),
                ("tier3From", amount(p.house.tier3_from)),
                ("floor", amount(p.house.floor)),
                ("kMin", amount(p.house.k_min)),
                ("bookBps", Json::from(p.house.book_bps)),
                ("longBookBps", Json::from(p.house.long_book_bps)),
                ("casinoHourBps", Json::from(p.house.casino_hour_bps)),
                ("tableHourBps", Json::from(p.house.table_hour_bps)),
                ("tableOpenBps", Json::from(p.house.table_open_bps)),
                ("openBps", Json::from(p.house.open_bps)),
                ("minStake", amount(p.house.min_stake)),
                ("games", Json::from(p.house.games)),
                ("roundMaxMs", Json::from(p.house.round_max_ms.to_string())),
                ("hourMs", Json::from(p.house.hour_ms.to_string())),
            ]),
        ),
        (
            "treasuryShares",
            Json::obj([
                ("places", Json::from(s.places)),
                ("bench", Json::from(s.bench)),
                ("fundedSeats", Json::from(s.funded_seats)),
                ("evidence", Json::from(s.evidence)),
                ("heldBack", Json::from(s.held_back)),
                ("faucet", Json::from(s.faucet)),
                ("bots", Json::from(s.bots)),
                ("marketReserve", Json::from(s.market_reserve)),
            ]),
        ),
        ("fleetStopBps", Json::from(p.fleet_stop_bps)),
        ("fleetStopDays", Json::from(p.fleet_stop_days)),
        ("fleetFaucetParts", Json::from(p.fleet_faucet_parts)),
        ("fleetBotsParts", Json::from(p.fleet_bots_parts)),
        ("faucetOpensAt", amount(p.faucet_opens_at)),
        ("tablesOpenAt", amount(p.tables_open_at)),
        (
            "stakingAfterDays",
            Json::from(p.staking_after_days.to_string()),
        ),
        ("firstGrant", amount(p.first_grant)),
        ("dailyLight", amount(p.daily_light)),
        ("firstGrantsADay", Json::from(p.first_grants_a_day)),
        ("dailyLightsADay", Json::from(p.daily_lights_a_day)),
        ("botsDailyBudget", amount(p.bots_daily_budget)),
        ("minNewAccount", amount(p.min_new_account)),
        ("evidenceBounty", amount(p.evidence_bounty)),
        (
            "tiers",
            Json::Arr(p.tiers.iter().map(|t| amount(*t)).collect()),
        ),
        ("minSeats", Json::from(p.min_seats as u32)),
        ("maxSeats", Json::from(p.max_seats as u32)),
        ("rakePlacesBps", Json::from(p.rake_places_bps)),
        ("rakeStakersBps", Json::from(p.rake_stakers_bps)),
        ("dustPerSeat", amount(p.dust_per_seat)),
        ("gapMs", Json::from(p.gap_ms.to_string())),
        ("tableMaxMs", Json::from(p.table_max_ms.to_string())),
        ("noticeDays", Json::from(p.notice_days.to_string())),
        ("creditKeepPpb", Json::from(p.credit_keep_ppb.to_string())),
        ("boostExtraBps", Json::from(p.boost_extra_bps)),
        ("bankCalmBps", Json::from(p.bank_calm_bps)),
        ("bankBusyBps", Json::from(p.bank_busy_bps)),
        ("bankFlipOneIn", Json::from(p.bank_flip_one_in as u32)),
        ("incentiveDays", Json::from(p.incentive_days.to_string())),
        ("newcomerCapBuyIns", Json::from(p.newcomer_cap_buy_ins)),
        ("inviteRewardBps", Json::from(p.invite_reward_bps)),
        ("inviteFromDay", Json::from(p.invite_from_day.to_string())),
        ("inviteToDay", Json::from(p.invite_to_day.to_string())),
        ("windowDays", Json::from(p.window_days.to_string())),
        (
            "bigBangMinDays",
            Json::from(p.big_bang_min_days.to_string()),
        ),
        ("targetPlaces", Json::from(p.target_places as u32)),
        ("generalLane", Json::from(p.general_lane)),
        ("playLane", Json::from(p.play_lane)),
        ("miningLane", Json::from(p.mining_lane)),
        ("generalAllowance", Json::from(p.general_allowance)),
        ("allowanceStep", amount(p.allowance_step)),
        ("allowanceExtraMost", Json::from(p.allowance_extra_most)),
        ("entersAMinute", Json::from(p.enters_a_minute)),
        ("leavesInTenMinutes", Json::from(p.leaves_in_ten_minutes)),
        ("waitingPerBlock", Json::from(p.waiting_per_block)),
        ("keysMost", Json::from(u32::from(p.keys_most))),
        ("keyDayBlocks", Json::from(p.key_day_blocks.to_string())),
        ("keyLifeBlocks", Json::from(p.key_life_blocks.to_string())),
        ("ownersMost", Json::from(u32::from(p.owners_most))),
        (
            "ownerWaitBlocks",
            Json::from(p.owner_wait_blocks.to_string()),
        ),
        ("ownerSpareAllowance", Json::from(p.owner_spare_allowance)),
        ("promptLimitBuyIns", Json::from(p.prompt_limit_buy_ins)),
        ("promptTipsBuyIns", Json::from(p.prompt_tips_buy_ins)),
        (
            "promptLifeBlocks",
            Json::from(p.prompt_life_blocks.to_string()),
        ),
    ])
}

/// The game catalogue: each game's rules as text and the hash of its crate's source.
pub fn catalogue() -> Json {
    Json::Arr(
        games::catalogue()
            .iter()
            .map(|g| {
                Json::obj([
                    ("id", Json::from(g.id.0)),
                    ("name", Json::from(g.name)),
                    ("pitch", Json::from(g.pitch)),
                    ("minSeats", Json::from(g.seats.0)),
                    ("maxSeats", Json::from(g.seats.1)),
                    ("openings", Json::from(g.openings)),
                    ("worstRound", Json::Int(g.worst_round)),
                    ("rules", Json::from(g.rules)),
                    ("crateHash", Json::from(g.source_hash)),
                ])
            })
            .collect(),
    )
}

/// What the node itself adds to the rules: the quotas that are rules (GDD 10.3: "How much one
/// account may ask of a gateway is in the chain's rules").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeRules {
    /// Play calls one account may have in one block.
    pub play_per_account_per_block: u32,
    /// Transactions one account may send a gateway in ten seconds.
    pub submits_per_ten_seconds: u32,
    /// Reads one connection may ask a gateway for in ten seconds.
    pub reads_per_ten_seconds: u32,
    /// Blocks a key ceremony's dealers have to finalize their logs in.
    pub ceremony_blocks: u64,
    /// Blocks between a ceremony's result and the height at which the new key takes over.
    pub takeover_blocks: u64,
    /// The steps of the stand-in delay.
    pub delay_steps: u32,
    /// Squarings in a minute's piece of mining work (GDD 9.1: sized for most of a phone's
    /// minute; waits on a real phone).
    pub piece_squarings: u64,
    /// Squarings in the hourly beacon's delay.
    pub beacon_squarings: u64,
    /// How many of an account's claimed minutes of an hour the lot picks to be proven.
    pub checks: u32,
    /// How long after a minute's end its claims are still taken: the first block at least
    /// this long after the end fixes the minute's list (`docs/build/MINING-CHAIN.md`, 2).
    pub claim_grace_ms: u64,
    /// The least time between an hour's beacon landing and the hour's check: the time
    /// accounts have to answer their lot.
    pub proving_ms: u64,
    /// The mining lane: claims in one block. A block with more is invalid.
    pub claims_per_block: u32,
    /// Claims taken for one minute: 10,000, the most that was measured. The block that fixes a
    /// minute's list costs the kernel about 19 microseconds an account, so at this many it
    /// takes about as long as a block's interval (`docs/build/MINING-CHAIN.md`, 6).
    pub claims_per_minute: u32,
    /// Of those, claims from accounts that have not yet passed a check.
    pub newcomer_claims_per_minute: u32,
    /// Answers to the lot in one block: each is a few proofs to check.
    pub answers_per_block: u32,
    /// Passkeys' signatures in one block (`Tx::passkey_checks`). A block with more is invalid.
    pub passkeys_per_block: u32,
    /// Poker Bayer-Groth ZK shuffle verifications in one block (`Tx::is_poker_shuffle`, `AUD-06`).
    /// Caps per-block BLS12-381 MSM execution well under the 200 ms consensus budget.
    pub poker_shuffles_per_block: u32,
}

impl NodeRules {
    /// The figures a chain starts with (D-303; `docs/build/MINE-EPOCH-STUDY.md` §8):
    /// 20-minute mining epochs with `checks = 2`, `proving_ms = 10 min`, `answers_per_block = 24`,
    /// and unchanged 36M beacon delay.
    pub const fn settled() -> NodeRules {
        NodeRules {
            play_per_account_per_block: 16,
            submits_per_ten_seconds: 100,
            reads_per_ten_seconds: 200,
            ceremony_blocks: 100,
            takeover_blocks: 40,
            delay_steps: 200_000,
            piece_squarings: 4_950_000,
            beacon_squarings: 36_000_000,
            checks: 2,
            claim_grace_ms: 5_000,
            proving_ms: 10 * 60_000,
            claims_per_block: 2_000,
            claims_per_minute: 10_000,
            newcomer_claims_per_minute: 500,
            answers_per_block: 24,
            passkeys_per_block: 100,
            poker_shuffles_per_block: 2,
        }
    }

    /// 20-minute mining epochs: the active settled default (D-303).
    pub const fn settled_20min() -> NodeRules {
        NodeRules::settled()
    }

    /// Ready profile (`docs/build/MINE-EPOCH-STUDY.md`) for 10-minute epochs once the proof relay
    /// ships: `checks = 2`, `proving_ms = 5 min` (beacon ~1.5 min + 8.5 min effective window at
    /// `credit_after_epochs = 2`), `answers_per_block = 24`, unchanged 36M beacon delay.
    pub const fn settled_10min() -> NodeRules {
        NodeRules {
            checks: 2,
            proving_ms: 5 * 60_000,
            answers_per_block: 24,
            ..NodeRules::settled()
        }
    }

    /// Legacy 60-minute (hourly) profile preserved for comparative study tests.
    pub const fn settled_hourly() -> NodeRules {
        NodeRules {
            checks: 3,
            proving_ms: 30 * 60_000,
            answers_per_block: 16,
            ..NodeRules::settled()
        }
    }

    fn to_json(self) -> Json {
        Json::obj([
            (
                "playPerAccountPerBlock",
                Json::from(self.play_per_account_per_block),
            ),
            (
                "submitsPerTenSeconds",
                Json::from(self.submits_per_ten_seconds),
            ),
            ("readsPerTenSeconds", Json::from(self.reads_per_ten_seconds)),
            (
                "ceremonyBlocks",
                Json::from(self.ceremony_blocks.to_string()),
            ),
            (
                "takeoverBlocks",
                Json::from(self.takeover_blocks.to_string()),
            ),
            ("delaySteps", Json::from(self.delay_steps)),
            (
                "pieceSquarings",
                Json::from(self.piece_squarings.to_string()),
            ),
            (
                "beaconSquarings",
                Json::from(self.beacon_squarings.to_string()),
            ),
            ("checks", Json::from(self.checks)),
            ("claimGraceMs", Json::from(self.claim_grace_ms.to_string())),
            ("provingMs", Json::from(self.proving_ms.to_string())),
            ("claimsPerBlock", Json::from(self.claims_per_block)),
            ("claimsPerMinute", Json::from(self.claims_per_minute)),
            (
                "newcomerClaimsPerMinute",
                Json::from(self.newcomer_claims_per_minute),
            ),
            ("answersPerBlock", Json::from(self.answers_per_block)),
            ("passkeysPerBlock", Json::from(self.passkeys_per_block)),
            (
                "pokerShufflesPerBlock",
                Json::from(self.poker_shuffles_per_block),
            ),
        ])
    }
}

/// Which sites' passkeys may own an account (`wallet.rs`).
pub fn wallet(w: &WalletRules) -> Json {
    Json::obj([
        (
            "rpIds",
            Json::Arr(w.rp_ids.iter().map(|rp| Json::from(rp.as_str())).collect()),
        ),
        (
            "origins",
            Json::Arr(
                w.origins
                    .iter()
                    .map(|(rp, origin)| {
                        Json::obj([
                            ("rp", Json::from(u32::from(*rp))),
                            ("origin", Json::from(origin.as_str())),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("uvRequired", Json::Bool(w.uv_required)),
    ])
}

/// The rules a buy-in pins: the kernel's parameters, the table layer's rules, the node's rules,
/// the wallet's and the catalogue. The engine's source hash is part of it.
pub fn rules(p: &Params, table: &Rules, node: NodeRules, w: &WalletRules) -> Json {
    Json::obj([
        ("params", params(p)),
        ("tables", table.to_json()),
        ("node", node.to_json()),
        ("wallet", wallet(w)),
        ("games", catalogue()),
        ("casino", casino()),
        ("engineHash", Json::from(games::ENGINE_SOURCE_HASH)),
    ])
}

/// The casino's games for agents and pages (`docs/build/HOUSE-API.md`): each one's bets with what
/// they pay and their exact C per unit, and the engine they were vendored from.
pub fn casino() -> Json {
    Json::obj([
        (
            "engine",
            Json::obj([
                ("repository", Json::from(mine_edge_rules::SOURCE_REPOSITORY)),
                ("commit", Json::from(mine_edge_rules::SOURCE_COMMIT)),
            ]),
        ),
        (
            "games",
            Json::Arr(
                mine_house::GAMES
                    .iter()
                    .map(|g| mine_house::view::catalogue(*g))
                    .collect(),
            ),
        ),
        (
            "jackpot",
            Json::obj([
                ("rule", Json::from("a book at a game whose catalogue declares a jackpot pays feedBps/10000 of its stake on top, which earns no EDGE; when it settles, delta = feed less reserveBps of it goes to the pool and wins it with chance delta / (ceiling - balance), drawn from the settling step's seed at step 2^32 - 1; a win pays the pool with delta; the next pool starts from the reserve, at most start; a game that ends pays its pool by its end rule, never to the house")),
                ("mostFeedBps", Json::from(u32::from(mine_kernel::jackpot::MOST_FEED_BPS))),
                ("lastPlayers", Json::from(mine_kernel::jackpot::LAST as u32)),
            ]),
        ),
        (
            "social",
            Json::obj([
                ("hearth", Json::from("hearthTake pays min(C today, net loss today - C today) - taken today, while down against the house on the day by more than C, at most the Hearth's balance; a day is from one daily close to the next")),
                ("presentMs", Json::from(mine_house::state::PRESENT_MS as u32)),
                ("tipTag", Json::from("a transfer of MINE whose tag is 2^63 + game is a tip at that casino game")),
            ]),
        ),
    ])
}

/// The hash a buy-in pins.
pub fn rules_hash(p: &Params, table: &Rules, node: NodeRules, w: &WalletRules) -> Hash {
    keccak256(rules(p, table, node, w).canonical().as_bytes())
}

/// The hash of the frozen rules.
pub fn frozen_hash(p: &Params) -> Hash {
    keccak256(frozen(p).canonical().as_bytes())
}

/// The transaction schema: every call, its tag byte and its fields in the order they are
/// written. Integers are big-endian; `bytes` and `text` carry a four-byte count first.
pub fn schema() -> Json {
    let call = |tag: u32, name: &str, lane: &str, fields: &str| {
        Json::obj([
            ("tag", Json::from(tag)),
            ("name", Json::from(name)),
            ("lane", Json::from(lane)),
            ("fields", Json::from(fields)),
        ])
    };
    Json::obj([
        ("tx", Json::from("signer:32 nonce:u64 call signature:64")),
        ("signed", Json::from("ed25519 under namespace DRAUPNIR_TX over chainId:32 signer:32 nonce:u64 call")),
        ("sessionTx", Json::from("signer:32 nonce:u64 0x20 sessionKey:32 call signature:64; signer is the account acted for, nonce the session key's own, and the signature the session key's")),
        ("sessionSigned", Json::from("ed25519 under namespace DRAUPNIR_TX over chainId:32 signer:32 nonce:u64 0x20 sessionKey:32 call")),
        ("untilTx", Json::from("any form may carry 0x22 until:u64 just before the call (after a session key or an owner's proof): the last height it may land at; it is signed, after the same place, in every form's signed bytes; a block past it refuses the transaction node/expired before its nonce counts. Without it a transaction may land at any height")),
        ("ownerTx", Json::from("signer:32 nonce:u64 0x21 proof call signature:64; signer is the account acted for and nonce the account's own. proof is 0x01 key:32 (a plain ed25519 key; the signature is its) or 0x02 key:33 authData:bytes clientData:bytes (a passkey: its compressed P-256 key and a WebAuthn assertion; the signature is r:32 s:32 with s in the lower half)")),
        ("ownerSigned", Json::from("a plain key: ed25519 under namespace DRAUPNIR_OWNER over chainId:32 signer:32 nonce:u64 call. A passkey: an assertion whose challenge is sha256(0x0E \"DRAUPNIR_OWNER\" chainId:32 signer:32 nonce:u64 call); ECDSA P-256 with SHA-256 over authData sha256(clientData)")),
        ("passkeyAccount", Json::from("sha256(0x10 \"DRAUPNIR_PASSKEY\" key:33): the account a passkey names by itself")),
        ("clientData", Json::from("exactly {\"type\":\"webauthn.get\",\"challenge\":\"<43 characters of base64url>\",\"origin\":\"<a listed origin>\" followed by } or by ,\"crossOrigin\":false and then } or , and anything that does not begin \"topOrigin\" and ends in }")),
        ("scopes", Json::from("bits: 1 play (enter and leave a public lobby, act, open, a round's delay), 2 mine (claim, answer, beacon), 4 trade (swap, a waiting swap that does not stake, cancel), 8 tip (a transfer of MINE inside the daily tip allowance)")),
        ("block", Json::from("parent:32 height:u64 term:u64 view:u64 parentView:u64 timestamp:u64 leader:32 seeds:count*bytes stateRoot:32 txs:count*tx")),
        ("digest", Json::from("sha256 of the bytes")),
        (
            "calls",
            Json::Arr(vec![
                call(0, "kernel", "general or play", "body: see kernelBodies"),
                call(1, "enter", "play", "tier:u8 room:u64 commitRounds:32 commitCards:32 pinnedRulesHash:32"),
                call(11, "enterGame", "play", "tier:u8 room:u64 commitRounds:32 commitCards:32 pinnedRulesHash:32 game:u32"),
                call(2, "act", "play", "table:u64 seq:u64 action:text (canonical JSON)"),
                call(3, "open", "play", "table:u64 round:u32 link:32"),
                call(4, "delay", "chain", "table:u64 round:u32 value:32 proof:bytes"),
                call(5, "register", "chain", "account:32 host:u32 country:2 gateway:text"),
                call(6, "update", "chain", "host:u32 country:2 gateway:text"),
                call(7, "probe", "chain", "target:32 upBps:u16 rttMs:u32"),
                call(8, "vote", "chain", "motion:bytes"),
                call(9, "dealerLog", "chain", "round:u64 log:bytes"),
                call(15, "claim", "mining", "minute:u64 commitment:32; the signer is the account; nonce 0"),
                call(16, "answer", "answers", "hour:u64 account:32 proven:count*(minute:u8 output:256 proof:256), in the lot's order; from anyone; nonce 0"),
                call(17, "beacon", "chain", "hour:u64 output:256 proof:256; from anyone; nonce 0"),
                call(18, "addOwner", "general", "owner:(kind:u8 key) expires:u64 accept; only an owner of the signer's account sends it, in a block no higher than expires, and accept is the agreement of the owner being added: for a plain key (kind 1) its ed25519 signature:64 under namespace DRAUPNIR_ACCEPT over chainId:32 signer:32 expires:u64; for a passkey (kind 2) authData:bytes clientData:bytes signature:64, an assertion whose challenge is sha256(0x0F \"DRAUPNIR_ACCEPT\" chainId:32 signer:32 expires:u64). Holds after ownerWaitBlocks"),
                call(24, "admin", "chain", "op:u8 payload; 0 proposal:bytes, 1 approve proposalId:32, 2 cancel proposalId:32; direct genesis Ed25519 signer, nonce 0, mandatory until"),
                call(10, "handoff", "chain", "handoff:bytes"),
                call(20, "houseBet", "play", "game:u32 bets:count*(kind:u64 amount:u128); a casino book against the house (docs/build/HOUSE-API.md): game and kind from casino[].bets, each amount at least leastBet and a whole number of quantum, no kind twice; the node quotes it and the kernel admits it whole or refuses it whole; counted"),
                call(23, "houseJoin", "play", "game:u32 hand:u64 bets:count*(kind:u64 amount:u128); a casino book that joins the signer's open hand at a game whose rounds are hands (Ridge: bets placed between rolls of a shooter's hand; no bonus bet, a Pass Line or Don't Pass only on a come-out), after the hand's first roll and before its end; checked, quoted, priced and admitted as houseBet is, with A1 and its long-shot rule judged over the hand's open books; its round takes every later roll of the hand; counted"),
                call(21, "houseAct", "play", "round:u64 step:u32 action:u8; a choice in an open casino round at the step it waits at, checked by its game's rules and drawn from the seed of the view after its block; a choice that adds to the stake locks it from the round's own account; a choice that moves a hand (Ridge's roll, 0) moves every open round of the hand, drawn once under the hand; Ridge takes 0 roll, 64+i take down, 128+i odds, 176+i PRESS, 254 idle; nonce 0"),
                call(22, "houseGlow", "play", "to:32 game:u32 seq:u64 (any number, so that two gifts are two transactions); a gift of glow, moving no MINE, to an account present at the same casino game as the signer (each with a book accepted or settled there in the last 120 s); kept in B+q (the pair's count) and B+w (the receiver's inbox); nonce 0"),
            ]),
        ),
        (
            "kernelBodies",
            Json::Arr(
                [
                    "0 transfer to:32 asset:u8 amount:u128 tag:u64",
                    "1 invite to:32 amount:u128",
                    "2 faucetGrant to:32 daily:bool",
                    "3 enter tier:u8 room:u64 (use call 1 instead: a bare kernel enter commits nothing and is refused)",
                    "4 leave tier:u8 room:u64",
                    "5 delegate key:32 budget:u128 expiresEpoch:u64 agentBps:u16",
                    "6 revoke key:32",
                    "7 stake amount:u128 months:u8",
                    "8 unstake amount:u128",
                    "9 chooseTerm months:u8",
                    "10 extendLock months:u8",
                    "11 swap sell:u8 amount:u128 minOut:u128",
                    "12 setWaiting sell:u8 amount:u128 minOut:u128 thenStake:bool",
                    "13 cancelWaiting",
                    "14 instruct miningStakeBps:u16 miningSwapBps:u16 winStakeBps:u16 winSwapBps:u16 winSendBps:u16 winSendTo:opt32 embers:u8 embersThenStake:bool embersLevel:u128 stakeMonths:u8",
                    "15 authorise by:u8 (0: the signature of an owner of the account on this transaction) key:32 scope:u8 limit:u128 tips:u128 expires:u64; only an owner; from a passkey the limit, the tips and the expiry are held to the prompt's ceilings",
                    "16 revokeKey by:u8 (0, as in authorise) key:32; only an owner",
                    "17 addOwner owner:(kind:u8 key) where kind 1 is a plain ed25519 key:32 and kind 2 a passkey's compressed P-256 key:33 (use call 18 instead: a bare kernel addOwner carries no agreement of the owner added and is refused)",
                    "18 removeOwner owner:(kind:u8 key); only an owner; holds after ownerWaitBlocks; never the last owner",
                    "19 cancelOwnerChange; only an owner; drops the waiting change, unless it removes this owner or a stronger owner asked for it",
                    "20 authoriseLater key:32 scope:u8 limit:u128 tips:u128 expires:u64; only an owner; authorised after ownerWaitBlocks, on any terms a key may have",
                    "25 houseBet round:u64 game:u32 stake:u128 mostStake:u128 maxProfit:u128 cost:u128 costFrac:u128 long:bool shared:(0 | 1 id:u64) returns:(count:u32 then u128 each, one per outcome of a shared round's draw; none alone) feed:u128 (use call 20 instead: a bare kernel book carries no bets and is refused)",
                    "26 houseClaim; the MINE the reward index has accrued to the account's EDGE; general lane",
                    "27 hearthGive amount:u128; ordinary MINE given to the Hearth; general lane",
                    "28 hearthTake; while the account is down against the house on the day, takes min(the expected cost it paid today, its net loss today) less what it took today, at most what the Hearth holds; general lane",
                    "35 houseFund amount:u128; voluntary ordinary MINE backing for the EDGE house vault, draining queued claims FIFO; general lane",
                    "36 fwdFund amount:u128; voluntary ordinary MINE backing for the NDF house vault, draining queued claims FIFO; general lane",
                    "37 fwdHouseOpen id:u64 side:u8 margin:u128 maxProfit:u128; opens a capped-exposure house-backed NDF obligation; general lane",
                    "50 custody operation:u8 fields (MINE Token Standard v1)",
                    "80 artListCurvePlus release:u32 serial:u32 premium:u128; trade lane",
                    "81 spotClaimLpRewards asset:(0 Edge | 1 Biz business:32); trade lane",
                    "82 gradCommitAsk asset:(0 Edge | 1 Biz business:32) commitHash:32 lockQty:u128; general lane",
                    "83 gradRevealAsk asset:(0 Edge | 1 Biz business:32) askPrice:u128 qty:u128 salt:32; general lane",
                    "84 memeOpenAuction ticker:text openingBidWei:u128; trade lane",
                    "85 memeBid ticker:text bidWei:u128; trade lane",
                    "86 memeFinalizeAuction ticker:text; trade lane",
                    "87 memeTickerSwap ticker:text side:u8 amount:u128 minOut:u128; trade lane",
                    "88 claimSeason1Points index:u32 amount:u128 proof:count*32; general lane",
                ]
                .into_iter()
                .map(Json::from)
                .collect(),
            ),
        ),
        (
            "leaves",
            Json::Arr(
                [
                    "ka+account:32 -> nonce:u64 mine:u128 bound:u128 embers:u128 credits:u128 ...",
                    "ks+account:32 -> staked:u128 leaving:u128 leaveDay:u64 months:u8 lockEndDay:u64",
                    "kh+tier:u8+room:u64+key:32 -> a held buy-in",
                    "kt+table:u64 -> a seated table's pool and payees",
                    "ke+key:32 -> a delegation",
                    "kk+account:32 -> version:u8 (1) authoriser:u8 (0: the owner the account is named by; 2: its written owners, which follow as count:u8 owners, then waiting:u8 (0 nothing, 1 add owner, 2 remove owner, 3 grant key:32 scope:u8 limit:u128 tips:u128 expires:u64) and, if something waits, lands:u64 by:owner) floor:u64 promptedDay:u64 promptedSpent:u128 promptedTipped:u128 spareEpoch:u64 spare:u32 keys:count*(key:32 scope:u8 limit:u128 tips:u128 expires:u64 nonce:u64 day:u64 spent:u128 tipped:u128 generalEpoch:u64 general:u32 prompted:bool)",
                    "kw+account:32 -> a waiting swap",
                    "kr+kind:u8+account:32 -> a day's rake by account",
                    "kG -> the rule-bound MM rebalancing guard: window windowUsed totalActions totalVolumeMine ndfBuy ndfSell spotInventory venues",
                    "kg -> the kernel's globals",
                    "kC+account:32 -> custody v1: policy, main quorum, pending proposals, and spend ledger",
                    "kb -> the house: cash retained allocation won paid queueDebt:u128 queueHead queueTail:u64 openProfit:u128 nextRound:u64 dayWon dayLost:u128 closed:u64 eligibleEdge issuedEdge index carry committed claimed:u128 games:u32 hour:u64 hourProfit:u128 status:u8",
                    "kQ+entry:u64 -> a waiting NDF house winner: account:32 owed:u128 round:u64",
                    "kO+id:u64 -> an open NDF house obligation: account:32 side:u8 contract:u32 margin:u128 maxProfit:u128 openedMs:u64",
                    "kq+round:u64 -> an open casino book's money: account:32 game:u32 stake mostStake maxProfit cost costFrac:u128 openedMs:u64 decided:bool shared:(0 | 1 id:u64) long:bool feed:u128, then for a book that joined a hand 1 hand:u64",
                    "ky+game:u32 -> a casino game's jackpot pool, apart from the house: feedBps reserveBps:u16 ceiling start:u128 end:(0 draw | 1 roll game:u32) balance reserve fed rolledIn won ended:u128 wins:u64 last:count*(account:32 fed:u128); a book feeding delta to it wins it with chance delta / (ceiling - balance)",
                    "kv+account:32 -> an account's casino day: day:u64 staked returned cost costFrac taken:u128; a leaf of another day than kb's closed counts as zero",
                    "ki -> the Hearth: balance given taken:u128 gifts takes:u64",
                    "kj+id:u64 -> an open shared round's exposure: game:u32 exposure:u128 books:u32 long:bool won lost:u128 staked:u128 returns:(count:u32 then u128 each, one per outcome)",
                    "kx+entry:u64 -> a waiting winner: account:32 owed:u128 round:u64",
                    "ko+game:u32 -> a casino game's exposure: open:u128 hour:u64 hourProfit:u128",
                    "kc+account:32 -> an account's EDGE as stored: pending:count*(day:u64 units:u128) eligible frac checkpoint accrued accruedFrac claimed:u128; settle it to the last close by the closes' indexes (kd)",
                    "kn+day:u64 -> EDGE finalized that day, not yet eligible: u128",
                    "kd+day:u64 -> the reward index after that day's close: u128",
                    "B+g -> the casino layer's next round:u64, then the pools whose game ended waiting for their final draw: count:u32 (game:u32 term:u64 view:u64)",
                    "B+p+account:32 -> an account's presence: game:u32 acceptedMs acceptedHeight settledHeight seenMs:u64",
                    "B+w+account:32 -> the gifts of glow an account received, newest first: count:u32 (from:32 game:u32 height:u64)",
                    "B+q+from:32+to:32 -> the gifts of glow from one account to another: count height:u64",
                    "B+r+round:u64 -> an open casino round: its bets, its quote, its stake now, its steps, what it has shown (never an outcome to come), the choice waiting, its shared round, the id of its book's transaction, its stage, what it drew once decided, then the session key that sent its book (0, or 1 key:32; only it or the account's own key may raise the round) and its strikes (count:u8 multiple:u32 each, one per table of its game's lightning, 1 for not struck), then its hand (0, or 1 hand:u64)",
                    "B+k+hand:u64 -> an open hand (Ridge: a shooter's hand): id:u64 account:32 game:u32 beganMs beganHeight:u64 events:bytes (every roll, in order) rounds:count*(round:u64) pending:(0 | 1 term:u64 view:u64 choice:u8) over:bool until:(0 | 1 ms:u64)",
                    "B+f+account:32 -> an account's last finished hand, as B+k",
                    "B+s+id:u64 -> an open shared round: game, its books, its exposure, its window or the view whose seed draws it",
                    "B+a+account:32+game:u32 -> an account's casino totals at a game: rounds:u64 staked returned edge:u128",
                    "B+l+account:32 -> an account's last settled casino rounds, each with the id of its book's transaction, ending with its strikes (count:u8 multiple:u32 each; its returns carry them)",
                    "B+t+game:u32 -> a game's ledger: all time rounds:u64 staked returned edge:u128, the day:u64, that day's rounds staked returned edge",
                    "B+d -> the house's day across every game: day:u64, its books (rounds staked returned edge), won lost:u128, accounts:u32, 11 bands of net result:u32, the largest win and loss (amount:u128 game:u32), equity:u128",
                    "B+h -> the closes: days:u64, all their books, won lost holders house retained:u128, then the last 60 days, each day, books, won lost, players:u32, equity earnings house holders retained index eligible:u128",
                    "B+e+account:32 -> an account's EDGE by the day its books earned it: before:u128, then its last 30 days with play, count:u32 (day:u64 edge:u128)",
                    "T+t+table:u64 -> a table's heat, as canonical JSON",
                    "T+l+tier:u8+room:u64 -> a lobby",
                    "T+r+account:32 -> a rating",
                    "T+g -> the table layer's counters",
                    "R -> the registry",
                    "kS+asset:5+r+account:32 -> permissionless SPOT LP reward state",
                    "C -> the open key ceremony",
                    "S -> the recent seeds",
                    "H -> the head: height, term, view, time, queued chain inputs",
                    "O+term:u64 -> a term's ceremony output",
                ]
                .into_iter()
                .map(Json::from)
                .collect(),
            ),
        ),
    ])
}

/// Every refusal code with what it means.
pub fn refusals() -> Json {
    let mut all: Vec<Json> = mine_table::Refusal::all()
        .into_iter()
        .map(|(code, means)| Json::obj([("code", Json::from(code)), ("means", Json::from(means))]))
        .collect();
    for (code, means) in NODE_REFUSALS {
        all.push(Json::obj([
            ("code", Json::from(*code)),
            ("means", Json::from(*means)),
        ]));
    }
    for (refused, means) in crate::wallet::Refused::ALL {
        all.push(Json::obj([
            ("code", Json::from(refused.code())),
            ("means", Json::from(means)),
        ]));
    }
    all.push(Json::obj([
        ("code", Json::from("kernel/<Name>")),
        ("means", Json::from("The money kernel refused the transaction; <Name> is the kernel's refusal, listed in docs/build/KERNEL.md section 4.")),
    ]));
    all.push(Json::obj([
        ("code", Json::from("registry/<Name>")),
        (
            "means",
            Json::from("The registry refused the input; <Name> is the registry's refusal."),
        ),
    ]));
    Json::Arr(all)
}

/// The node's own refusal codes.
pub const NODE_REFUSALS: &[(&str, &str)] = &[
    (
        "node/pinned-other-rules",
        "The buy-in pins a hash that is not the hash of the chain's rules.",
    ),
    (
        "node/bare-enter",
        "A kernel enter without a commitment: use the enter call.",
    ),
    (
        "node/play-quota",
        "The account already has its number of play calls in this block.",
    ),
    (
        "node/nonce-not-zero",
        "A call that is not counted must carry nonce 0.",
    ),
    (
        "node/no-ceremony",
        "No key ceremony with this round is open.",
    ),
    (
        "node/not-a-dealer",
        "The signer is not a dealer of the open ceremony.",
    ),
    (
        "node/bad-dealer-log",
        "The dealer log does not decode or does not check against the round.",
    ),
    (
        "node/log-already-in",
        "The dealer's log for this round is already in a block.",
    ),
    ("node/bad-handoff", "The handoff does not decode."),
    (
        "node/owner-only",
        "A session key signed a call that only the signer's own key may send.",
    ),
    (
        "node/owner-form",
        "An owner's proof came with a call that is not a kernel transaction or a buy-in.",
    ),
    (
        "node/bare-add-owner",
        "A kernel addOwner without the agreement of the owner added: use the addOwner call.",
    ),
    (
        "wallet/NotAccepted",
        "The owner to be added did not sign its agreement to own this account on this chain.",
    ),
    (
        "wallet/AcceptExpired",
        "The agreement of the owner to be added named a height that has passed.",
    ),
    (
        "node/bad-signature",
        "The signature is not the signing key's on this chain.",
    ),
    (
        "gateway/not-an-owner",
        "The owner whose proof the transaction carries is not an owner of the account.",
    ),
    (
        "gateway/not-a-session-key",
        "The session key that signed is not one of the account's, has expired, or may not sign this call.",
    ),
    (
        "gateway/quota",
        "The account or the connection has used its allowance for these ten seconds.",
    ),
    (
        "gateway/bad-transaction",
        "The bytes are not a transaction, or its signature is not the signer's on this chain.",
    ),
];
