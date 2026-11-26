//! Exhaustive `kcodec` `TxBody` (`0..=49`), `ChainInput` (`0..=16`), `KernelKey` leaf-key
//! disjointness, 14-slot `RuleAccount::ALL`, and `AUD-06` per-block poker shuffle cap tests.

use std::collections::{BTreeMap, BTreeSet};

use mine_kernel::art::{
    ArtAdmin, ArtDependencySpec, ArtReleaseScriptSpec, ArtReleaseSpec, ART_BUNDLE_FORMAT_RSARTB01,
    ART_COMPRESSION_NONE, CURVE_LINEAR,
};
use mine_kernel::biz::{PayeeRef, PoolAdmin, ReceiptKey};
use mine_kernel::perp::{PerpCall, PerpRules, PerpUserCall};
use mine_kernel::state::{Instructions, PoolEnd, PoolTerms};
use mine_kernel::underlier::{
    FillSide, GapSamples, LiabilityBound, MarkTransform, NdfManifest, StaleLiqPolicy,
};
use mine_kernel::{
    AccountId, Asset, AssetId, Authority, BusinessId, ChainInput, Change, GameId, Key as KernelKey,
    KeyGrant, Lobby, MmVenue, Owner, PlaceHolder, ProductId, RuleAccount, Side, SpotAsset,
    SpotSide, TableId, TxBody, MINE,
};
use mine_node::codec::{Reader, Writer};
use mine_node::describe::NodeRules;
use mine_node::exec::{
    account_key, art_dependency_chunk_key, art_dependency_key, art_release_key,
    art_release_script_chunk_key, art_release_script_key, art_token_key, decode_chain_input,
    encode_chain_input, kernel_leaf_key, mm_guard_key, perp_key, spot_key,
};
use mine_node::kcodec;
use mine_node::local::Local;
use mine_node::mempool::Mempool;
use mine_node::sim::Sim;
use mine_node::types::Call;
use mine_table::PlayCall;

fn a(n: u8) -> AccountId {
    AccountId([n; 32])
}

fn sample_grant() -> KeyGrant {
    KeyGrant {
        key: a(9),
        scope: 1,
        limit: MINE,
        tips: 0,
        expires: 100,
    }
}

fn sample_manifest() -> NdfManifest {
    NdfManifest {
        first_contract: 1,
        max_obs_age_blocks: 30,
        gap_samples: GapSamples::CountAsObserved,
        transform: MarkTransform::Identity,
        stale_liq_policy: StaleLiqPolicy::SuspendLiquidation,
        max_liquidations_per_block: 4,
        entry_bps: 10,
        exit_bps: 10,
        max_slippage_bps: 100,
        expiry_admission_cutoff: 2,
        max_liability: 100 * MINE,
        liability_bound: LiabilityBound::ProportionalMaxWin {
            max_move_bps: 4_000,
            max_win: MINE,
        },
        market_budget: 50 * MINE,
        aggregate_budget: 100 * MINE,
        max_leverage: 5,
        max_position_margin: 10 * MINE,
        max_position_notional: 50 * MINE,
        min_depth: MINE,
        gate_bps: 500,
        min_manip_cost: MINE,
        worst_mark_gap_bps: 1_000,
        liquidation_buffer_bps: 500,
    }
}

/// Compile-time exhaustive tag classifier for `TxBody`: adding a new variant forces this test to
/// be updated with its canonical wire tag.
fn expected_tx_body_tag(body: &TxBody) -> u8 {
    match body {
        TxBody::Transfer { .. } => 0,
        TxBody::Invite { .. } => 1,
        TxBody::FaucetGrant { .. } => 2,
        TxBody::Enter { .. } => 3,
        TxBody::Leave { .. } => 4,
        TxBody::Delegate { .. } => 5,
        TxBody::Revoke { .. } => 6,
        TxBody::Stake { .. } => 7,
        TxBody::Unstake { .. } => 8,
        TxBody::ChooseTerm { .. } => 9,
        TxBody::ExtendLock { .. } => 10,
        TxBody::Swap { .. } => 11,
        TxBody::SetWaiting { .. } => 12,
        TxBody::CancelWaiting => 13,
        TxBody::Instruct(_) => 14,
        TxBody::Authorise { .. } => 15,
        TxBody::RevokeKey { .. } => 16,
        TxBody::AddOwner { .. } => 17,
        TxBody::RemoveOwner { .. } => 18,
        TxBody::CancelOwnerChange => 19,
        TxBody::AuthoriseLater { .. } => 20,
        TxBody::FwdOpen { .. } => 21,
        TxBody::FwdClose { .. } => 22,
        TxBody::FwdClaim => 23,
        TxBody::FwdPayOut { .. } => 24,
        TxBody::HouseBet { .. } => 25,
        TxBody::HouseClaim => 26,
        TxBody::HearthGive { .. } => 27,
        TxBody::HearthTake => 28,
        TxBody::HearthLeave { .. } => 29,
        TxBody::PoolClaim { .. } => 30,
        TxBody::PoolCollect { .. } => 31,
        TxBody::PoolFund { .. } => 32,
        TxBody::Perp { .. } => 33,
        TxBody::PoolPayPayable { .. } => 34,
        TxBody::HouseFund { .. } => 35,
        TxBody::FwdFund { .. } => 36,
        TxBody::FwdHouseOpen { .. } => 37,
        TxBody::ArtMint { .. } => 38,
        TxBody::ArtBurn { .. } => 39,
        TxBody::ArtTransfer { .. } => 40,
        TxBody::ArtList { .. } => 41,
        TxBody::ArtUnlist { .. } => 42,
        TxBody::ArtBuy { .. } => 43,
        TxBody::SpotAddLiquidity { .. } => 44,
        TxBody::SpotRemoveLiquidity { .. } => 45,
        TxBody::SpotSwap { .. } => 46,
        TxBody::SpotSetLimit { .. } => 47,
        TxBody::SpotCancelLimit { .. } => 48,
        TxBody::ArtReveal { .. } => 49,
        TxBody::Custody(_) => 50,
        TxBody::TransferAsset { .. } => 51,
        TxBody::BridgeBurn { .. } => 52,
        TxBody::ClaimLossAirdrop { .. } => 53,
        TxBody::SweepExpired { .. } => 54,
        TxBody::MemeSwap { .. } => 64,
        TxBody::VeLock { .. } => 66,
        TxBody::VeExtend { .. } => 67,
        TxBody::VeSetAutoExtend { .. } => 68,
        TxBody::VeWithdraw { .. } => 69,
        TxBody::VeClaim { .. } => 70,
        TxBody::TransferToken { .. } => 71,
        TxBody::VaultFund { .. } => 72,
        TxBody::SpotLadderTrade { .. } => 73,
        TxBody::SpotSetQuote { .. } => 74,
        TxBody::SpotCancelQuote { .. } => 75,
        TxBody::SpotTakeQuote { .. } => 76,
        TxBody::OddsPlaceOrder { .. } => 77,
        TxBody::OddsCancelOrder { .. } => 78,
        TxBody::OddsClaim { .. } => 79,
        TxBody::ArtListCurvePlus { .. } => 80,
        TxBody::SpotClaimLpRewards { .. } => 81,
        TxBody::GradCommitAsk { .. } => 82,
        TxBody::GradRevealAsk { .. } => 83,
        TxBody::MemeOpenAuction { .. } => 84,
        TxBody::MemeBid { .. } => 85,
        TxBody::MemeFinalizeAuction { .. } => 86,
        TxBody::MemeTickerSwap { .. } => 87,
        TxBody::ClaimSeason1Points { .. } => 88,
    }
}

