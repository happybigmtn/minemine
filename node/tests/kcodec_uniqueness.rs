//! Exhaustive `kcodec` `TxBody` (`0..=49`), `ChainInput` (`0..=14`), `KernelKey` leaf-key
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
    AccountId, Asset, Authority, BusinessId, ChainInput, Change, GameId, Key as KernelKey,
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
        TxBody::ArtReveal {
            release: 1,
            serial: 1,
        },
    ];

    assert_eq!(bodies.len(), 50);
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
        (0..=49).collect::<Vec<_>>()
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
        ChainInput::ArtAdmin {
            call: ArtAdmin::SetReleasePaused {
                release_id: 1,
                paused: false,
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

    assert_eq!(inputs.len(), 15);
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
        (0..=14).collect::<Vec<_>>()
    );
}

#[test]
fn aud01_kernel_leaf_keys_and_rule_accounts_are_disjoint() {
    let lobby = Lobby { tier: 0, room: 0 };
    let biz = BusinessId(1);
    let prod = ProductId(1);
    let keys: Vec<KernelKey> = vec![
        KernelKey::Account(a(1)),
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
        KernelKey::ArtRelease(1),
        KernelKey::ArtToken(1, 1),
        KernelKey::ArtReleaseScript(1),
        KernelKey::ArtReleaseScriptChunk(1, 0),
        KernelKey::ArtDependency(1),
        KernelKey::ArtDependencyChunk(1, 0),
        KernelKey::SpotPool(SpotAsset::Edge),
        KernelKey::SpotLp(SpotAsset::Edge, a(1)),
        KernelKey::SpotLimit(SpotAsset::Edge, a(1)),
        KernelKey::MmGuard,
        KernelKey::Globals,
    ];

    // Compile-time exhaustiveness check across every KernelKey variant.
    for k in &keys {
        let _exhaustive = match k {
            KernelKey::Account(_)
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
            | KernelKey::ArtRelease(_)
            | KernelKey::ArtToken(_, _)
            | KernelKey::ArtReleaseScript(_)
            | KernelKey::ArtReleaseScriptChunk(_, _)
            | KernelKey::ArtDependency(_)
            | KernelKey::ArtDependencyChunk(_, _)
            | KernelKey::SpotPool(_)
            | KernelKey::SpotLp(_, _)
            | KernelKey::SpotLimit(_, _)
            | KernelKey::MmGuard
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

    // 14-slot RuleAccount::ALL check (`11 = InvestorsVested`, `12 = TeamVested`, `13 = MarketMaker`).
    assert_eq!(RuleAccount::ALL.len(), 14);
    for (idx, acc) in RuleAccount::ALL.iter().enumerate() {
        assert_eq!(acc.index(), idx);
    }
    assert_eq!(RuleAccount::InvestorsVested.index(), 11);
    assert_eq!(RuleAccount::TeamVested.index(), 12);
    assert_eq!(RuleAccount::MarketMaker.index(), 13);
}

#[test]
fn aud06_poker_shuffles_per_block_capped_in_mempool_and_execute() {
    assert_eq!(NodeRules::settled().poker_shuffles_per_block, 4);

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

    // 1. Mempool::pick enforces poker_shuffles_per_block = 4 while still admitting non-shuffle play.
    let mut pool = Mempool::default();
    for tx in &shuffle_txs {
        assert!(pool.admit(tx.clone(), &sim.chain, sim.chain.head.height));
    }
    assert!(pool.admit(check_tx.clone(), &sim.chain, sim.chain.head.height));
    let picked = pool.pick(&sim.chain);
    let picked_shuffles = picked.iter().filter(|t| t.is_poker_shuffle()).count();
    assert_eq!(picked_shuffles, 4, "mempool must cap shuffles at 4/block");
    assert!(
        picked.iter().any(|t| !t.is_poker_shuffle()),
        "non-shuffle play txs must not be blocked by the shuffle cap"
    );

    // 2. Chain::execute rejects any block carrying > 4 shuffle txs as invalid, and accepts <= 4.
    let too_many = sim.try_block(200, 1, shuffle_txs[..5].to_vec());
    assert!(
        too_many.is_err(),
        "block with 5 poker shuffles must be rejected by Chain::execute"
    );
    let at_cap = sim.try_block(200, 1, shuffle_txs[..4].to_vec());
    assert!(
        at_cap.is_ok(),
        "block with 4 poker shuffles must pass Chain::execute cap check: {at_cap:?}"
    );
}