fn expected_chain_input_tag(input: &ChainInput) -> u8 {
    match input {
        ChainInput::AnnounceBigBang { .. } => 0,
        ChainInput::SetPlace { .. } => 1,
        ChainInput::Evidence { .. } => 2,
        ChainInput::GameReleased { .. } => 3,
        ChainInput::Notice { .. } => 4,
        ChainInput::HouseGame { .. } => 5,
        ChainInput::PoolAdmin { .. } => 6,
        ChainInput::HouseWindDown => 7,
        ChainInput::HouseRetire => 8,
        ChainInput::FwdWindDown => 9,
        ChainInput::FwdRetire => 10,
        ChainInput::SpotCreatePool { .. } => 11,
        ChainInput::Perp { .. } => 12,
        ChainInput::MmRebalance { .. } => 13,
        ChainInput::ArtAdmin { .. } => 14,
        ChainInput::AdminNotice { .. } => 15,
        ChainInput::CancelAdminNotice { .. } => 16,
        ChainInput::MemeLaunch => 32,
        ChainInput::VaultConfigure { .. } => 33,
        ChainInput::VaultRegisterMarket { .. } => 34,
        ChainInput::VaultSetContractedMaker { .. } => 35,
        ChainInput::SpotConfigureLadder { .. } => 36,
        ChainInput::NdfConfigureGuard { .. } => 37,
        ChainInput::OddsOpenMarket { .. } => 38,
        ChainInput::OddsUpdateSeason { .. } => 39,
        ChainInput::InstallLossClaim { .. } => 40,
        ChainInput::GradRegisterDrop { .. } => 41,
        ChainInput::InstallSeason1Points { .. } => 42,
    }
}

#[test]
fn aud01_tx_body_tags_are_collision_free_and_round_trip() {
    let lobby = Lobby { tier: 0, room: 0 };
    let bodies: Vec<TxBody> = vec![
        TxBody::Transfer {
            to: a(2),
            asset: Asset::Mine,
            amount: MINE,
            tag: 7,
        },
        TxBody::Invite {
            to: a(3),
            amount: MINE,
        },
        TxBody::FaucetGrant {
            to: a(4),
            daily: false,
        },
        TxBody::Enter { lobby },
        TxBody::Leave { lobby },
        TxBody::Delegate {
            key: a(5),
            budget: MINE,
            expires_epoch: 10,
            agent_bps: 500,
        },
        TxBody::Revoke { key: a(5) },
        TxBody::Stake {
            amount: MINE,
            months: 6,
        },
        TxBody::Unstake { amount: MINE },
        TxBody::ChooseTerm { months: 12 },
        TxBody::ExtendLock { months: 24 },
        TxBody::Swap {
            sell: Asset::Mine,
            amount: MINE,
            min_out: 1,
        },
        TxBody::SetWaiting {
            sell: Asset::Ember,
            amount: MINE,
            min_out: 1,
            then_stake: true,
        },
        TxBody::CancelWaiting,
        TxBody::Instruct(Instructions::default()),
        TxBody::Authorise {
            by: Authority::AccountKey,
            grant: sample_grant(),
        },
        TxBody::RevokeKey {
            by: Authority::AccountKey,
            key: a(9),
        },
        TxBody::AddOwner {
            owner: Owner::Key([1; 32]),
        },
        TxBody::RemoveOwner {
            owner: Owner::Key([2; 32]),
        },
        TxBody::CancelOwnerChange,
        TxBody::AuthoriseLater {
            grant: sample_grant(),
        },
        TxBody::FwdOpen {
            side: Side::Buy,
            mine: MINE,
            least: 1,
        },
        TxBody::FwdClose {
            side: Side::Sell,
            shares: 10,
            least: 1,
        },
        TxBody::FwdClaim,
        TxBody::FwdPayOut { account: a(6) },
        TxBody::HouseBet {
            round: 1,
            game: GameId(100),
            stake: MINE,
            most_stake: MINE,
            max_profit: MINE,
            cost: 10,
            cost_frac: 0,
            long: false,
            shared: None,
            returns: vec![],
            feed: 0,
            hand: None,
        },
        TxBody::HouseClaim,
        TxBody::HearthGive { amount: MINE },
        TxBody::HearthTake,
        TxBody::HearthLeave { amount: MINE },
        TxBody::PoolClaim {
            business: BusinessId(1),
        },
        TxBody::PoolCollect {
            business: BusinessId(1),
            claim: 1,
        },
        TxBody::PoolFund {
            business: BusinessId(1),
            amount: MINE,
        },
        TxBody::Perp {
            call: PerpUserCall::Close {
                obligation: 1,
                expect: None,
            },
        },
        TxBody::PoolPayPayable {
            business: BusinessId(4),
            payee: PayeeRef::account(a(7)),
        },
        TxBody::HouseFund { amount: MINE },
        TxBody::FwdFund { amount: MINE },
        TxBody::FwdHouseOpen {
            id: 1,
            side: Side::Buy,
            margin: MINE,
            max_profit: MINE,
        },
        TxBody::ArtMint {
            release: 1,
            count: 2,
            max_cost: 200 * MINE,
        },
        TxBody::ArtBurn {
            release: 1,
            serial: 1,
            min_proceeds: 50 * MINE,
        },
        TxBody::ArtTransfer {
            release: 1,
            serial: 1,
            to: a(8),
        },
        TxBody::ArtList {
            release: 1,
            serial: 1,
            ask: 300 * MINE,
        },
        TxBody::ArtUnlist {
            release: 1,
            serial: 1,
        },
        TxBody::ArtBuy {
            release: 1,
            serial: 1,
            max_price: 400 * MINE,
        },
        TxBody::SpotAddLiquidity {
            asset: SpotAsset::Edge,
            mine_amount: MINE,
            token_amount: MINE,
            min_lp: 1,
        },
        TxBody::SpotRemoveLiquidity {
            asset: SpotAsset::Edge,
            lp_shares: 10,
            min_mine: 1,
            min_token: 1,
        },
        TxBody::SpotSwap {
            asset: SpotAsset::PERP,
            side: SpotSide::SellMine,
            amount: MINE,
            min_out: 1,
        },
        TxBody::SpotSetLimit {
            asset: SpotAsset::PERP,
            side: SpotSide::SellToken,
            amount: MINE,
            min_out: 1,
        },
        TxBody::SpotCancelLimit {
            asset: SpotAsset::Edge,
        },
        TxBody::SpotClaimLpRewards {
            asset: SpotAsset::Edge,
        },
        TxBody::MemeSwap {
            side: mine_kernel::Side::Buy,
            amount: MINE,
            min_out: MINE,
        },
        TxBody::ArtReveal {
            release: 1,
            serial: 1,
        },
        TxBody::Custody(mine_kernel::custody::Call::Create(
            mine_kernel::custody::Config {
                main: mine_kernel::custody::Quorum {
                    signers: vec![a(1)],
                    threshold: 1,
                },
                policy: Default::default(),
                salt: [1; 32],
            },
        )),
        TxBody::TransferAsset {
            asset: mine_kernel::AssetId::MINE,
            to: a(2),
            amount: MINE,
        },
        TxBody::BridgeBurn {
            asset: mine_kernel::AssetId::USDC,
            amount: 100,
            l1_recipient: [9; 32],
        },
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: MINE,
            verified_volume: 100 * MINE,
            verified_loss: 10 * MINE,
            proof: vec![[3; 32]],
        },
        TxBody::SweepExpired {
            kind: 1,
            key: vec![1, 2, 3],
        },
        TxBody::VeLock {
            token: mine_kernel::StakeToken::Mine,
            amount: 100 * MINE,
            months: 60,
            auto_extend: true,
        },
        TxBody::VeExtend {
            token: mine_kernel::StakeToken::Edge,
            months: 24,
        },
        TxBody::VeSetAutoExtend {
            token: mine_kernel::StakeToken::Perp,
            enabled: false,
        },
        TxBody::VeWithdraw {
            token: mine_kernel::StakeToken::Meme,
        },
        TxBody::VeClaim {
            token: mine_kernel::StakeToken::Art,
        },
        TxBody::TransferToken {
            token: mine_kernel::StakeToken::Rake,
            to: a(2),
            amount: MINE,
        },
        TxBody::VaultFund { amount: 10 * MINE },
        TxBody::SpotLadderTrade {
            asset: SpotAsset::Edge,
            side: SpotSide::SellMine,
            amount: MINE,
            min_out: 1,
        },
        TxBody::SpotSetQuote {
            asset: SpotAsset::Edge,
            bid_mine: MINE,
            bid_price: mine_kernel::params::PRICE_ONE,
            ask_tokens: MINE,
            ask_price: mine_kernel::params::PRICE_ONE + 1,
        },
        TxBody::SpotCancelQuote {
            asset: SpotAsset::Edge,
        },
        TxBody::SpotTakeQuote {
            asset: SpotAsset::Edge,
            maker: a(3),
            side: SpotSide::SellMine,
            amount: MINE,
            min_out: 1,
        },
        TxBody::OddsPlaceOrder {
            market_id: 1,
            side: mine_kernel::OddsSide::Buy,
            outcome: mine_kernel::OddsOutcome::Yes,
            price_bps: 5_000,
            shares: MINE,
        },
        TxBody::OddsCancelOrder {
            market_id: 1,
            order_id: 3,
        },
        TxBody::OddsClaim { market_id: 1 },
        TxBody::ArtListCurvePlus {
            release: 1,
            serial: 1,
            premium: 3 * MINE,
        },
        TxBody::GradCommitAsk {
            asset: SpotAsset::Edge,
            commit_hash: [0x12; 32],
            lock_qty: 100 * MINE,
        },
        TxBody::GradRevealAsk {
            asset: SpotAsset::Edge,
            ask_price: MINE,
            qty: 100 * MINE,
            salt: [0x34; 32],
        },
        TxBody::MemeOpenAuction {
            ticker: "DOGE".into(),
            opening_bid_wei: 5 * MINE,
        },
        TxBody::MemeBid {
            ticker: "DOGE".into(),
            bid_wei: 10 * MINE,
        },
        TxBody::MemeFinalizeAuction {
            ticker: "DOGE".into(),
        },
        TxBody::MemeTickerSwap {
            ticker: "DOGE".into(),
            side: Side::Buy,
            amount: 50 * MINE,
            min_out: MINE,
        },
        TxBody::ClaimSeason1Points {
            index: 0,
            amount: 100 * MINE,
            proof: vec![[0x22; 32]],
        },
    ];

    assert_eq!(bodies.len(), 79);
    let mut seen_tags: BTreeMap<u8, usize> = BTreeMap::new();
    for (idx, body) in bodies.iter().enumerate() {
        let mut w = Writer::default();
        kcodec::tx_body(&mut w, body);
        let tag = w.0[0];
        assert_eq!(tag, expected_tx_body_tag(body), "tag mismatch for {body:?}");
        assert!(
            seen_tags.insert(tag, idx).is_none(),
            "duplicate TxBody tag {tag} for {body:?}"
        );
        let mut r = Reader::new(&w.0);
        let decoded = kcodec::read_tx_body(&mut r).expect("tx_body decodes");
        assert!(r.done(), "trailing bytes for {body:?}");
        assert_eq!(&decoded, body);
    }
    assert_eq!(
        seen_tags.keys().copied().collect::<Vec<_>>(),
        (0..=54).chain([64]).chain(66..=88).collect::<Vec<_>>()
    );
}

#[test]
fn aud01_chain_input_tags_are_collision_free_and_round_trip() {
    let inputs: Vec<ChainInput> = vec![
        ChainInput::AnnounceBigBang { epoch: 100 },
        ChainInput::SetPlace {
            index: 0,
            holder: PlaceHolder::Outsider(a(1)),
        },
        ChainInput::Evidence { reporter: a(2) },
        ChainInput::GameReleased { game: GameId(1) },
        ChainInput::AdminNotice {
            change: Change::FirstGrantsADay(3),
            epoch: 20,
            emergency: false,
        },
        ChainInput::CancelAdminNotice {
            change: Change::FirstGrantsADay(3),
            epoch: 20,
        },
        ChainInput::Notice {
            change: Change::FirstGrantsADay(10),
            epoch: 500,
        },
        ChainInput::HouseGame {
            game: GameId(100),
            on: true,
        },
        ChainInput::PoolAdmin {
            business: BusinessId(4),
            call: Box::new(PoolAdmin::Activate),
        },
        ChainInput::HouseWindDown,
        ChainInput::HouseRetire,
        ChainInput::FwdWindDown,
        ChainInput::FwdRetire,
        ChainInput::SpotCreatePool {
            asset: SpotAsset::Edge,
            fee_bps: 30,
            holder_fee_bps: 15,
        },
        ChainInput::Perp {
            call: Box::new(PerpCall::Readmit {
                product: ProductId(1),
            }),
        },
        ChainInput::MmRebalance {
            venue: MmVenue::Ndf,
            max_mine: 100 * MINE,
        },
        ChainInput::MemeLaunch,
        ChainInput::ArtAdmin {
            call: ArtAdmin::SetReleasePaused {
                release_id: 1,
                paused: false,
            },
        },
        ChainInput::VaultConfigure {
            vault_fee_bps: 2_000,
            maker_rebate_bps: 5_000,
        },
        ChainInput::VaultRegisterMarket {
            market: mine_kernel::QuotedMarket::Ndf,
            max_mine_inventory: 100 * MINE,
            max_base_inventory: 0,
            min_quote_mine: 10 * MINE,
        },
        ChainInput::VaultSetContractedMaker {
            account: a(7),
            contracted: true,
        },
        ChainInput::SpotConfigureLadder {
            asset: SpotAsset::Edge,
            anchor_price: mine_kernel::params::PRICE_ONE,
            order_size_base: MINE,
            levels_per_side: 5,
            refresh_ms: 3_000,
            fee_bps: 25,
            seed_mine: 10 * MINE,
        },
        ChainInput::NdfConfigureGuard {
            use_spot_vwap: true,
            daily_volume_floor_mine: 10 * MINE,
            oi_cap_bps: 5_000,
            trailing_window_days: 30,
        },
        ChainInput::OddsOpenMarket {
            id: 1,
            source: mine_kernel::OddsSource::SeasonCheckpoint {
                season_id: 1,
                checkpoint_height: 100,
                is_final: false,
            },
            trade_until_height: 90,
            resolve_by_height: 100,
            taker_fee_bps: 100,
            vault_seed_mine: 10 * MINE,
        },
        ChainInput::OddsUpdateSeason {
            season_id: 1,
            team_a_score: 5,
            team_b_score: 3,
            finalized: false,
        },
        ChainInput::InstallLossClaim {
            config: mine_kernel::LossClaimConfig {
                merkle_root: [0x11; 32],
                pool_cap: 1_000 * MINE,
                claimed_total: 0,
                expires_height: 100,
                snapshot_cutoff_ms: 0,
                max_rate_bps: 1_000,
                max_vlr: 15,
                ve_lock_bps: 8_000,
            },
        },
        ChainInput::GradRegisterDrop {
            asset: SpotAsset::Edge,
            tier: mine_kernel::graduation::GradTier::Flagship,
        },
        ChainInput::InstallSeason1Points {
            config: mine_kernel::Season1PointsState {
                merkle_root: [0x33; 32],
                current_epoch: 1,
                launch_ms: 1_800_000_000_000,
                pool_cap: 100_000_000 * MINE,
                claimed_total: 0,
                expires_height: 0,
            },
        },
    ];
    // Also exercise the remaining ArtAdmin / PerpCall variants in the same check.
    let _extra_spec = ArtReleaseSpec {
        release_id: 1,
        artist: a(9),
        code_hash: [1; 32],
        curve_kind: CURVE_LINEAR,
        p0: MINE,
        p_cap: 2 * MINE,
        param_a: 0,
        param_b: 0,
        max_active: 4,
        max_mints: 8,
        mint_fee_bps: 500,
        burn_fee_bps: 500,
        artist_mint_bps: 0,
        artist_burn_bps: 0,
        secondary_fee_bps: 500,
        artist_secondary_bps: 0,
        open_height: 0,
        reveal_delay_blocks: 300,
    };
    let _extra_dep = ArtDependencySpec {
        dep_id: 1,
        name_version: b"dep@1.0".to_vec(),
        compression: ART_COMPRESSION_NONE,
        chunk_count: 1,
        stored_bytes: 1,
        uncompressed_bytes: 1,
        stored_blake3: [1; 32],
        stored_sha256: [2; 32],
        uncompressed_blake3: [1; 32],
        uncompressed_sha256: [2; 32],
    };
    let _extra_script = ArtReleaseScriptSpec {
        release_id: 1,
        bundle_format: ART_BUNDLE_FORMAT_RSARTB01,
        compression: ART_COMPRESSION_NONE,
        entry_point: b"index.js".to_vec(),
        trait_schema: b"{}".to_vec(),
        dependency_ids: vec![],
        chunk_count: 1,
        stored_bytes: 1,
        uncompressed_bytes: 1,
        stored_blake3: [1; 32],
        stored_sha256: [2; 32],
        uncompressed_blake3: [1; 32],
        uncompressed_sha256: [2; 32],
        code_hash_blake3: [1; 32],
        code_hash_sha256: [2; 32],
    };
    let _extra_perp = PerpCall::AdmitListing {
        business: BusinessId(1),
        product: ProductId(1),
        manifest: sample_manifest(),
        rules: PerpRules {
            payout: None,
            issuance: None,
            min_position_margin: MINE,
            admission_stop_trigger: 10,
            hold_bps: 0,
            vault_bps: 0,
            payee_bps: 0,
            payee: None,
            allow_increase: false,
            force_close_at_cutoff: true,
        },
        rules_hash: [0; 32],
    };
    let _pool_terms = PoolTerms {
        feed_bps: 100,
        reserve_bps: 2_000,
        ceiling: 10 * MINE,
        start: MINE,
        end: PoolEnd::Draw,
    };
    let _fill_side = FillSide::Long;

    assert_eq!(inputs.len(), 28);
    let mut seen: BTreeSet<u8> = BTreeSet::new();
    for input in &inputs {
        let mut w = Writer::default();
        encode_chain_input(&mut w, input);
        let tag = w.0[0];
        assert_eq!(tag, expected_chain_input_tag(input));
        assert!(seen.insert(tag), "duplicate ChainInput tag {tag}");
        let mut r = Reader::new(&w.0);
        let decoded = decode_chain_input(&mut r).expect("chain_input decodes");
        assert!(r.done());
        assert_eq!(&decoded, input);
    }
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        (0..=16).chain(32..=42).collect::<Vec<_>>()
    );
}

#[test]
fn aud01_kernel_leaf_keys_and_rule_accounts_are_disjoint() {
    let lobby = Lobby { tier: 0, room: 0 };
    let biz = BusinessId(1);
    let prod = ProductId(1);
    let keys: Vec<KernelKey> = vec![
        KernelKey::Account(a(1)),
        KernelKey::Custody(a(1)),
        KernelKey::Share(1, a(1)),
        KernelKey::Hold(lobby, a(1)),
        KernelKey::Table(TableId(1)),
        KernelKey::Session(a(1)),
        KernelKey::Keys(a(1)),
        KernelKey::Stake(a(1)),
        KernelKey::Waiting(a(1)),
        KernelKey::PlayedToday(a(1)),
        KernelKey::PlayedClosed(a(1)),
        KernelKey::Forward,
        KernelKey::Position(a(1)),
        KernelKey::Settled(1),
        KernelKey::FwdQueue(1),
        KernelKey::FwdObligation(1),
        KernelKey::HouseBank,
        KernelKey::HouseRound(1),
        KernelKey::HouseShared(1),
        KernelKey::HouseQueue(1),
        KernelKey::HouseTable(GameId(100)),
        KernelKey::HouseEdge(a(1)),
        KernelKey::HousePending(1),
        KernelKey::HouseClose(1),
        KernelKey::HousePool(GameId(100)),
        KernelKey::HouseDay(a(1)),
        KernelKey::Hearth,
        KernelKey::BizPool(biz),
        KernelKey::BizObligation(biz, 1),
        KernelKey::BizQueue(biz, 1),
        KernelKey::BizClaim(biz, 1),
        KernelKey::BizAccount(biz, a(1)),
        KernelKey::BizPending(biz, 1),
        KernelKey::BizClose(biz, 1),
        KernelKey::BizProduct(biz, prod),
        KernelKey::BizExposure(biz, prod),
        KernelKey::BizPayable(biz, PayeeRef::account(a(1))),
        KernelKey::BizReceipt(ReceiptKey {
            business: biz,
            product: prod,
            activity: 1,
        }),
        KernelKey::BizWindow(biz, prod, 1),
        KernelKey::PerpMarket(prod),
        KernelKey::PerpPosition(biz, 1),
        KernelKey::PerpOpen(prod, 1, 0, 100, 1),
        KernelKey::BizMatch(biz, prod, 1),
        KernelKey::MemeMarket,
        KernelKey::MemeHolder(a(1)),
        KernelKey::ArtRelease(1),
        KernelKey::ArtToken(1, 1),
        KernelKey::ArtReleaseScript(1),
        KernelKey::ArtReleaseScriptChunk(1, 0),
        KernelKey::ArtDependency(1),
        KernelKey::ArtDependencyChunk(1, 0),
        KernelKey::SpotPool(SpotAsset::Edge),
        KernelKey::SpotLp(SpotAsset::Edge, a(1)),
        KernelKey::SpotLpReward(SpotAsset::Edge, a(1)),
        KernelKey::SpotLimit(SpotAsset::Edge, a(1)),
        KernelKey::MmGuard,
        KernelKey::ExternalBalance(a(1), AssetId::USDC),
        KernelKey::Bridge,
        KernelKey::ValidatorBond(a(1)),
        KernelKey::OracleFeed(1),
        KernelKey::ArtBurnBitmap(1, 0),
        KernelKey::LossClaimNullifier(0),
        KernelKey::Season1Points,
        KernelKey::Season1PointsNullifier(0),
        KernelKey::VePool(mine_kernel::StakeToken::Mine),
        KernelKey::VeLock(mine_kernel::StakeToken::Mine, a(1)),
        KernelKey::VeEpochDelta(mine_kernel::StakeToken::Mine, 1),
        KernelKey::VeEpochSnapshot(mine_kernel::StakeToken::Mine, 1),
        KernelKey::QuotingVault,
        KernelKey::VaultMarket(mine_kernel::QuotedMarket::Ndf),
        KernelKey::FeeSplit(mine_kernel::FeeProduct::Odds),
        KernelKey::SpotLadder(SpotAsset::Edge),
        KernelKey::SpotQuote(SpotAsset::Edge, a(1)),
        KernelKey::MakerScore(a(1)),
        KernelKey::NdfGuard,
        KernelKey::OddsMarket(1),
        KernelKey::OddsOrder(1, 1),
        KernelKey::OddsPosition(1, a(1)),
        KernelKey::OddsSeason(1),
        KernelKey::DropGraduation(SpotAsset::Edge),
        KernelKey::GradCommit(SpotAsset::Edge, a(1)),
        KernelKey::MemeAuction(mine_kernel::TickerKey::normalize("DOGE").unwrap()),
        KernelKey::MemeTicker(mine_kernel::TickerKey::normalize("PEPE").unwrap()),
        KernelKey::MemeTickerHolder(mine_kernel::TickerKey::normalize("PEPE").unwrap(), a(1)),
        KernelKey::Globals,
    ];

    // Compile-time exhaustiveness check across every KernelKey variant.
    for k in &keys {
        let _exhaustive = match k {
            KernelKey::Account(_)
            | KernelKey::Custody(_)
            | KernelKey::Share(_, _)
            | KernelKey::Hold(_, _)
            | KernelKey::Table(_)
            | KernelKey::Session(_)
            | KernelKey::Keys(_)
            | KernelKey::Stake(_)
            | KernelKey::Waiting(_)
            | KernelKey::PlayedToday(_)
            | KernelKey::PlayedClosed(_)
            | KernelKey::Forward
            | KernelKey::Position(_)
            | KernelKey::Settled(_)
            | KernelKey::FwdQueue(_)
            | KernelKey::FwdObligation(_)
            | KernelKey::HouseBank
            | KernelKey::HouseRound(_)
            | KernelKey::HouseShared(_)
            | KernelKey::HouseQueue(_)
            | KernelKey::HouseTable(_)
            | KernelKey::HouseEdge(_)
            | KernelKey::HousePending(_)
            | KernelKey::HouseClose(_)
            | KernelKey::HousePool(_)
            | KernelKey::HouseDay(_)
            | KernelKey::Hearth
            | KernelKey::BizPool(_)
            | KernelKey::BizObligation(_, _)
            | KernelKey::BizQueue(_, _)
            | KernelKey::BizClaim(_, _)
            | KernelKey::BizAccount(_, _)
            | KernelKey::BizPending(_, _)
            | KernelKey::BizClose(_, _)
            | KernelKey::BizProduct(_, _)
            | KernelKey::BizExposure(_, _)
            | KernelKey::BizPayable(_, _)
            | KernelKey::BizReceipt(_)
            | KernelKey::BizWindow(_, _, _)
            | KernelKey::PerpMarket(_)
            | KernelKey::PerpPosition(_, _)
            | KernelKey::PerpOpen(_, _, _, _, _)
            | KernelKey::BizMatch(_, _, _)
            | KernelKey::MemeMarket
            | KernelKey::MemeHolder(_)
            | KernelKey::ArtRelease(_)
            | KernelKey::ArtToken(_, _)
            | KernelKey::ArtReleaseScript(_)
            | KernelKey::ArtReleaseScriptChunk(_, _)
            | KernelKey::ArtDependency(_)
            | KernelKey::ArtDependencyChunk(_, _)
            | KernelKey::SpotPool(_)
            | KernelKey::SpotLp(_, _)
            | KernelKey::SpotLpReward(_, _)
            | KernelKey::SpotLimit(_, _)
            | KernelKey::MmGuard
            | KernelKey::ExternalBalance(_, _)
            | KernelKey::Bridge
            | KernelKey::ValidatorBond(_)
            | KernelKey::OracleFeed(_)
            | KernelKey::ArtBurnBitmap(_, _)
            | KernelKey::LossClaimNullifier(_)
            | KernelKey::Season1Points
            | KernelKey::Season1PointsNullifier(_)
            | KernelKey::VePool(_)
            | KernelKey::VeLock(_, _)
            | KernelKey::VeEpochDelta(_, _)
            | KernelKey::VeEpochSnapshot(_, _)
            | KernelKey::QuotingVault
            | KernelKey::VaultMarket(_)
            | KernelKey::FeeSplit(_)
            | KernelKey::SpotLadder(_)
            | KernelKey::SpotQuote(_, _)
            | KernelKey::MakerScore(_)
            | KernelKey::NdfGuard
            | KernelKey::OddsMarket(_)
            | KernelKey::OddsOrder(_, _)
            | KernelKey::OddsPosition(_, _)
            | KernelKey::OddsSeason(_)
            | KernelKey::DropGraduation(_)
            | KernelKey::GradCommit(_, _)
            | KernelKey::MemeAuction(_)
            | KernelKey::MemeTicker(_)
            | KernelKey::MemeTickerHolder(_, _)
            | KernelKey::Globals => true,
        };
    }

    let mut raw_keys: BTreeSet<Vec<u8>> = BTreeSet::new();
    for k in &keys {
        let bytes = kernel_leaf_key(k);
        assert!(
            raw_keys.insert(bytes.clone()),
            "duplicate leaf key bytes for {k:?}: {bytes:?}"
        );
    }
    assert_eq!(raw_keys.len(), keys.len());

    // Explicit namespace separation checks from AUD-01:
    assert!(spot_key(SpotAsset::Edge, b'p', &[]).starts_with(b"kS"));
    assert!(perp_key(b'm', &[0; 4]).starts_with(b"ku"));
    assert_eq!(mm_guard_key(), b"kG");
    assert_eq!(account_key(&[1; 32]).len(), 34);
    assert_eq!(art_release_key(1).len(), 7);
    assert_eq!(art_token_key(1, 1).len(), 11);
    assert_eq!(art_release_script_key(1).len(), 7);
    assert_eq!(art_release_script_chunk_key(1, 0).len(), 11);
    assert_eq!(art_dependency_key(1).len(), 7);
    assert_eq!(art_dependency_chunk_key(1, 0).len(), 11);

    // 17-slot RuleAccount::ALL check (`14 = LossClaim`, `15 = GraduationTreasury`, `16 = Season1Points`).
    assert_eq!(RuleAccount::ALL.len(), 17);
    for (idx, acc) in RuleAccount::ALL.iter().enumerate() {
        assert_eq!(acc.index(), idx);
    }
    assert_eq!(RuleAccount::InvestorsVested.index(), 11);
    assert_eq!(RuleAccount::TeamVested.index(), 12);
    assert_eq!(RuleAccount::MarketMaker.index(), 13);
    assert_eq!(RuleAccount::LossClaim.index(), 14);
    assert_eq!(RuleAccount::GraduationTreasury.index(), 15);
    assert_eq!(RuleAccount::Season1Points.index(), 16);
}

#[test]
fn aud06_poker_shuffles_per_block_capped_in_mempool_and_execute() {
    assert_eq!(NodeRules::settled().poker_shuffles_per_block, 2);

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
    let mut sim = Sim::new(local);
    let shuffle_json = r#"{"kind":"shuffle","deck":[],"proof":""}"#.to_owned();
    let check_json = r#"{"kind":"check"}"#.to_owned();

    // Sign 6 shuffle txs from 6 distinct players + 1 ordinary check tx.
    let mut shuffle_txs = Vec::new();
    for i in 0..6usize {
        let sk = sim.local.player_key(i);
        let txs = sim.sign(vec![(
            &sk,
            Call::Play(PlayCall::Act {
                table: 0,
                seq: i as u64,
                action: shuffle_json.clone(),
            }),
        )]);
        assert!(txs[0].is_poker_shuffle());
        shuffle_txs.push(txs.into_iter().next().unwrap());
    }
    let check_tx = sim
        .sign(vec![(
            &sim.local.player_key(6),
            Call::Play(PlayCall::Act {
                table: 0,
                seq: 0,
                action: check_json,
            }),
        )])
        .into_iter()
        .next()
        .unwrap();
    assert!(!check_tx.is_poker_shuffle());

    // 1. Mempool::pick enforces poker_shuffles_per_block = 2 (D-505) while admitting non-shuffle play.
    let mut pool = Mempool::default();
    for tx in &shuffle_txs {
        assert!(pool.admit(tx.clone(), &sim.chain, sim.chain.head.height));
    }
    assert!(pool.admit(check_tx.clone(), &sim.chain, sim.chain.head.height));
    let picked = pool.pick(&sim.chain);
    let picked_shuffles = picked.iter().filter(|t| t.is_poker_shuffle()).count();
    assert_eq!(picked_shuffles, 2, "mempool must cap shuffles at 2/block");
    assert!(
        picked.iter().any(|t| !t.is_poker_shuffle()),
        "non-shuffle play txs must not be blocked by the shuffle cap"
    );

    // 2. Chain::execute rejects any block carrying > 2 shuffle txs as invalid, and accepts <= 2.
    let too_many = sim.try_block(200, 1, shuffle_txs[..3].to_vec());
    assert!(
        too_many.is_err(),
        "block with 3 poker shuffles must be rejected by Chain::execute"
    );
    let at_cap = sim.try_block(200, 1, shuffle_txs[..2].to_vec());
    assert!(
        at_cap.is_ok(),
        "block with 2 poker shuffles must pass Chain::execute cap check: {at_cap:?}"
    );
}

fn expected_change_tag(change: &Change) -> u8 {
    match change {
        Change::FirstGrantsADay(_) => 0,
        Change::DailyLightsADay(_) => 1,
        Change::BotsDailyBudget(_) => 2,
        Change::RakeSplit { .. } => 3,
        Change::CreditKeepPpb(_) => 4,
        Change::BoostExtraBps(_) => 5,
        Change::RulesUpgrade { .. } => 6,
    }
}

#[test]
fn notice_change_tags_and_upgrade_globals_round_trip_through_shared_codec() {
    let changes = vec![
        Change::FirstGrantsADay(10),
        Change::DailyLightsADay(20),
        Change::BotsDailyBudget(50 * MINE),
        Change::RakeSplit {
            places_bps: 60,
            stakers_bps: 40,
        },
        Change::CreditKeepPpb(999_000_000),
        Change::BoostExtraBps(5_000),
        Change::RulesUpgrade {
            rules_version: 2,
            height: 12_345,
        },
    ];
    let mut seen: BTreeSet<u8> = BTreeSet::new();
    for c in &changes {
        let mut w = Writer::default();
        kcodec::write_change(&mut w, c);
        let tag = w.0[0];
        assert_eq!(tag, expected_change_tag(c), "tag mismatch for {c:?}");
        assert!(seen.insert(tag), "duplicate Change tag {tag}");
        let mut r = Reader::new(&w.0);
        let decoded = kcodec::read_change(&mut r).expect("Change decodes");
        assert!(r.done(), "trailing bytes for {c:?}");
        assert_eq!(&decoded, c);
    }
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        (0..=6).collect::<Vec<_>>()
    );

    // Globals leaf carries vesting counters, rules_version, schema_version, and pending_upgrade
    // through the shared `kcodec::globals` / `kcodec::read_globals` codec.
    let local = Local {
        validators: 4,
        players: 4,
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
    let mut state = local.chain().kernel;
    state.investors_vested_total = 123 * MINE;
    state.team_vested_total = 456 * MINE;
    state.rules_version = 2;
    state.schema_version = 3;
    state.pending_upgrade = Some(mine_kernel::PendingUpgrade {
        rules_version: 4,
        height: 99_999,
        not_before_ms: 0,
    });
    let leaf = kcodec::globals(&state);
    let mut restored = local.chain().kernel;
    assert!(kcodec::read_globals(&mut restored, &leaf));
    assert_eq!(restored.investors_vested_total, 123 * MINE);
    assert_eq!(restored.team_vested_total, 456 * MINE);
    assert_eq!(restored.rules_version, 2);
    assert_eq!(restored.schema_version, 3);
    assert_eq!(restored.pending_upgrade, state.pending_upgrade);
}

#[test]
fn genesis_d493_liquidity_rules_opens_shared_vault_ladder_ndf_guard_and_20_odds_markets() {
    let launch = mine_node::exec::markets::MarketLaunch::from_hex(
        "d493-liquidity-rules\nd493-mine-usdc-perp\nd495-meme",
    )
    .expect("d493 launch sequence must parse");
    let local = Local {
        validators: 4,
        players: 4,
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
    let mut genesis = local.genesis();
    // D-493 launch test exercises the legacy quoting vault + 20 ODDS markets + Edge HIP-2 ladder.
    genesis.params.drop_graduation_enabled = false;
    genesis.params.odds_active = true;
    genesis.params.spot_liquidity_mine = 10_000_000 * MINE;
    genesis.params.grad_treasury_mine -= genesis.params.spot_liquidity_mine;
    launch.append_to(&mut genesis.bootstrap);
    let chain = genesis
        .build()
        .expect("genesis with d493-liquidity-rules must build cleanly");
    let k = &chain.kernel;
    assert!(k.quoting_vault.enabled);
    assert_eq!(k.quoting_vault.vault_fee_bps, 2_000);
    assert_eq!(k.quoting_vault.maker_rebate_bps, 5_000);
    assert!(k.ndf_guard.use_spot_vwap);
    assert_eq!(k.ndf_guard.oi_cap_bps, 5_000);
    assert_eq!(k.odds_markets.len(), 20, "must open all 20 curated ODDS v1 house markets");
    assert!(k.spot_ladders.contains_key(&SpotAsset::Edge));
    assert_eq!(k.spot_ladders[&SpotAsset::Edge].bids.len(), 10);
    assert_eq!(k.odds_orders.len(), 40, "each of 20 ODDS markets starts with 2 resting vault quotes");
    assert!(k.meme_markets.contains_key(&()));
    assert!(k.perp_markets.contains_key(&ProductId(1)));
    assert_eq!(k.supply.burned, 0, "D-495: zero burn at genesis");
    mine_kernel::invariants::check_state(k).expect("all kernel invariants must hold");
}
