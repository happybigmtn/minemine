//! Every field of the money kernel's state is under the state root, and comes back from a
//! snapshot's bytes.
//!
//! The kernel has no byte form of its own, so the node writes each leaf field by field
//! (`kcodec.rs`). A field the node does not write is not under the root: two validators could
//! disagree on it and sign the same block, and a validator that restarts or syncs would lose it.
//! This test changes one field at a time and requires two things of each change: the state root
//! is another root, and the state read back from `Chain::state_bytes` is the changed state.
//!
//! The list cannot fall behind the kernel. Each struct of the kernel's state is taken apart
//! here with every field named and no `..`, so a field the kernel gains does not compile until
//! it is given a change below, or is named as not a leaf with the reason.
use mine_kernel::custody::{Action, Config, Custody, GenesisCustody, Policy, Proposal, Quorum};
use mine_kernel::meme_curve::{Curve, Market, MemeAuction, TickerKey, TickerMarket, Trade};
use mine_kernel::spot::{SpotLimit, SpotPool};
use mine_kernel::{
    biz::{
        AssetKind, AttributionFormat, Cadence, ClaimStyle, CompartmentId, CustodyEntry, CustodyMap,
        DistributionRule, EligibilityRule, EmergencyRights, FundedClaim, GatesEvidence,
        HolderAccount, IssuanceBasis, IssuanceCurve, IssuanceRule, IssuanceTiming, IssueRem,
        Lifecycle, MatchRake, Obligation, OwnershipAsset, PayeeRef, PoolAuthority, PoolLedger,
        PoolManifest, PoolQueued, PoolState, ProductEntry, ProductRegistry, RakeAttribution, Rate,
        Receipt, ReceiptKey, RegistryRule, RevenueSource, RiskPolicy, ShareRule, TierEdge,
    },
    perp::{PayoutConvention, PerpIssuance, PerpMarket, PerpPosition, PerpRules, PerpUnderlier},
    state::{
        Bank, DayBudgets, Ending, Hold, Ladder, LaneUse, Mining, Notice, Opened, Pool, Revenue,
        Seat, Session, Share, Supply, Table, Waiting,
    },
    underlier::{
        AdmissionRecord, DailySample, FillSide, GapSamples, HeadQuote, LiabilityBound,
        ListingState, Mark, MarkTransform, NdfManifest, StaleLiqPolicy,
    },
    Account, AccountId, ArtDependency, ArtRelease, ArtReleaseScript, ArtToken, Asset, Authoriser,
    BusinessId, Change, DayTally, EdgeAccount, EmberRule, Exposure, Forward, FwdBank,
    FwdObligation, GameId, Hearth, HouseBank, HouseRound, Instructions, JackpotPool, KeyRing,
    Lobby, MmGuardState, MmVenue, MmVenueState, Payee, PendingUpgrade, PlaceHolder, PoolEnd,
    PoolTerms, Position, ProductId, Queued, RuleAccount, SessionKey, Settled, SharedRound, Side,
    SpotAsset, SpotSide, Stake, StakeToken, State, TableId, TableKind, VaultStatus, MINE,
};
use mine_kernel::graduation::{DropGraduation, GradCommit, GradStage};
use mine_kernel::staking::{VeEpochDelta, VeEpochSnapshot, VeLock, VePool};
use mine_node::{exec::Chain, kstate::KernelBytes, local::Local};

type Mutation = (&'static str, Box<dyn Fn(&mut State)>);

/// The changes of one struct's fields, one for each field named before `;`. Fields after
/// `not leaves:` are named and not changed: each is a function of leaves, or is never set
/// between blocks.
macro_rules! fields {
    ($ty:ident { $($field:ident => |$s:ident| $change:expr),* $(,)? } $(not leaves: $($derived:ident),*)?) => {{
        // Every field of the struct, by name: a new one stops this compiling.
        let _ = |x: &$ty| {
            let $ty { $($field: _,)* $($($derived: _,)*)? } = x;
        };
        let list: Vec<Mutation> = vec![$((
            concat!(stringify!($ty), "::", stringify!($field)),
            Box::new(|$s: &mut State| $change) as Box<dyn Fn(&mut State)>,
        )),*];
        list
    }};
}

fn a(n: u8) -> AccountId {
    AccountId([n; 32])
}

const LOBBY: Lobby = Lobby { tier: 1, room: 0 };
const BIZ: BusinessId = BusinessId(7);
const PROD: ProductId = ProductId(3);
const PAYEE: PayeeRef = PayeeRef {
    kind: 1,
    id: [9; 32],
};
const RKEY: ReceiptKey = ReceiptKey {
    business: BIZ,
    product: PROD,
    activity: 5,
};

fn account(s: &mut State) -> &mut Account {
    s.accounts.get_mut(&a(1)).unwrap()
}
/// The account's written owners, written down first if they were not.
fn written(s: &mut State) -> &mut mine_kernel::OwnerSet {
    let ring = ring(s);
    if !matches!(ring.authoriser, Authoriser::Owners(_)) {
        ring.authoriser = Authoriser::Owners(mine_kernel::OwnerSet {
            owners: vec![mine_kernel::Owner::Key([1; 32])],
            pending: None,
        });
    }
    match &mut ring.authoriser {
        Authoriser::Owners(set) => set,
        Authoriser::AccountKey => unreachable!("just written"),
    }
}

/// An open house round, made the first time it is asked for.
fn house_round(s: &mut State) -> &mut HouseRound {
    if !s.house_rounds.contains_key(&77) {
        s.house_rounds.insert(
            77,
            HouseRound {
                hand: None,
                account: a(1),
                game: GameId(100),
                stake: MINE,
                most_stake: 2 * MINE,
                max_profit: MINE,
                cost: 1,
                cost_frac: 2,
                opened_ms: 5,
                decided: false,
                shared: None,
                long: false,
                feed: 0,
            },
        );
    }
    s.house_rounds.get_mut(&77).unwrap()
}

/// A jackpot pool, made the first time it is asked for.
fn jackpot(s: &mut State) -> &mut JackpotPool {
    if s.house_pools.get(&GameId(100)).is_none() {
        s.house_pools.insert(
            GameId(100),
            JackpotPool {
                terms: PoolTerms {
                    feed_bps: 100,
                    reserve_bps: 2_000,
                    ceiling: 50 * MINE,
                    start: MINE,
                    end: PoolEnd::Draw,
                },
                balance: 1,
                reserve: 2,
                fed: 3,
                rolled_in: 0,
                won: 0,
                ended: 0,
                wins: 0,
                last: vec![(a(1), 3)],
            },
        );
    }
    s.house_pools.get_mut(&GameId(100)).unwrap()
}

/// An account's casino day, made the first time it is asked for.
fn day(s: &mut State) -> &mut DayTally {
    if s.house_days.get(&a(1)).is_none() {
        s.house_days.insert(
            a(1),
            DayTally {
                day: 0,
                staked: 3,
                returned: 1,
                cost: 1,
                cost_frac: 0,
                taken: 0,
            },
        );
    }
    s.house_days.get_mut(&a(1)).unwrap()
}

/// An open shared round, made the first time it is asked for.
fn shared(s: &mut State) -> &mut SharedRound {
    if s.house_shared.get(&76).is_none() {
        s.house_shared.insert(
            76,
            SharedRound {
                game: GameId(100),
                exposure: MINE,
                books: 1,
                long: false,
                won: 0,
                lost: 0,
                staked: MINE,
                returns: vec![2 * MINE, 0],
                settled: 0,
                hour: 0,
                hour_profit: MINE,
            },
        );
    }
    s.house_shared.get_mut(&76).unwrap()
}

/// A waiting winner, made the first time it is asked for.
fn queued(s: &mut State) -> &mut Queued {
    if !s.house_queue.contains_key(&5) {
        s.house_queue.insert(
            5,
            Queued {
                account: a(1),
                owed: MINE,
                round: 77,
            },
        );
    }
    s.house_queue.get_mut(&5).unwrap()
}

/// A casino game's exposure, made the first time it is asked for.
fn exposure(s: &mut State) -> &mut Exposure {
    if !s.house_tables.contains_key(&GameId(100)) {
        s.house_tables.insert(GameId(100), Exposure::default());
    }
    s.house_tables.get_mut(&GameId(100)).unwrap()
}

/// An account's EDGE, made the first time it is asked for.
fn edge(s: &mut State) -> &mut EdgeAccount {
    if !s.house_edge.contains_key(&a(1)) {
        s.house_edge.insert(a(1), EdgeAccount::default());
    }
    s.house_edge.get_mut(&a(1)).unwrap()
}

fn ring(s: &mut State) -> &mut KeyRing {
    s.keys.get_mut(&a(1)).unwrap()
}
fn stake(s: &mut State) -> &mut Stake {
    s.stakes.get_mut(&a(3)).unwrap()
}
fn hold(s: &mut State) -> &mut Hold {
    s.holds.get_mut(&(LOBBY, a(5))).unwrap()
}
fn table(s: &mut State) -> &mut Table {
    s.tables.get_mut(&TableId(12)).unwrap()
}
fn session(s: &mut State) -> &mut Session {
    s.sessions.get_mut(&a(10)).unwrap()
}
fn waiting(s: &mut State) -> &mut Waiting {
    s.waiting.get_mut(&a(12)).unwrap()
}
fn share(s: &mut State) -> &mut Share {
    s.shares.get_mut(&(7, a(1))).unwrap()
}

/// A local network's first state with something in every collection, so that every field has
/// an entry to be changed in.
fn populated() -> Chain {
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
    let config = Config {
        main: Quorum {
            signers: vec![a(1)],
            threshold: 1,
        },
        policy: Policy::default(),
        salt: [7; 32],
    };
    let mut chain = local
        .genesis()
        .with_custody(GenesisCustody {
            investors: Some(config),
            ..GenesisCustody::default()
        })
        .build()
        .unwrap();
    let s = &mut chain.kernel;
    let vault = custody(s);
    vault.next_nonce = 1;
    vault.proposals[0] = Some(Proposal {
        nonce: 0,
        expires_ms: 1_800_000_010_000,
        action: Action::Transfer {
            asset: mine_kernel::AssetId::MINE,
            to: a(2),
            amount: MINE,
        },
        approvals: 1,
        cancellations: 0,
        ready_ms: Some(1_800_000_000_000),
    });
    s.accounts.insert(
        a(1),
        Account {
            inviter: Some(a(2)),
            ..Account::default()
        },
    );
    s.born.insert((0, a(1)));
    s.keys.insert(
        a(1),
        KeyRing {
            authoriser: Authoriser::AccountKey,
            floor: 3,
            keys: vec![SessionKey {
                key: a(40),
                scope: 3,
                limit: MINE,
                tips: 1,
                expires: 900,
                nonce: 4,
                day: 0,
                spent: 2,
                tipped: 1,
                general_epoch: 0,
                general: 1,
                prompted: false,
            }],
            prompted: mine_kernel::Prompted::default(),
            spare_epoch: 0,
            spare: 0,
        },
    );
    s.stakes.insert(a(3), Stake::default());
    s.shares.insert((7, a(1)), Share::default());
    s.holds.insert(
        (LOBBY, a(5)),
        Hold {
            payee: Payee::Session(a(5)),
            amount: MINE,
            bound: 0,
        },
    );
    s.tables.insert(
        TableId(12),
        Table {
            game: GameId(1),
            lobby: LOBBY,
            kind: TableKind::Batched,
            buy_in: MINE,
            seats: vec![Seat {
                key: a(8),
                payee: Payee::Mandate(a(8)),
                bound: 0,
            }],
            pool: MINE,
            opened_ms: 1,
            refundable: true,
        },
    );
    s.sessions.insert(
        a(10),
        Session {
            owner: a(11),
            escrow: 5,
            funded: 6,
            expires_epoch: 7,
            agent_bps: 8,
            open: 9,
        },
    );
    for (id, sell, price) in [(a(12), Asset::Ember, 10u128), (a(13), Asset::Mine, 20)] {
        s.waiting.insert(
            id,
            Waiting {
                sell,
                amount: 3,
                min_out: 2,
                then_stake: false,
                price_key: price,
            },
        );
        match sell {
            Asset::Ember => s.waiting_sell_embers.insert((price, id)),
            Asset::Mine => s.waiting_sell_mine.insert((price, id)),
        };
    }
    s.revenue.played_today.insert(a(14), 1);
    s.revenue.played_closed.insert(a(15), 2);
    s.mining.landed.push((7, 0b101));
    s.notices.push(Notice {
        change: Change::FirstGrantsADay(9),
        epoch: 400,
    });
    s.suspended.insert(GameId(44));
    s.barred.insert(a(19));
    s.positions.insert(
        a(21),
        Position {
            contract: 1,
            buy: 3,
            sell: 0,
            set: s.forward.set,
        },
    );
    s.settled.insert(
        7,
        Settled {
            price: 9,
            floor: 4,
            set: 5,
            buy: 1,
            sell: 2,
            owed: 3,
            pot: 60,
        },
    );
    s.forward.prices.push(1_000_000_000);
    s.fwd_queue.insert(
        2,
        Queued {
            account: a(22),
            owed: 11,
            round: 3,
        },
    );
    s.fwd_obligations.insert(
        4,
        FwdObligation {
            account: a(23),
            side: Side::Buy,
            contract: 1,
            margin: 5 * MINE,
            max_profit: 10 * MINE,
            opened_ms: 99,
        },
    );
    s.biz_pools.insert(
        BIZ,
        PoolLedger {
            manifest: biz_manifest(),
            backing: 8 * MINE,
            escrow_open: MINE,
            gates: Some(GatesEvidence {
                solvency: [1; 32],
                product_risk: [2; 32],
                authority: [3; 32],
            }),
            ..PoolLedger::default()
        },
    );
    let issuance_rule = biz_ledger(s).manifest.issuance_rule;
    s.biz_obligations.insert(
        (BIZ, 5),
        Obligation {
            account: a(1),
            product: PROD,
            policy_version: 1,
            fee_permitted: Some(true),
            locked: MINE,
            worst: 2 * MINE,
            basis: 3,
            basis_frac: 4,
            issuance_rule,
            delay_closes: 1,
            window: 0,
            activity: 5,
        },
    );
    s.biz_queue.insert(
        (BIZ, 0),
        PoolQueued {
            account: a(2),
            owed: 3,
            obligation: 5,
        },
    );
    s.biz_claims.insert(
        (BIZ, 0),
        FundedClaim {
            account: a(3),
            owed: 4,
            obligation: 6,
        },
    );
    s.biz_accounts.insert(
        (BIZ, a(1)),
        HolderAccount {
            pending: vec![(0, 2)],
            eligible: 3,
            frac: 4,
            checkpoint: 5,
            accrued: 6,
            accrued_frac: 7,
            claimed: 8,
            cum_basis: 9,
            issue_rem: vec![IssueRem {
                num: 1,
                den: 2,
                q: 3,
                r: 4,
            }],
            minted_day: 0,
            minted_today: 0,
        },
    );
    s.biz_pending.insert((BIZ, 0), 3);
    s.biz_closes.insert((BIZ, 0), 4);
    s.biz_products.insert(
        (BIZ, PROD),
        ProductEntry {
            product: PROD,
            claim_style: ClaimStyle::AtSettle,
            open: true,
            rules_hash: [7; 32],
            attribution: AttributionFormat::PotWeighted,
        },
    );
    s.biz_exposure.insert((BIZ, PROD), 8);
    s.biz_payables.insert((BIZ, PAYEE), 9);
    s.biz_matches.insert(
        (BIZ, PROD, 7),
        MatchRake {
            charged: 9,
            attributed: 4,
            fees: 5,
            records: vec![RakeAttribution {
                business: BIZ,
                product: PROD,
                match_id: 7,
                account: a(1),
                format: AttributionFormat::PotWeighted,
                attributed: 4,
                charged: 9,
                policy_version: 1,
                height: 2,
                item: 3,
            }],
        },
    );
    s.biz_receipts.insert(
        RKEY,
        Receipt {
            key: RKEY,
            policy_version: 1,
            account: Some(a(1)),
            height: 2,
            item: 3,
            amount: 4,
            asset: Asset::Mine,
            kind: RevenueSource::ObligationNet { product: PROD },
        },
    );
    s.biz_windows.insert((BIZ, PROD, 0), 10);
    s.perp_markets.insert(PROD, perp_market());
    s.perp_positions.insert(
        (BIZ, 5),
        PerpPosition {
            market: PROD,
            contract: 1,
            side: FillSide::Long,
            entry: 1_000_000_000,
            notional: 10 * MINE,
            leverage: 5,
            boundary: 900_000_000,
            opened: 2,
            rules_version: 1,
            accrued: 3,
            settling: false,
        },
    );
    s.perp_open.insert((PROD, 1, 0, 900_000_000, 5), ());
    s.mm_guard.window = 2;
    s.mm_guard.window_used = 100;
    s.mm_guard.total_actions = 3;
    s.mm_guard.total_volume_mine = 500;
    s.mm_guard.ndf_buy = 7;
    s.mm_guard.ndf_sell = 9;
    s.mm_guard.spot_inventory.insert(SpotAsset::Edge, 42);
    s.mm_guard.venues.insert(
        MmVenue::Ndf,
        MmVenueState {
            anchor_price: 1_000_000_000,
            anchor_window: 2,
            last_anchor_height: 11,
            window_used: 100,
            last_rebalance_height: 11,
            actions: 3,
            volume_mine: 500,
        },
    );
    s.meme_markets.insert(
        (),
        Market {
            opens_at: 1,
            curve: Curve {
                mine_reserve: 10 * MINE,
                meme_supply: 2 * MINE,
            },
            product_fees: MINE,
            mine_fees: MINE,
            last_trade: Some(Trade {
                side: Side::Buy,
                height: 3,
                mine: 12 * MINE,
                meme: 2 * MINE,
            }),
        },
    );
    s.meme_holders.insert(a(1), 2 * MINE);
    s.ve_pools.insert(
        StakeToken::Mine,
        VePool {
            total_locked: 100 * MINE,
            pending_fees: 5 * MINE,
            settled_fees: 20 * MINE,
            claimed_fees: 3 * MINE,
            last_settled_epoch: 2,
            last_total_weight: 9_000 * MINE,
            odd_to_mine: true,
            stream_reservoir: 50 * MINE,
            stream_per_epoch: MINE,
            next_settle_epoch: 3,
            active_bias: [11, 12, 13, 14],
            active_slope: [21, 22, 23, 24],
            acc_r: [31, 32, 33, 34],
            acc_er: [41, 42, 43, 44],
            materialized_fees: 10 * MINE,
        },
    );
    s.ve_locks.insert(
        (StakeToken::Mine, a(1)),
        VeLock {
            amount: 100 * MINE,
            unlock_ms: 1_900_000_000_000,
            auto_extend: false,
            eligible_epoch: 1,
            claimable_mine: 2 * MINE,
            pending_amount: 10 * MINE,
            pending_eligible_epoch: 72,
            next_earn_epoch: 3,
            origin: mine_kernel::LockOrigin::Standard,
            loss_claim_amount: 0,
        },
    );
    s.ve_epoch_deltas.insert(
        (StakeToken::Mine, 4),
        VeEpochDelta {
            bias_add: [1, 2, 3, 4],
            bias_sub: [5, 6, 7, 8],
            slope_add: [9, 10, 11, 12],
            slope_sub: [13, 14, 15, 16],
            snapshot_refs: 2,
        },
    );
    s.ve_epoch_snapshots.insert(
        (StakeToken::Mine, 2),
        VeEpochSnapshot {
            acc_r: [101, 102, 103, 104],
            acc_er: [201, 202, 203, 204],
            refs: 3,
        },
    );
    s.quoting_vault = mine_kernel::ProtocolVault {
        enabled: true,
        initial_capital: 100 * MINE,
        vault_fee_bps: 2_000,
        maker_rebate_bps: 5_000,
        maker_rebate_pool: 5 * MINE,
        fees_earned: 10 * MINE,
        realized_profit: 3 * MINE,
        realized_loss: MINE,
        rebate_epoch: 1,
        rebates_paid_total: 2 * MINE,
        last_sample_ms: 1_000,
    };
    s.vault_markets.insert(
        mine_kernel::QuotedMarket::Ndf,
        mine_kernel::VaultMarket {
            max_mine_inventory: 50 * MINE,
            max_base_inventory: 10 * MINE,
            deployed_mine: 10 * MINE,
            base_inventory: 2 * MINE,
            min_quote_mine: MINE,
            fees_earned: MINE,
            realized_profit: 2 * MINE,
            realized_loss: MINE,
            active: true,
        },
    );
    s.fee_splits.insert(
        mine_kernel::FeeProduct::Odds,
        mine_kernel::FeeBucket {
            product_stakers_total: 4 * MINE,
            mine_stakers_total: 4 * MINE,
            vault_fees_total: 2 * MINE,
            maker_rebates_total: 3 * MINE,
        },
    );
    s.spot_ladders.insert(
        SpotAsset::Edge,
        mine_kernel::SpotLadder {
            anchor_price: mine_kernel::params::PRICE_ONE,
            order_size_base: MINE,
            levels_per_side: 2,
            refresh_ms: 3_000,
            last_refresh_ms: 1_000,
            bid_mine_escrow: 5 * MINE,
            ask_token_escrow: 5 * MINE,
            fee_bps: 25,
            bids: vec![mine_kernel::LadderRung {
                price: mine_kernel::params::PRICE_ONE * 1_000 / 1_003,
                size_base: MINE,
                escrow_mine: MINE,
            }],
            asks: vec![mine_kernel::LadderRung {
                price: mine_kernel::params::PRICE_ONE * 1_003 / 1_000,
                size_base: MINE,
                escrow_mine: 0,
            }],
            active: true,
        },
    );
    s.spot_quotes.insert(
        (SpotAsset::Edge, a(1)),
        mine_kernel::MakerQuote {
            bid_mine: 3 * MINE,
            bid_price: mine_kernel::params::PRICE_ONE - 10,
            ask_tokens: 3 * MINE,
            ask_price: mine_kernel::params::PRICE_ONE + 10,
            placed_height: 4,
        },
    );
    s.maker_scores.insert(
        a(1),
        mine_kernel::MakerScore {
            depth_score_sum: 100,
            samples: 2,
            maker_volume: 50 * MINE,
        },
    );
    s.ndf_guard = mine_kernel::NdfVwapGuard {
        use_spot_vwap: true,
        daily_volume_floor_mine: 10 * MINE,
        oi_cap_bps: 5_000,
        trailing_window_days: 30,
        day_eligible_units: 1_000,
        day_eligible_mine: 20 * MINE,
        day_excluded_mine: 5 * MINE,
        trailing_daily_volumes: vec![15 * MINE],
        dropped_days: 1,
        contracted_makers: [a(9)].into_iter().collect(),
    };
    s.odds_markets.insert(
        1,
        mine_kernel::OddsMarket {
            id: 1,
            source: mine_kernel::OddsSource::SeasonCheckpoint {
                season_id: 1,
                checkpoint_height: 500,
                is_final: false,
            },
            opened_height: 1,
            trade_until_height: 490,
            resolve_by_height: 500,
            taker_fee_bps: 100,
            collateral_escrow: 10 * MINE,
            open_interest: 10 * MINE,
            volume_mine: 10 * MINE,
            next_order_id: 3,
            vault_yes: 5 * MINE,
            vault_no: 5 * MINE,
            vault_cost_basis: 5 * MINE,
            resolution: None,
            resolved_height: 0,
        },
    );
    s.odds_orders.insert(
        (1, 1),
        mine_kernel::OddsOrder {
            id: 1,
            market_id: 1,
            owner: mine_kernel::OddsOrderOwner::Vault,
            side: mine_kernel::OddsSide::Buy,
            outcome: mine_kernel::OddsOutcome::Yes,
            price_bps: 4_800,
            remaining_shares: 5 * MINE,
            escrowed_mine: 2 * MINE,
            placed_height: 1,
        },
    );
    s.odds_positions.insert(
        (1, a(1)),
        mine_kernel::OddsPosition {
            yes_shares: 5 * MINE,
            no_shares: 5 * MINE,
        },
    );
    s.odds_seasons.insert(
        1,
        mine_kernel::OddsSeason {
            team_a_score: 12,
            team_b_score: 9,
            updated_height: 5,
            finalized: false,
        },
    );
    s.art_releases.insert(
        1,
        ArtRelease {
            release_id: 1,
            artist: a(11),
            code_hash: [0xAB; 32],
            curve_kind: mine_kernel::art::CURVE_RATIONAL_SIGMOID,
            p0: 100 * MINE,
            p_cap: 1_120 * MINE,
            param_a: 128,
            param_b: 3,
            max_active: 256,
            max_mints: 384,
            active_supply: 1,
            next_serial: 1,
            reserve: 100 * MINE,
            mint_fee_bps: 500,
            burn_fee_bps: 500,
            artist_mint_bps: 350,
            artist_burn_bps: 250,
            secondary_fee_bps: 500,
            artist_secondary_bps: 250,
            open_height: 5,
            paused: false,
            reveal_delay_blocks: 300,
            surplus_pool: 0,
            surplus_index_scaled: 0,
        },
    );
    s.art_tokens.insert(
        (1, 1),
        ArtToken {
            release_id: 1,
            serial: 1,
            owner: a(1),
            seed: [0xCD; 32],
            mint_height: 6,
            mint_price: 100 * MINE,
            burned: false,
            burn_height: 0,
            burn_payout: 0,
            listed: true,
            ask_mode: 0,
            ask_price: 250 * MINE,
            ask_height: 7,
            ask_fee_bps: 500,
            revealed: true,
            reveal_height: 306,
            mint_surplus_index_scaled: 0,
        },
    );
    s.art_dependencies.insert(
        1,
        ArtDependency {
            dep_id: 1,
            name_version: b"dep@1.0.0".to_vec(),
            compression: mine_kernel::art::ART_COMPRESSION_NONE,
            chunk_count: 1,
            stored_bytes: 4,
            uncompressed_bytes: 4,
            stored_blake3: [0x11; 32],
            stored_sha256: [0x22; 32],
            uncompressed_blake3: [0x11; 32],
            uncompressed_sha256: [0x22; 32],
            sealed: true,
        },
    );
    s.art_dep_chunks.insert((1, 0), b"code".to_vec());
    s.drop_graduations
        .insert(SpotAsset::Edge, DropGraduation::default());
    s.grad_commits.insert(
        (SpotAsset::Edge, a(1)),
        GradCommit {
            commit_hash: [0x55; 32],
            locked_qty: 100,
            revealed: false,
            ask_price: 2 * MINE,
            bond_mine: 5 * MINE,
        },
    );
    let doge = TickerKey::normalize("DOGE").unwrap();
    let pepe = TickerKey::normalize("PEPE").unwrap();
    s.meme_auctions.insert(
        doge,
        MemeAuction {
            opener: a(1),
            high_bidder: a(2),
            high_bid: 10 * MINE,
            opened_ms: 1_000,
            close_ms: 301_000,
            bid_count: 2,
        },
    );
    s.meme_tickers.insert(
        pepe,
        TickerMarket {
            winner: a(1),
            winning_bid: 100 * MINE,
            opens_at: 2,
            curve: Curve {
                mine_reserve: 95 * MINE,
                meme_supply: 9_410 * MINE,
            },
            product_fees: 2 * MINE,
            mine_fees: 3 * MINE,
            last_trade: Some(Trade {
                side: Side::Buy,
                height: 2,
                mine: 95 * MINE,
                meme: 9_410 * MINE,
            }),
        },
    );
    s.meme_ticker_holders.insert((pepe, a(1)), 9_410 * MINE);
    s.art_release_scripts.insert(
        1,
        ArtReleaseScript {
            release_id: 1,
            bundle_format: mine_kernel::art::ART_BUNDLE_FORMAT_RSARTB01,
            compression: mine_kernel::art::ART_COMPRESSION_GZIP,
            entry_point: b"viewer.html".to_vec(),
            trait_schema: b"{\"activeProfile\":\"barelyHuman10\"}".to_vec(),
            dependency_ids: vec![1],
            chunk_count: 1,
            stored_bytes: 4,
            uncompressed_bytes: 8,
            stored_blake3: [0x33; 32],
            stored_sha256: [0x44; 32],
            uncompressed_blake3: [0x55; 32],
            uncompressed_sha256: [0x66; 32],
            code_hash_blake3: [0xAB; 32],
            code_hash_sha256: [0x77; 32],
            sealed: true,
        },
    );
    s.art_release_script_chunks.insert((1, 0), b"gzip".to_vec());
    sync_derived_indices(s);
    chain
}

fn sync_derived_indices(s: &mut State) {
    s.stake_expiries = mine_kernel::store::Set::new();
    for (id, st) in &s.stakes {
        if st.leaving > 0 {
            s.stake_expiries.insert((st.leave_day, *id));
        }
        if st.lock_end_day > 0 {
            s.stake_expiries.insert((st.lock_end_day, *id));
        }
    }
    s.house_day_active = mine_kernel::store::Set::new();
    for (id, t) in &s.house_days {
        s.house_day_active.insert((t.day, *id));
    }
    s.house_pending_accounts = mine_kernel::store::Set::new();
    for (id, a) in &s.house_edge {
        for (d, _) in &a.pending {
            s.house_pending_accounts.insert((*d, *id));
        }
    }
    s.biz_pending_accounts = mine_kernel::store::Set::new();
    for ((b, id), a) in &s.biz_accounts {
        for (p, _) in &a.pending {
            s.biz_pending_accounts.insert((*b, *p, *id));
        }
    }
    s.biz_receipt_expiries = mine_kernel::store::Set::new();
    for (key, rec) in &s.biz_receipts {
        s.biz_receipt_expiries.insert((rec.height, *key));
    }
    s.spot_limit_index = mine_kernel::store::Set::new();
    for ((asset, id), l) in &s.spot_limits {
        s.spot_limit_index
            .insert((*asset, l.side, l.price_key, *id));
    }
    s.spot_lp_maturities = mine_kernel::store::Set::new();
    for ((asset, id), rew) in &s.spot_lp_rewards {
        if rew.pending_shares > 0 {
            s.spot_lp_maturities
                .insert((*asset, rew.pending_eligible_epoch, *id));
        }
    }
}

/// The listing the populated PERP market's leaf holds — every economic value explicit, as a
/// fixture: the payout convention is the linear arm selected by hand, never a default.
fn perp_market() -> PerpMarket {
    PerpMarket {
        business: BIZ,
        underlier: 1,
        source: PerpUnderlier::Ndf,
        manifest: ndf_manifest(),
        record: AdmissionRecord {
            admitted_at: 1,
            admitted_contract: 1,
            min_depth: MINE,
            gate_bps: 500,
            min_manip_cost: 2 * MINE,
            manip_cost_estimate: 3 * MINE,
            worst_mark_gap_bps: 1_000,
            liquidation_buffer_bps: 500,
            admitted_leverage: 5,
        },
        rules: PerpRules {
            payout: Some(PayoutConvention::LinearReturn),
            issuance: Some(PerpIssuance {
                timing: IssuanceTiming::AtSettle,
                basis: IssuanceBasis::CumulativeCurve,
            }),
            min_position_margin: MINE,
            admission_stop_trigger: 25,
            hold_bps: 0,
            vault_bps: 0,
            payee_bps: 0,
            payee: None,
            allow_increase: false,
            force_close_at_cutoff: true,
        },
        state: ListingState::Active,
        live_contract: 1,
        last_mark: Some(Mark {
            price: 1_000_000_000,
            height: 1,
        }),
        seen: true,
        samples: vec![DailySample {
            day: 0,
            price: 1_000_000_000,
            height: 1,
            gap_filled: false,
        }],
        head_quotes: vec![HeadQuote {
            height: 1,
            price: 1_000_000_000,
        }],
        oi_long: 10 * MINE,
        oi_short: 0,
        worst_sum: 2 * MINE,
        positions: 1,
        starved: 0,
        admission_stopped: false,
    }
}

/// The NDF listing manifest the fixture market carries — every field a fixture value.
fn ndf_manifest() -> NdfManifest {
    NdfManifest {
        first_contract: 1,
        max_obs_age_blocks: 100,
        gap_samples: GapSamples::CountAsObserved,
        transform: MarkTransform::Identity,
        stale_liq_policy: StaleLiqPolicy::SuspendLiquidation,
        max_liquidations_per_block: 4,
        entry_bps: 10,
        exit_bps: 10,
        max_slippage_bps: 100,
        expiry_admission_cutoff: 2,
        max_liability: 1_000 * MINE,
        liability_bound: LiabilityBound::ProportionalMaxWin {
            max_move_bps: 4_000,
            max_win: MINE,
        },
        market_budget: 100 * MINE,
        aggregate_budget: 1_000 * MINE,
        max_leverage: 5,
        max_position_margin: 10 * MINE,
        max_position_notional: 100 * MINE,
        min_depth: MINE,
        gate_bps: 500,
        min_manip_cost: 2 * MINE,
        worst_mark_gap_bps: 1_000,
        liquidation_buffer_bps: 500,
    }
}

/// Synthetic legacy leaf, not a deployed snapshot. Keep its bytes stable for old committed roots.
#[test]
fn legacy_obligation_leaf_round_trips_byte_for_byte() {
    let bytes = include_bytes!("data/ps06-legacy-obligation.bin");
    let ob = mine_node::kcodec::read_biz_obligation(bytes).expect("legacy obligation");
    assert_eq!(ob.account, a(1));
    assert_eq!((ob.product, ob.policy_version), (ProductId(2), 3));
    assert_eq!((ob.locked, ob.worst, ob.basis, ob.basis_frac), (4, 5, 6, 7));
    assert_eq!(
        ob.issuance_rule,
        IssuanceRule {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::ExpectedCost,
            rate: Rate { num: 8, den: 9 },
            curve: None,
        }
    );
    assert_eq!((ob.delay_closes, ob.window, ob.activity), (10, 11, 12));
    assert_eq!(ob.fee_permitted, None);
    assert_eq!(
        mine_node::kcodec::biz_obligation(&ob).as_slice(),
        bytes.as_slice()
    );
}

#[test]
fn obligation_fee_permission_has_distinct_canonical_bytes() {
    let legacy = include_bytes!("data/ps06-legacy-obligation.bin");
    for (tag, permission) in [(0, false), (1, true)] {
        let mut bytes = legacy.to_vec();
        bytes.push(tag);
        let ob = mine_node::kcodec::read_biz_obligation(&bytes).expect("pinned obligation");
        assert_eq!(ob.fee_permitted, Some(permission));
        assert_eq!(mine_node::kcodec::biz_obligation(&ob), bytes);
        bytes.push(0);
        assert!(mine_node::kcodec::read_biz_obligation(&bytes).is_none());
    }
    let mut invalid = legacy.to_vec();
    invalid.push(2);
    assert!(mine_node::kcodec::read_biz_obligation(&invalid).is_none());
}

/// The manifest the populated pool's ledger carries.
fn biz_manifest() -> PoolManifest {
    PoolManifest {
        business_id: BIZ,
        policy_version: 1,
        keep_versions: 2,
        revenue_sources: vec![
            RevenueSource::ObligationNet { product: PROD },
            RevenueSource::ObligationFees { product: PROD },
            RevenueSource::TableRake { game: GameId(1) },
        ],
        custody_accounts: CustodyMap {
            entries: vec![
                CustodyEntry {
                    compartment: CompartmentId::Vault,
                    asset: Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Payable,
                    asset: Asset::Mine,
                    owner: Some(a(9)),
                },
            ],
        },
        ownership_asset: OwnershipAsset {
            kind: AssetKind::EconomicOnly,
            transferable: false,
        },
        issuance_rule: IssuanceRule {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::CumulativeCurve,
            rate: Rate { num: 1, den: 1 },
            curve: Some(IssuanceCurve { r: 1, f: 2, s: 3 }),
        },
        eligibility_rule: EligibilityRule {
            delay_closes: 1,
            staking_required: false,
        },
        distribution_rule: DistributionRule {
            floor: MINE,
            share: ShareRule::Tiered(vec![
                TierEdge {
                    from: 0,
                    rate: Rate { num: 1, den: 4 },
                },
                TierEdge {
                    from: 10 * MINE,
                    rate: Rate { num: 1, den: 2 },
                },
            ]),
            cadence: Cadence::Manual,
            min_sharing: 1,
        },
        risk_policy: RiskPolicy {
            obligation_bps: 10_000,
            long_obligation_bps: 10_000,
            window_bps: 10_000,
            open_bps: 10_000,
            window_ms: 60_000,
            min_capacity: MINE,
        },
        product_registry: ProductRegistry {
            rule: RegistryRule::Allowlist(vec![PROD]),
            products: vec![PROD],
        },
        lifecycle: Lifecycle {
            state: PoolState::Active,
            proposed_ms: 1,
            qualified_ms: 2,
            activated_ms: 3,
        },
        authority: PoolAuthority {
            admin: mine_kernel::Authority::AccountKey,
            funder: a(9),
            notice_epochs: 0,
            emergency: EmergencyRights {
                may_pause_obligations: true,
                may_wind_down: true,
            },
        },
    }
}

fn biz_ledger(s: &mut State) -> &mut PoolLedger {
    s.biz_pools.get_mut(&BIZ).unwrap()
}

fn biz_ob(s: &mut State) -> &mut Obligation {
    s.biz_obligations.get_mut(&(BIZ, 5)).unwrap()
}

fn biz_queued(s: &mut State) -> &mut PoolQueued {
    s.biz_queue.get_mut(&(BIZ, 0)).unwrap()
}

fn biz_claim(s: &mut State) -> &mut FundedClaim {
    s.biz_claims.get_mut(&(BIZ, 0)).unwrap()
}

fn biz_holder(s: &mut State) -> &mut HolderAccount {
    s.biz_accounts.get_mut(&(BIZ, a(1))).unwrap()
}

fn biz_receipt(s: &mut State) -> &mut Receipt {
    s.biz_receipts.get_mut(&RKEY).unwrap()
}

fn biz_product(s: &mut State) -> &mut ProductEntry {
    s.biz_products.get_mut(&(BIZ, PROD)).unwrap()
}

fn perp_mkt(s: &mut State) -> &mut PerpMarket {
    s.perp_markets.get_mut(&PROD).unwrap()
}

fn perp_pos(s: &mut State) -> &mut PerpPosition {
    s.perp_positions.get_mut(&(BIZ, 5)).unwrap()
}

fn perp_rules(s: &mut State) -> &mut PerpRules {
    &mut perp_mkt(s).rules
}

fn biz_match(s: &mut State) -> &mut MatchRake {
    s.biz_matches.get_mut(&(BIZ, PROD, 7)).unwrap()
}

fn biz_attribution(s: &mut State) -> &mut RakeAttribution {
    &mut biz_match(s).records[0]
}

fn meme_market(s: &mut State) -> &mut Market {
    s.meme_markets.get_mut(&()).unwrap()
}
fn meme_trade(s: &mut State) -> &mut Trade {
    meme_market(s).last_trade.as_mut().unwrap()
}
fn art_rel(s: &mut State) -> &mut ArtRelease {
    s.art_releases.get_mut(&1).unwrap()
}

fn art_tok(s: &mut State) -> &mut ArtToken {
    s.art_tokens.get_mut(&(1, 1)).unwrap()
}

fn art_script(s: &mut State) -> &mut ArtReleaseScript {
    s.art_release_scripts.get_mut(&1).unwrap()
}

fn art_dep(s: &mut State) -> &mut ArtDependency {
    s.art_dependencies.get_mut(&1).unwrap()
}

fn custody(s: &mut State) -> &mut Custody {
    let account = s.custody_beneficiaries[0].unwrap();
    s.custody.get_mut(&account).unwrap()
}

fn proposal(s: &mut State) -> &mut Proposal {
    custody(s).proposals[0].as_mut().unwrap()
}

fn mutations() -> Vec<Mutation> {
    let mut all = Vec::new();
    all.extend(fields!(State {
        // Only the parameters a notice can change are state; each is changed below.
        params => |s| s.params.bots_daily_budget += 1,
        height => |s| s.height += 1,
        time_ms => |s| s.time_ms += 1,
        epoch => |s| s.epoch += 1,
        day => |s| s.day += 1,
        supply => |s| s.supply.owed += 1,
        accounts => |s| {
            s.accounts.remove(&a(1));
            s.born.remove(&(0, a(1)));
        },
        custody => |s| custody(s).spent += 1,
        custody_beneficiaries => |s| s.custody_beneficiaries.swap(0, 1),
        shares => |s| {
            s.shares.remove(&(7, a(1)));
        },
        rule => |s| s.rule[0] += 1,
        mining => |s| s.mining.pending += 1,
        opened => |s| s.opened.staking = !s.opened.staking,
        budgets => |s| s.budgets.lights += 1,
        holds => |s| {
            s.holds.remove(&(LOBBY, a(5)));
        },
        tables => |s| {
            s.tables.remove(&TableId(12));
        },
        next_table => |s| s.next_table += 1,
        suspended => |s| {
            s.suspended.insert(GameId(45));
        },
        sessions => |s| {
            s.sessions.remove(&a(10));
        },
        keys => |s| {
            s.keys.remove(&a(1));
        },
        stakes => |s| {
            s.stakes.remove(&a(3));
        },
        pool => |s| s.pool.mine += 1,
        bank => |s| s.bank.mine += 1,
        incentives => |s| s.incentives += 1,
        revenue => |s| s.revenue.mine_today += 1,
        waiting => |s| {
            s.waiting.remove(&a(13));
            s.waiting_sell_mine.remove(&(20, a(13)));
        },
        ending => |s| s.ending.done = !s.ending.done,
        places => |s| s.places[1] = PlaceHolder::Outsider(a(18)),
        barred => |s| {
            s.barred.insert(a(20));
        },
        ladder => |s| s.ladder.moves += 1,
        notices => |s| {
            s.notices.pop();
        },
        forward => |s| s.forward.pot += 1,
        positions => |s| {
            s.positions.remove(&a(21));
        },
        settled => |s| {
            s.settled.remove(&7);
        },
        fwd_queue => |s| {
            s.fwd_queue.remove(&2);
        },
        fwd_obligations => |s| {
            s.fwd_obligations.remove(&4);
        },
        rewards => |s| s.rewards += 1,
        house => |s| s.house.cash += 1,
        house_rounds => |s| {
            house_round(s);
        },
        house_queue => |s| {
            queued(s);
        },
        house_tables => |s| {
            exposure(s);
        },
        house_edge => |s| {
            edge(s);
        },
        house_pending => |s| {
            s.house_pending.insert(3, 9);
        },
        house_closes => |s| {
            s.house_closes.insert(3, 9);
        },
        house_shared => |s| {
            shared(s);
        },
        house_pools => |s| {
            jackpot(s);
        },
        house_days => |s| {
            day(s);
        },
        hearth => |s| s.hearth.gifts += 1,
        biz_pools => |s| {
            s.biz_pools.insert(BusinessId(9), PoolLedger::default());
        },
        biz_obligations => |s| {
            let ob = *biz_ob(s);
            s.biz_obligations.insert((BIZ, 6), ob);
        },
        biz_queue => |s| {
            let q = *biz_queued(s);
            s.biz_queue.insert((BIZ, 1), q);
        },
        biz_claims => |s| {
            let c = *biz_claim(s);
            s.biz_claims.insert((BIZ, 1), c);
        },
        biz_accounts => |s| {
            let h = biz_holder(s).clone();
            s.biz_accounts.insert((BIZ, a(9)), h);
        },
        biz_pending => |s| {
            s.biz_pending.insert((BIZ, 1), 9);
        },
        biz_closes => |s| {
            s.biz_closes.insert((BIZ, 1), 9);
        },
        biz_products => |s| {
            let e = *biz_product(s);
            s.biz_products.insert((BIZ, ProductId(9)), e);
        },
        biz_exposure => |s| {
            s.biz_exposure.insert((BIZ, ProductId(9)), 9);
        },
        biz_payables => |s| {
            s.biz_payables.insert((BIZ, PayeeRef { kind: 2, id: [8; 32] }), 9);
        },
        biz_receipts => |s| {
            let r = *biz_receipt(s);
            s.biz_receipts.insert(ReceiptKey { activity: 6, ..r.key }, r);
        },
        biz_windows => |s| {
            s.biz_windows.insert((BIZ, PROD, 1), 9);
        },
        perp_markets => |s| {
            s.perp_markets.remove(&PROD);
        },
        perp_positions => |s| {
            s.perp_positions.remove(&(BIZ, 5));
        },
        perp_open => |s| {
            s.perp_open.remove(&(PROD, 1, 0, 900_000_000, 5));
        },
        biz_matches => |s| {
            let m = biz_match(s).clone();
            s.biz_matches.insert((BIZ, ProductId(9), 7), m);
        },
        meme_markets => |s| {
            s.meme_markets.remove(&());
            s.meme_holders.remove(&a(1));
        },
        meme_holders => |s| {
            s.meme_holders.remove(&a(1));
        },
        ve_pools => |s| {
            s.ve_pools.insert(
                StakeToken::Edge,
                VePool {
                    total_locked: MINE,
                    ..VePool::default()
                },
            );
        },
        ve_locks => |s| {
            s.ve_locks.insert(
                (StakeToken::Edge, a(2)),
                VeLock {
                    amount: MINE,
                    ..VeLock::default()
                },
            );
        },
        ve_epoch_deltas => |s| {
            s.ve_epoch_deltas.insert(
                (StakeToken::Edge, 10),
                VeEpochDelta {
                    snapshot_refs: 1,
                    ..VeEpochDelta::default()
                },
            );
        },
        ve_epoch_snapshots => |s| {
            s.ve_epoch_snapshots.insert(
                (StakeToken::Edge, 5),
                VeEpochSnapshot {
                    refs: 1,
                    ..VeEpochSnapshot::default()
                },
            );
        },
        art_releases => |s| {
            let mut rel = *art_rel(s);
            rel.release_id = 2;
            s.art_releases.insert(2, rel);
        },
        art_tokens => |s| {
            let mut tok = *art_tok(s);
            tok.serial = 2;
            s.art_tokens.insert((1, 2), tok);
        },
        art_release_scripts => |s| {
            let mut sc = art_script(s).clone();
            sc.release_id = 2;
            s.art_release_scripts.insert(2, sc);
        },
        art_release_script_chunks => |s| {
            s.art_release_script_chunks.insert((1, 1), b"next".to_vec());
        },
        art_dependencies => |s| {
            let mut d = art_dep(s).clone();
            d.dep_id = 2;
            s.art_dependencies.insert(2, d);
        },
        art_dep_chunks => |s| {
            s.art_dep_chunks.insert((1, 1), b"more".to_vec());
        },
        spot_pools => |s| {
            s.spot_pools.insert(
                SpotAsset::Edge,
                SpotPool {
                    mine_reserve: 100,
                    token_reserve: 50,
                    lp_supply: 70,
                    fee_bps: 30,
                    holder_fee_bps: 20,
                    fees_to_holders: 5,
                    active: true,
                    ..SpotPool::default()
                },
            );
        },
        spot_lp => |s| {
            s.spot_lp.insert((SpotAsset::Edge, a(1)), 70);
        },
        spot_lp_rewards => |s| {
            s.spot_lp_rewards.insert(
                (SpotAsset::Edge, a(1)),
                mine_kernel::SpotLpReward {
                    eligible_shares: 70,
                    ..mine_kernel::SpotLpReward::default()
                },
            );
        },
        spot_limits => |s| {
            s.spot_limits.insert(
                (SpotAsset::Biz(BIZ), a(2)),
                SpotLimit {
                    side: SpotSide::SellMine,
                    amount: 10,
                    min_out: 5,
                    price_key: 2_000_000_000,
                },
            );
        },
        mm_guard => |s| {
            s.mm_guard.total_actions += 1;
        },
        quoting_vault => |s| {
            s.quoting_vault.fees_earned += 1;
        },
        vault_markets => |s| {
            s.vault_markets
                .get_mut(&mine_kernel::QuotedMarket::Ndf)
                .unwrap()
                .fees_earned += 1;
        },
        fee_splits => |s| {
            s.fee_splits
                .get_mut(&mine_kernel::FeeProduct::Odds)
                .unwrap()
                .product_stakers_total += 1;
        },
        spot_ladders => |s| {
            s.spot_ladders
                .get_mut(&SpotAsset::Edge)
                .unwrap()
                .last_refresh_ms += 1;
        },
        spot_quotes => |s| {
            s.spot_quotes
                .get_mut(&(SpotAsset::Edge, a(1)))
                .unwrap()
                .bid_mine += 1;
        },
        maker_scores => |s| {
            s.maker_scores.get_mut(&a(1)).unwrap().samples += 1;
        },
        ndf_guard => |s| {
            s.ndf_guard.dropped_days += 1;
        },
        odds_markets => |s| {
            s.odds_markets.get_mut(&1).unwrap().volume_mine += 1;
        },
        odds_orders => |s| {
            s.odds_orders.get_mut(&(1, 1)).unwrap().escrowed_mine += 1;
        },
        odds_positions => |s| {
            s.odds_positions
                .get_mut(&(1, a(1)))
                .unwrap()
                .yes_shares += 1;
        },
        odds_seasons => |s| {
            s.odds_seasons.get_mut(&1).unwrap().team_a_score += 1;
        },
        last_beacon => |s| {
            s.last_beacon[0] ^= 1;
        },
        investors_vested_total => |s| {
            s.investors_vested_total += 1;
        },
        team_vested_total => |s| {
            s.team_vested_total += 1;
        },
        rules_version => |s| {
            s.rules_version += 1;
        },
        schema_version => |s| {
            s.schema_version += 1;
        },
        pending_upgrade => |s| {
            s.pending_upgrade = Some(PendingUpgrade {
                rules_version: 2,
                height: 500,
                not_before_ms: 0,
            });
        },
        external_balances => |s| {
            s.external_balances
                .insert((a(1), mine_kernel::AssetId::USDC), 42);
        },
        bridge => |s| {
            s.bridge.mint_cap = 1_000;
        },
        validator_bonds => |s| {
            s.validator_bonds.insert(
                a(1),
                mine_kernel::ValidatorBond {
                    mine_bond: 100,
                    ..Default::default()
                },
            );
        },
        oracle_feeds => |s| {
            s.oracle_feeds.insert(
                1,
                mine_kernel::OracleFeedState {
                    price: 500,
                    ..Default::default()
                },
            );
        },
        art_burn_bitmap => |s| {
            s.art_burn_bitmap.insert((1, 0), [1; 32]);
        },
        loss_claim_nullifiers => |s| {
            s.loss_claim_nullifiers.insert(0, [1; 4096]);
        },
        season1_points => |s| {
            s.season1_points = Some(mine_kernel::Season1PointsState {
                merkle_root: [0x55; 32],
                current_epoch: 1,
                launch_ms: 1_800_000_000_000,
                pool_cap: 100_000_000 * MINE,
                claimed_total: 0,
                expires_height: 0,
            });
        },
        season1_points_nullifiers => |s| {
            s.season1_points_nullifiers.insert(0, [1; 4096]);
        },
        drop_graduations => |s| {
            s.drop_graduations
                .insert(SpotAsset::RAKE, DropGraduation::default());
        },
        grad_commits => |s| {
            s.grad_commits.insert(
                (SpotAsset::Edge, a(2)),
                GradCommit {
                    commit_hash: [0x77; 32],
                    locked_qty: 50,
                    revealed: true,
                    ask_price: MINE,
                    bond_mine: 0,
                },
            );
        },
        meme_auctions => |s| {
            s.meme_auctions.remove(&TickerKey::normalize("DOGE").unwrap());
        },
        meme_tickers => |s| {
            let pepe = TickerKey::normalize("PEPE").unwrap();
            s.meme_tickers.remove(&pepe);
            s.meme_ticker_holders.remove(&(pepe, a(1)));
        },
        meme_ticker_holders => |s| {
            let pepe = TickerKey::normalize("PEPE").unwrap();
            s.meme_ticker_holders.insert((pepe, a(2)), 2 * MINE);
        },
        meme_trailing_clearing_price => |s| {
            s.meme_trailing_clearing_price += MINE;
        },
        meme_last_settled_ms => |s| {
            s.meme_last_settled_ms += 1_000;
        },
    } not leaves: waiting_sell_embers, waiting_sell_mine, born, batch, art_mint_batch, art_burn_batch, art_buy_batch, art_unrevealed, spot_batch, stake_expiries, house_day_active, house_pending_accounts, biz_pending_accounts, biz_receipt_expiries, spot_limit_index, spot_lp_maturities, storage_deposits, loss_claim, meme_batch, meme_ticker_batch));
    all.extend(fields!(MemeAuction {
        opener => |s| s.meme_auctions.get_mut(&TickerKey::normalize("DOGE").unwrap()).unwrap().opener = a(3),
        high_bidder => |s| s.meme_auctions.get_mut(&TickerKey::normalize("DOGE").unwrap()).unwrap().high_bidder = a(3),
        high_bid => |s| s.meme_auctions.get_mut(&TickerKey::normalize("DOGE").unwrap()).unwrap().high_bid += 1,
        opened_ms => |s| s.meme_auctions.get_mut(&TickerKey::normalize("DOGE").unwrap()).unwrap().opened_ms += 1,
        close_ms => |s| s.meme_auctions.get_mut(&TickerKey::normalize("DOGE").unwrap()).unwrap().close_ms += 1,
        bid_count => |s| s.meme_auctions.get_mut(&TickerKey::normalize("DOGE").unwrap()).unwrap().bid_count += 1,
    }));
    all.extend(fields!(TickerMarket {
        winner => |s| s.meme_tickers.get_mut(&TickerKey::normalize("PEPE").unwrap()).unwrap().winner = a(3),
        winning_bid => |s| s.meme_tickers.get_mut(&TickerKey::normalize("PEPE").unwrap()).unwrap().winning_bid += 1,
        opens_at => |s| s.meme_tickers.get_mut(&TickerKey::normalize("PEPE").unwrap()).unwrap().opens_at += 1,
        curve => |s| s.meme_tickers.get_mut(&TickerKey::normalize("PEPE").unwrap()).unwrap().curve.mine_reserve += 1,
        product_fees => |s| s.meme_tickers.get_mut(&TickerKey::normalize("PEPE").unwrap()).unwrap().product_fees += 1,
        mine_fees => |s| s.meme_tickers.get_mut(&TickerKey::normalize("PEPE").unwrap()).unwrap().mine_fees += 1,
        last_trade => |s| s.meme_tickers.get_mut(&TickerKey::normalize("PEPE").unwrap()).unwrap().last_trade = None,
    }));
    all.extend(fields!(DropGraduation {
        stage => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().stage = GradStage::AuctionCommit,
        base_f_trigger => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().base_f_trigger += 1,
        current_f_trigger => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().current_f_trigger += 1,
        auction_budget => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().auction_budget += 1,
        cum_net_fees => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().cum_net_fees += 1,
        grad_escrow_mine => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().grad_escrow_mine += 1,
        grad_escrow_bps_rem => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().grad_escrow_bps_rem += 1,
        ve_mine_bps_rem => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().ve_mine_bps_rem += 1,
        commit_end_epoch => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().commit_end_epoch += 1,
        reveal_end_epoch => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().reveal_end_epoch += 1,
        commit_epochs => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().commit_epochs += 1,
        reveal_epochs => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().reveal_epochs += 1,
        p_min => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().p_min += 1,
        p_max => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().p_max += 1,
        k_min => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().k_min += 1,
        hhi_max_bps => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().hhi_max_bps += 1,
        max_award_bps => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().max_award_bps += 1,
        fill_min_bps => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().fill_min_bps += 1,
        unrevealed_slash_bps => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().unrevealed_slash_bps += 1,
        rollover_step_bps => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().rollover_step_bps += 1,
        commit_count => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().commit_count += 1,
        escrowed_drop => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().escrowed_drop += 1,
        burned_drop => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().burned_drop += 1,
        rollover_count => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().rollover_count += 1,
        clearing_price => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().clearing_price += 1,
        cleared_tokens => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().cleared_tokens += 1,
        cleared_mine => |s| s.drop_graduations.get_mut(&SpotAsset::Edge).unwrap().cleared_mine += 1,
    }));
    all.extend(fields!(GradCommit {
        commit_hash => |s| s.grad_commits.get_mut(&(SpotAsset::Edge, a(1))).unwrap().commit_hash[0] ^= 1,
        locked_qty => |s| s.grad_commits.get_mut(&(SpotAsset::Edge, a(1))).unwrap().locked_qty += 1,
        revealed => |s| s.grad_commits.get_mut(&(SpotAsset::Edge, a(1))).unwrap().revealed = true,
        ask_price => |s| s.grad_commits.get_mut(&(SpotAsset::Edge, a(1))).unwrap().ask_price += 1,
        bond_mine => |s| s.grad_commits.get_mut(&(SpotAsset::Edge, a(1))).unwrap().bond_mine += 1,
    }));
    all.extend(fields!(Custody {
        config => |s| custody(s).config.policy.epoch_limit = Some(3 * MINE),
        next_nonce => |s| custody(s).next_nonce += 1,
        proposals => |s| custody(s).proposals[0] = None,
        spend_epoch => |s| custody(s).spend_epoch += 1,
        spent => |s| custody(s).spent += 2,
        spend_day => |s| custody(s).spend_day += 1,
        day_spent => |s| custody(s).day_spent += 3,
    }));
    all.extend(fields!(Proposal {
        nonce => |s| proposal(s).nonce += 1,
        expires_ms => |s| proposal(s).expires_ms += 1,
        action => |s| proposal(s).action = Action::Transfer {
            asset: mine_kernel::AssetId::MINE,
            to: a(3),
            amount: MINE,
        },
        approvals => |s| proposal(s).approvals = 0,
        cancellations => |s| proposal(s).cancellations = 1,
        ready_ms => |s| proposal(s).ready_ms = None,
    }));
    all.extend(fields!(PendingUpgrade {
        rules_version => |s| {
            s.pending_upgrade = Some(PendingUpgrade {
                rules_version: 3,
                height: 500,
                not_before_ms: 0,
            });
        },
        not_before_ms => |s| {
            s.pending_upgrade = Some(PendingUpgrade {
                rules_version: 2,
                height: 500,
                not_before_ms: 123,
            });
        },
        height => |s| {
            s.pending_upgrade = Some(PendingUpgrade {
                rules_version: 2,
                height: 501,
                not_before_ms: 0,
            });
        },
    }));
    all.extend(fields!(Market {
        opens_at => |s| meme_market(s).opens_at += 1,
        curve => |s| meme_market(s).curve = Curve::default(),
        product_fees => |s| meme_market(s).product_fees += 1,
        mine_fees => |s| meme_market(s).mine_fees += 1,
        last_trade => |s| meme_market(s).last_trade = None,
    }));
    all.extend(fields!(Curve {
        mine_reserve => |s| meme_market(s).curve.mine_reserve += 1,
        meme_supply => |s| meme_market(s).curve.meme_supply += 1,
    }));
    all.extend(fields!(Trade {
        side => |s| meme_trade(s).side = Side::Sell,
        height => |s| meme_trade(s).height += 1,
        mine => |s| meme_trade(s).mine += 1,
        meme => |s| meme_trade(s).meme += 1,
    }));
    all.extend(fields!(MmGuardState {
        window => |s| s.mm_guard.window += 1,
        window_used => |s| s.mm_guard.window_used += 1,
        total_actions => |s| s.mm_guard.total_actions += 1,
        total_volume_mine => |s| s.mm_guard.total_volume_mine += 1,
        ndf_buy => |s| s.mm_guard.ndf_buy += 1,
        ndf_sell => |s| s.mm_guard.ndf_sell += 1,
        spot_inventory => |s| {
            s.mm_guard.spot_inventory.insert(SpotAsset::PERP, 99);
        },
        venues => |s| {
            s.mm_guard.venues.get_mut(&MmVenue::Ndf).unwrap().actions += 1;
        },
    }));
    all.extend(fields!(MmVenueState {
        anchor_price => |s| s.mm_guard.venues.get_mut(&MmVenue::Ndf).unwrap().anchor_price += 1,
        anchor_window => |s| s.mm_guard.venues.get_mut(&MmVenue::Ndf).unwrap().anchor_window += 1,
        last_anchor_height => |s| s.mm_guard.venues.get_mut(&MmVenue::Ndf).unwrap().last_anchor_height += 1,
        window_used => |s| s.mm_guard.venues.get_mut(&MmVenue::Ndf).unwrap().window_used += 1,
        last_rebalance_height => |s| s.mm_guard.venues.get_mut(&MmVenue::Ndf).unwrap().last_rebalance_height += 1,
        actions => |s| s.mm_guard.venues.get_mut(&MmVenue::Ndf).unwrap().actions += 1,
        volume_mine => |s| s.mm_guard.venues.get_mut(&MmVenue::Ndf).unwrap().volume_mine += 1,
    }));
    all.extend(fields!(ArtRelease {
        release_id => |s| art_rel(s).release_id += 1,
        artist => |s| art_rel(s).artist = a(12),
        code_hash => |s| art_rel(s).code_hash[0] ^= 1,
        curve_kind => |s| art_rel(s).curve_kind = mine_kernel::art::CURVE_LINEAR,
        p0 => |s| art_rel(s).p0 += 1,
        p_cap => |s| art_rel(s).p_cap += 1,
        param_a => |s| art_rel(s).param_a += 1,
        param_b => |s| art_rel(s).param_b += 1,
        max_active => |s| art_rel(s).max_active += 1,
        max_mints => |s| art_rel(s).max_mints += 1,
        active_supply => |s| art_rel(s).active_supply += 1,
        next_serial => |s| art_rel(s).next_serial += 1,
        reserve => |s| art_rel(s).reserve += 1,
        mint_fee_bps => |s| art_rel(s).mint_fee_bps += 1,
        burn_fee_bps => |s| art_rel(s).burn_fee_bps += 1,
        artist_mint_bps => |s| art_rel(s).artist_mint_bps += 1,
        artist_burn_bps => |s| art_rel(s).artist_burn_bps += 1,
        secondary_fee_bps => |s| art_rel(s).secondary_fee_bps += 1,
        artist_secondary_bps => |s| art_rel(s).artist_secondary_bps += 1,
        open_height => |s| art_rel(s).open_height += 1,
        paused => |s| art_rel(s).paused = !art_rel(s).paused,
        reveal_delay_blocks => |s| art_rel(s).reveal_delay_blocks += 1,
        surplus_pool => |s| art_rel(s).surplus_pool += 1,
        surplus_index_scaled => |s| art_rel(s).surplus_index_scaled += 1,
    }));
    all.extend(fields!(ArtToken {
        release_id => |s| art_tok(s).release_id += 1,
        serial => |s| art_tok(s).serial += 1,
        owner => |s| art_tok(s).owner = a(2),
        seed => |s| art_tok(s).seed[0] ^= 1,
        mint_height => |s| art_tok(s).mint_height += 1,
        mint_price => |s| art_tok(s).mint_price += 1,
        burned => |s| art_tok(s).burned = !art_tok(s).burned,
        burn_height => |s| art_tok(s).burn_height += 1,
        burn_payout => |s| art_tok(s).burn_payout += 1,
        listed => |s| art_tok(s).listed = !art_tok(s).listed,
        ask_mode => |s| art_tok(s).ask_mode = mine_kernel::art::ASK_MODE_CURVE_PLUS,
        ask_price => |s| art_tok(s).ask_price += 1,
        ask_height => |s| art_tok(s).ask_height += 1,
        ask_fee_bps => |s| art_tok(s).ask_fee_bps += 1,
        revealed => |s| {
            art_tok(s).revealed = !art_tok(s).revealed;
            if !art_tok(s).revealed && !art_tok(s).burned {
                let rh = art_tok(s).reveal_height;
                s.art_unrevealed.insert((rh, 1, 1));
            }
        },
        reveal_height => |s| art_tok(s).reveal_height += 1,
        mint_surplus_index_scaled => |s| art_tok(s).mint_surplus_index_scaled += 1,
    }));
    all.extend(fields!(ArtDependency {
        dep_id => |s| art_dep(s).dep_id += 1,
        name_version => |s| art_dep(s).name_version.push(b'x'),
        compression => |s| art_dep(s).compression = mine_kernel::art::ART_COMPRESSION_GZIP,
        chunk_count => |s| art_dep(s).chunk_count += 1,
        stored_bytes => |s| art_dep(s).stored_bytes += 1,
        uncompressed_bytes => |s| art_dep(s).uncompressed_bytes += 1,
        stored_blake3 => |s| art_dep(s).stored_blake3[0] ^= 1,
        stored_sha256 => |s| art_dep(s).stored_sha256[0] ^= 1,
        uncompressed_blake3 => |s| art_dep(s).uncompressed_blake3[0] ^= 1,
        uncompressed_sha256 => |s| art_dep(s).uncompressed_sha256[0] ^= 1,
        sealed => |s| art_dep(s).sealed = !art_dep(s).sealed,
    }));
    all.extend(fields!(ArtReleaseScript {
        release_id => |s| art_script(s).release_id += 1,
        bundle_format => |s| art_script(s).bundle_format += 1,
        compression => |s| art_script(s).compression = mine_kernel::art::ART_COMPRESSION_BROTLI,
        entry_point => |s| art_script(s).entry_point.push(b'x'),
        trait_schema => |s| art_script(s).trait_schema.push(b' '),
        dependency_ids => |s| art_script(s).dependency_ids.push(2),
        chunk_count => |s| art_script(s).chunk_count += 1,
        stored_bytes => |s| art_script(s).stored_bytes += 1,
        uncompressed_bytes => |s| art_script(s).uncompressed_bytes += 1,
        stored_blake3 => |s| art_script(s).stored_blake3[0] ^= 1,
        stored_sha256 => |s| art_script(s).stored_sha256[0] ^= 1,
        uncompressed_blake3 => |s| art_script(s).uncompressed_blake3[0] ^= 1,
        uncompressed_sha256 => |s| art_script(s).uncompressed_sha256[0] ^= 1,
        code_hash_blake3 => |s| art_script(s).code_hash_blake3[0] ^= 1,
        code_hash_sha256 => |s| art_script(s).code_hash_sha256[0] ^= 1,
        sealed => |s| art_script(s).sealed = !art_script(s).sealed,
    }));
    all.extend(fields!(PoolLedger {
        manifest => |s| biz_ledger(s).manifest.keep_versions += 1,
        escrow_open => |s| biz_ledger(s).escrow_open += 1,
        backing => |s| biz_ledger(s).backing += 1,
        claims_unpaid => |s| biz_ledger(s).claims_unpaid += 1,
        committed => |s| biz_ledger(s).committed += 1,
        claimed => |s| biz_ledger(s).claimed += 1,
        payables_unpaid => |s| biz_ledger(s).payables_unpaid += 1,
        allocation => |s| biz_ledger(s).allocation += 1,
        won => |s| biz_ledger(s).won += 1,
        paid => |s| biz_ledger(s).paid += 1,
        payables_in => |s| biz_ledger(s).payables_in += 1,
        burned => |s| biz_ledger(s).burned += 1,
        routed => |s| biz_ledger(s).routed += 1,
        issued => |s| biz_ledger(s).issued += 1,
        supply => |s| biz_ledger(s).supply += 1,
        index => |s| biz_ledger(s).index += 1,
        carry => |s| biz_ledger(s).carry += 1,
        queue_debt => |s| biz_ledger(s).queue_debt += 1,
        queue_head => |s| biz_ledger(s).queue_head += 1,
        queue_tail => |s| biz_ledger(s).queue_tail += 1,
        next_obligation => |s| biz_ledger(s).next_obligation += 1,
        next_claim => |s| biz_ledger(s).next_claim += 1,
        exposure_open => |s| biz_ledger(s).exposure_open += 1,
        window => |s| biz_ledger(s).window += 1,
        window_used => |s| biz_ledger(s).window_used += 1,
        closed => |s| biz_ledger(s).closed += 1,
        period_won => |s| biz_ledger(s).period_won += 1,
        period_lost => |s| biz_ledger(s).period_lost += 1,
        gates => |s| biz_ledger(s).gates = None,
        pending_amend => |s| biz_ledger(s).pending_amend = Some((9, biz_manifest())),
        wind_down_epoch => |s| biz_ledger(s).wind_down_epoch = Some(9),
        receipts_commitment => |s| biz_ledger(s).receipts_commitment[0] ^= 1,
        matches_commitment => |s| biz_ledger(s).matches_commitment[0] ^= 1,
        side_bucket => |s| biz_ledger(s).side_bucket += 1,
        insolvent_since_ms => |s| biz_ledger(s).insolvent_since_ms = Some(99),
        escrowed_payables => |s| biz_ledger(s).escrowed_payables.push((PAYEE, 5, 10)),
        art_burn_unlocks => |s| biz_ledger(s).art_burn_unlocks.push((1, 2, 3, 4)),
        fees_today => |s| biz_ledger(s).fees_today += 1,
        trailing_daily_fees => |s| biz_ledger(s).trailing_daily_fees += 1,
        ema7_daily_gross_wins => |s| biz_ledger(s).ema7_daily_gross_wins += 1,
        ema30_daily_gross_wins => |s| biz_ledger(s).ema30_daily_gross_wins += 1,
        ratcheted_lp_target => |s| biz_ledger(s).ratcheted_lp_target += 1,
        solvent_streak_days => |s| biz_ledger(s).solvent_streak_days += 1,
        activated_through_period => |s| biz_ledger(s).activated_through_period += 1,
    }));
    all.extend(fields!(PoolManifest {
        business_id => |s| biz_ledger(s).manifest.business_id = BusinessId(9),
        policy_version => |s| biz_ledger(s).manifest.policy_version += 1,
        keep_versions => |s| biz_ledger(s).manifest.keep_versions += 1,
        revenue_sources => |s| biz_ledger(s).manifest.revenue_sources.push(RevenueSource::Grant),
        custody_accounts => |s| {
            biz_ledger(s).manifest.custody_accounts.entries.pop();
        },
        ownership_asset => |s| {
            biz_ledger(s).manifest.ownership_asset = OwnershipAsset {
                kind: AssetKind::Voting,
                transferable: true,
            }
        },
        issuance_rule => |s| biz_ledger(s).manifest.issuance_rule.rate.num += 1,
        eligibility_rule => |s| biz_ledger(s).manifest.eligibility_rule.delay_closes += 1,
        distribution_rule => |s| biz_ledger(s).manifest.distribution_rule.floor += 1,
        risk_policy => |s| biz_ledger(s).manifest.risk_policy.min_capacity += 1,
        product_registry => |s| biz_ledger(s).manifest.product_registry.products.push(ProductId(9)),
        lifecycle => |s| biz_ledger(s).manifest.lifecycle.state = PoolState::Retired,
        authority => |s| biz_ledger(s).manifest.authority.notice_epochs += 1,
    }));
    all.extend(fields!(CustodyMap {
        entries => |s| {
            biz_ledger(s).manifest.custody_accounts.entries.swap_remove(0);
        },
    }));
    all.extend(fields!(CustodyEntry {
        compartment => |s| biz_ledger(s).manifest.custody_accounts.entries[0].compartment = CompartmentId::Claims,
        asset => |s| biz_ledger(s).manifest.custody_accounts.entries[0].asset = Asset::Ember,
        owner => |s| biz_ledger(s).manifest.custody_accounts.entries[0].owner = Some(a(20)),
    }));
    all.extend(fields!(IssuanceRule {
        timing => |s| biz_ledger(s).manifest.issuance_rule.timing = IssuanceTiming::AtAccept,
        basis => |s| biz_ledger(s).manifest.issuance_rule.basis = IssuanceBasis::SettledLoss,
        rate => |s| biz_ledger(s).manifest.issuance_rule.rate.den += 1,
        curve => |s| biz_ledger(s).manifest.issuance_rule.curve.as_mut().unwrap().r += 1,
    }));
    all.extend(fields!(IssuanceCurve {
        r => |s| biz_ledger(s).manifest.issuance_rule.curve.as_mut().unwrap().r += 1,
        f => |s| biz_ledger(s).manifest.issuance_rule.curve.as_mut().unwrap().f += 1,
        s => |s| biz_ledger(s).manifest.issuance_rule.curve.as_mut().unwrap().s += 1,
    }));
    all.extend(fields!(EligibilityRule {
        delay_closes => |s| biz_ledger(s).manifest.eligibility_rule.delay_closes += 1,
        staking_required => |s| biz_ledger(s).manifest.eligibility_rule.staking_required = true,
    }));
    all.extend(fields!(OwnershipAsset {
        kind => |s| biz_ledger(s).manifest.ownership_asset.kind = AssetKind::RevenueRights,
        transferable => |s| biz_ledger(s).manifest.ownership_asset.transferable = true,
    }));
    all.extend(fields!(TierEdge {
        from => |s| biz_ledger(s).manifest.distribution_rule.share = ShareRule::Tiered(vec![TierEdge { from: 1, rate: Rate { num: 1, den: 2 } }]),
        rate => |s| biz_ledger(s).manifest.distribution_rule.share = ShareRule::Tiered(vec![TierEdge { from: 0, rate: Rate { num: 1, den: 3 } }]),
    }));
    all.extend(fields!(DistributionRule {
        floor => |s| biz_ledger(s).manifest.distribution_rule.floor += 1,
        share => |s| biz_ledger(s).manifest.distribution_rule.share = ShareRule::Flat(Rate { num: 1, den: 3 }),
        cadence => |s| biz_ledger(s).manifest.distribution_rule.cadence = Cadence::Epochs(3),
        min_sharing => |s| biz_ledger(s).manifest.distribution_rule.min_sharing += 1,
    }));
    all.extend(fields!(RiskPolicy {
        obligation_bps => |s| biz_ledger(s).manifest.risk_policy.obligation_bps += 1,
        long_obligation_bps => |s| biz_ledger(s).manifest.risk_policy.long_obligation_bps += 1,
        window_bps => |s| biz_ledger(s).manifest.risk_policy.window_bps += 1,
        open_bps => |s| biz_ledger(s).manifest.risk_policy.open_bps += 1,
        window_ms => |s| biz_ledger(s).manifest.risk_policy.window_ms += 1,
        min_capacity => |s| biz_ledger(s).manifest.risk_policy.min_capacity += 1,
    }));
    all.extend(fields!(ProductRegistry {
        rule => |s| biz_ledger(s).manifest.product_registry.rule = RegistryRule::AuthorityOnly,
        products => |s| biz_ledger(s).manifest.product_registry.products.push(ProductId(9)),
    }));
    all.extend(fields!(Lifecycle {
        state => |s| biz_ledger(s).manifest.lifecycle.state = PoolState::Retired,
        proposed_ms => |s| biz_ledger(s).manifest.lifecycle.proposed_ms += 1,
        qualified_ms => |s| biz_ledger(s).manifest.lifecycle.qualified_ms += 1,
        activated_ms => |s| biz_ledger(s).manifest.lifecycle.activated_ms += 1,
    }));
    all.extend(fields!(PoolAuthority {
        funder => |s| biz_ledger(s).manifest.authority.funder = a(21),
        notice_epochs => |s| biz_ledger(s).manifest.authority.notice_epochs += 1,
        emergency => |s| biz_ledger(s).manifest.authority.emergency.may_wind_down = false,
    } not leaves: admin));
    // `admin`: `Authority` has the one variant `AccountKey`; its byte is fixed by the type.
    all.extend(fields!(EmergencyRights {
        may_pause_obligations => |s| biz_ledger(s).manifest.authority.emergency.may_pause_obligations = false,
        may_wind_down => |s| biz_ledger(s).manifest.authority.emergency.may_wind_down = false,
    }));
    all.extend(fields!(GatesEvidence {
        solvency => |s| biz_ledger(s).gates.as_mut().unwrap().solvency[0] += 1,
        product_risk => |s| biz_ledger(s).gates.as_mut().unwrap().product_risk[0] += 1,
        authority => |s| biz_ledger(s).gates.as_mut().unwrap().authority[0] += 1,
    }));
    all.extend(fields!(Rate {
        num => |s| biz_ledger(s).manifest.issuance_rule.rate.num += 1,
        den => |s| biz_ledger(s).manifest.issuance_rule.rate.den += 1,
    }));
    all.extend(fields!(Obligation {
        account => |s| biz_ob(s).account = a(30),
        product => |s| biz_ob(s).product = ProductId(9),
        policy_version => |s| biz_ob(s).policy_version += 1,
        fee_permitted => |s| biz_ob(s).fee_permitted = Some(false),
        locked => |s| biz_ob(s).locked += 1,
        worst => |s| biz_ob(s).worst += 1,
        basis => |s| biz_ob(s).basis += 1,
        basis_frac => |s| biz_ob(s).basis_frac += 1,
        issuance_rule => |s| biz_ob(s).issuance_rule.rate.num += 1,
        delay_closes => |s| biz_ob(s).delay_closes += 1,
        window => |s| biz_ob(s).window += 1,
        activity => |s| biz_ob(s).activity += 1,
    }));
    all.extend(fields!(PoolQueued {
        account => |s| biz_queued(s).account = a(31),
        owed => |s| biz_queued(s).owed += 1,
        obligation => |s| biz_queued(s).obligation += 1,
    }));
    all.extend(fields!(FundedClaim {
        account => |s| biz_claim(s).account = a(32),
        owed => |s| biz_claim(s).owed += 1,
        obligation => |s| biz_claim(s).obligation += 1,
    }));
    all.extend(fields!(HolderAccount {
        pending => |s| biz_holder(s).pending.push((4, 2)),
        eligible => |s| biz_holder(s).eligible += 1,
        frac => |s| biz_holder(s).frac += 1,
        checkpoint => |s| biz_holder(s).checkpoint += 1,
        accrued => |s| biz_holder(s).accrued += 1,
        accrued_frac => |s| biz_holder(s).accrued_frac += 1,
        claimed => |s| biz_holder(s).claimed += 1,
        cum_basis => |s| biz_holder(s).cum_basis += 1,
        issue_rem => |s| biz_holder(s).issue_rem.push(IssueRem {
            num: 1,
            den: 2,
            q: 3,
            r: 4,
        }),
        minted_day => |s| biz_holder(s).minted_day += 1,
        minted_today => |s| biz_holder(s).minted_today += 1,
    }));
    all.extend(fields!(Receipt {
        key => |s| biz_receipt(s).key.activity += 1,
        policy_version => |s| biz_receipt(s).policy_version += 1,
        account => |s| biz_receipt(s).account = Some(a(33)),
        height => |s| biz_receipt(s).height += 1,
        item => |s| biz_receipt(s).item += 1,
        amount => |s| biz_receipt(s).amount += 1,
        asset => |s| biz_receipt(s).asset = Asset::Ember,
        kind => |s| biz_receipt(s).kind = RevenueSource::Grant,
    }));
    all.extend(fields!(ReceiptKey {
        business => |s| biz_receipt(s).key.business = BusinessId(9),
        product => |s| biz_receipt(s).key.product = ProductId(9),
        activity => |s| biz_receipt(s).key.activity += 1,
    }));
    all.extend(fields!(ProductEntry {
        product => |s| biz_product(s).product = ProductId(9),
        claim_style => |s| biz_product(s).claim_style = ClaimStyle::DeferredFunded,
        open => |s| biz_product(s).open = false,
        rules_hash => |s| biz_product(s).rules_hash[0] += 1,
        attribution => |s| biz_product(s).attribution = AttributionFormat::Entry,
    }));
    all.extend(fields!(MatchRake {
        charged => |s| biz_match(s).charged += 1,
        attributed => |s| biz_match(s).attributed += 1,
        fees => |s| biz_match(s).fees += 1,
        records => |s| {
            let r = biz_attribution(s).clone();
            biz_match(s).records.push(r);
        },
    }));
    all.extend(fields!(RakeAttribution {
        business => |s| biz_attribution(s).business = BusinessId(9),
        product => |s| biz_attribution(s).product = ProductId(9),
        match_id => |s| biz_attribution(s).match_id += 1,
        account => |s| biz_attribution(s).account = a(20),
        format => |s| biz_attribution(s).format = AttributionFormat::Settlement,
        attributed => |s| biz_attribution(s).attributed += 1,
        charged => |s| biz_attribution(s).charged += 1,
        policy_version => |s| biz_attribution(s).policy_version += 1,
        height => |s| biz_attribution(s).height += 1,
        item => |s| biz_attribution(s).item += 1,
    }));
    all.extend(fields!(PerpMarket {
        business => |s| perp_mkt(s).business = BusinessId(9),
        underlier => |s| perp_mkt(s).underlier += 1,
        source => |s| perp_mkt(s).source = PerpUnderlier::Spot(SpotAsset::Edge),
        manifest => |s| perp_mkt(s).manifest.max_liquidations_per_block += 1,
        record => |s| perp_mkt(s).record.admitted_at += 1,
        rules => |s| perp_rules(s).min_position_margin += 1,
        state => |s| perp_mkt(s).state = ListingState::Degraded,
        live_contract => |s| perp_mkt(s).live_contract += 1,
        last_mark => |s| perp_mkt(s).last_mark = None,
        seen => |s| perp_mkt(s).seen = false,
        samples => |s| {
            perp_mkt(s).samples.pop();
        },
        head_quotes => |s| {
            perp_mkt(s).head_quotes.pop();
        },
        oi_long => |s| perp_mkt(s).oi_long += 1,
        oi_short => |s| perp_mkt(s).oi_short += 1,
        worst_sum => |s| perp_mkt(s).worst_sum += 1,
        positions => |s| perp_mkt(s).positions += 1,
        starved => |s| perp_mkt(s).starved += 1,
        admission_stopped => |s| perp_mkt(s).admission_stopped = true,
    }));
    all.extend(fields!(PerpRules {
        payout => |s| perp_rules(s).payout = None,
        issuance => |s| perp_rules(s).issuance = None,
        min_position_margin => |s| perp_rules(s).min_position_margin += 1,
        admission_stop_trigger => |s| perp_rules(s).admission_stop_trigger += 1,
        hold_bps => |s| perp_rules(s).hold_bps = 1,
        vault_bps => |s| perp_rules(s).vault_bps = 1,
        payee_bps => |s| perp_rules(s).payee_bps = 1,
        payee => |s| perp_rules(s).payee = Some(PAYEE),
        allow_increase => |s| perp_rules(s).allow_increase = true,
        force_close_at_cutoff => |s| perp_rules(s).force_close_at_cutoff = false,
    }));
    all.extend(fields!(PerpPosition {
        market => |s| perp_pos(s).market = ProductId(9),
        contract => |s| perp_pos(s).contract += 1,
        side => |s| perp_pos(s).side = FillSide::Short,
        entry => |s| perp_pos(s).entry += 1,
        notional => |s| perp_pos(s).notional += 1,
        leverage => |s| perp_pos(s).leverage += 1,
        boundary => |s| perp_pos(s).boundary += 1,
        opened => |s| perp_pos(s).opened += 1,
        rules_version => |s| perp_pos(s).rules_version += 1,
        accrued => |s| perp_pos(s).accrued += 1,
        settling => |s| perp_pos(s).settling = true,
    }));
    all.extend(fields!(HouseBank {
        cash => |s| s.house.cash += 1,
        retained => |s| s.house.retained += 1,
        allocation => |s| s.house.allocation += 1,
        won => |s| s.house.won += 1,
        paid => |s| s.house.paid += 1,
        queue_debt => |s| s.house.queue_debt += 1,
        queue_head => |s| s.house.queue_head += 1,
        queue_tail => |s| s.house.queue_tail += 1,
        open_profit => |s| s.house.open_profit += 1,
        next_round => |s| s.house.next_round += 1,
        day_won => |s| s.house.day_won += 1,
        day_lost => |s| s.house.day_lost += 1,
        closed => |s| s.house.closed += 1,
        supply => |s| s.house.supply += 1,
        issued => |s| s.house.issued += 1,
        index => |s| s.house.index += 1,
        carry => |s| s.house.carry += 1,
        committed => |s| s.house.committed += 1,
        claimed => |s| s.house.claimed += 1,
        burned => |s| s.house.burned += 1,
        routed => |s| s.house.routed += 1,
        games => |s| s.house.games ^= 4,
        hour => |s| s.house.hour += 1,
        hour_profit => |s| s.house.hour_profit += 1,
        status => |s| s.house.status = VaultStatus::WindingDown,
        solvent_streak_days => |s| s.house.solvent_streak_days += 1,
        activated_through_day => |s| s.house.activated_through_day += 1,
        side_bucket => |s| s.house.side_bucket += 1,
        insolvent_since_ms => |s| s.house.insolvent_since_ms = Some(99),
        fees_today => |s| s.house.fees_today += 1,
        trailing_daily_fees => |s| s.house.trailing_daily_fees += 1,
        ema7_daily_gross_wins => |s| s.house.ema7_daily_gross_wins += 1,
        ema30_daily_gross_wins => |s| s.house.ema30_daily_gross_wins += 1,
        ratcheted_lp_target => |s| s.house.ratcheted_lp_target += 1,
    }));
    all.extend(fields!(HouseRound {
        account => |s| house_round(s).account = a(30),
        game => |s| house_round(s).game = GameId(101),
        stake => |s| house_round(s).stake += 1,
        most_stake => |s| house_round(s).most_stake += 1,
        max_profit => |s| house_round(s).max_profit += 1,
        cost => |s| house_round(s).cost += 1,
        cost_frac => |s| house_round(s).cost_frac += 1,
        opened_ms => |s| house_round(s).opened_ms += 1,
        decided => |s| house_round(s).decided = !house_round(s).decided,
        shared => |s| house_round(s).shared = Some(9),
        long => |s| house_round(s).long = !house_round(s).long,
        feed => |s| house_round(s).feed += 1,
        hand => |s| house_round(s).hand = Some(9),
    }));
    all.extend(fields!(JackpotPool {
        terms => |s| jackpot(s).terms.feed_bps += 1,
        balance => |s| jackpot(s).balance += 1,
        reserve => |s| jackpot(s).reserve += 1,
        fed => |s| jackpot(s).fed += 1,
        rolled_in => |s| jackpot(s).rolled_in += 1,
        won => |s| jackpot(s).won += 1,
        ended => |s| jackpot(s).ended += 1,
        wins => |s| jackpot(s).wins += 1,
        last => |s| jackpot(s).last.push((a(2), 1)),
    }));
    all.extend(fields!(PoolTerms {
        feed_bps => |s| jackpot(s).terms.feed_bps += 1,
        reserve_bps => |s| jackpot(s).terms.reserve_bps += 1,
        ceiling => |s| jackpot(s).terms.ceiling += 1,
        start => |s| jackpot(s).terms.start += 1,
        end => |s| jackpot(s).terms.end = PoolEnd::Roll(GameId(101)),
    }));
    all.extend(fields!(DayTally {
        day => |s| day(s).day += 1,
        staked => |s| day(s).staked += 1,
        returned => |s| day(s).returned += 1,
        cost => |s| day(s).cost += 1,
        cost_frac => |s| day(s).cost_frac += 1,
        taken => |s| day(s).taken += 1,
    }));
    all.extend(fields!(Hearth {
        balance => |s| s.hearth.balance += 1,
        given => |s| s.hearth.given += 1,
        taken => |s| s.hearth.taken += 1,
        gifts => |s| s.hearth.gifts += 1,
        takes => |s| s.hearth.takes += 1,
        left => |s| s.hearth.left += 1,
        left_given => |s| s.hearth.left_given += 1,
        left_paid => |s| s.hearth.left_paid += 1,
    }));
    all.extend(fields!(SharedRound {
        game => |s| shared(s).game = GameId(101),
        exposure => |s| shared(s).exposure += 1,
        books => |s| shared(s).books += 1,
        long => |s| shared(s).long = !shared(s).long,
        won => |s| shared(s).won += 1,
        lost => |s| shared(s).lost += 1,
        staked => |s| shared(s).staked += 1,
        returns => |s| shared(s).returns[0] += 1,
        settled => |s| shared(s).settled += 1,
        hour => |s| shared(s).hour += 1,
        hour_profit => |s| shared(s).hour_profit += 1,
    }));
    all.extend(fields!(Queued {
        account => |s| queued(s).account = a(31),
        owed => |s| queued(s).owed += 1,
        round => |s| queued(s).round += 1,
    }));
    all.extend(fields!(Exposure {
        open => |s| exposure(s).open += 1,
        hour => |s| exposure(s).hour += 1,
        hour_profit => |s| exposure(s).hour_profit += 1,
    }));
    all.extend(fields!(EdgeAccount {
        pending => |s| edge(s).pending.push((4, 2)),
        eligible => |s| edge(s).eligible += 1,
        frac => |s| edge(s).frac += 1,
        checkpoint => |s| edge(s).checkpoint += 1,
        accrued => |s| edge(s).accrued += 1,
        accrued_frac => |s| edge(s).accrued_frac += 1,
        claimed => |s| edge(s).claimed += 1,
        minted_day => |s| edge(s).minted_day += 1,
        minted_today => |s| edge(s).minted_today += 1,
    }));
    all.extend(fields!(Forward {
        contract => |s| s.forward.contract += 1,
        open => |s| s.forward.open = !s.forward.open,
        opened_day => |s| s.forward.opened_day += 1,
        day => |s| s.forward.day += 1,
        floor => |s| s.forward.floor += 1,
        set => |s| s.forward.set += 1,
        sets => |s| s.forward.sets += 1,
        pot => |s| s.forward.pot += 1,
        owed => |s| s.forward.owed += 1,
        held_buy => |s| s.forward.held_buy += 1,
        held_sell => |s| s.forward.held_sell += 1,
        pool_buy => |s| s.forward.pool_buy += 1,
        pool_sell => |s| s.forward.pool_sell += 1,
        kept_buy => |s| s.forward.kept_buy += 1,
        kept_sell => |s| s.forward.kept_sell += 1,
        pool_in => |s| s.forward.pool_in += 1,
        doubled => |s| s.forward.doubled = !s.forward.doubled,
        started => |s| s.forward.started = !s.forward.started,
        listed => |s| s.forward.listed += 1,
        depth_due => |s| s.forward.depth_due += 1,
        depth_slice => |s| s.forward.depth_slice += 1,
        step_days => |s| s.forward.step_days += 1,
        step_due => |s| s.forward.step_due = !s.forward.step_due,
        steps => |s| s.forward.steps += 1,
        maker => |s| s.forward.maker += 1,
        bank => |s| s.forward.bank.mine += 1,
        day_units => |s| s.forward.day_units += 1,
        day_mine => |s| s.forward.day_mine += 1,
        day_twap_sum_hi => |s| s.forward.day_twap_sum_hi += 1,
        day_twap_sum => |s| s.forward.day_twap_sum += 1,
        day_twap_weight => |s| s.forward.day_twap_weight += 1,
        day_twap_count => |s| s.forward.day_twap_count += 1,
        prices => |s| s.forward.prices[0] += 1,
        last_price => |s| s.forward.last_price += 1,
        last_floor => |s| s.forward.last_floor += 1,
        last_set => |s| s.forward.last_set += 1,
        vault_status => |s| s.forward.vault_status = VaultStatus::WindingDown,
        vault_allocation => |s| s.forward.vault_allocation += 1,
        vault_income => |s| s.forward.vault_income += 1,
        vault_paid => |s| s.forward.vault_paid += 1,
        vault_distributed => |s| s.forward.vault_distributed += 1,
        maker_to_pot => |s| s.forward.maker_to_pot += 1,
        maker_from_pot => |s| s.forward.maker_from_pot += 1,
        queue_debt => |s| s.forward.queue_debt += 1,
        queue_head => |s| s.forward.queue_head += 1,
        queue_tail => |s| s.forward.queue_tail += 1,
        open_profit => |s| s.forward.open_profit += 1,
        next_obligation => |s| s.forward.next_obligation += 1,
    }));
    all.extend(fields!(FwdObligation {
        account => |s| s.fwd_obligations.get_mut(&4).unwrap().account = a(24),
        side => |s| s.fwd_obligations.get_mut(&4).unwrap().side = Side::Sell,
        contract => |s| s.fwd_obligations.get_mut(&4).unwrap().contract += 1,
        margin => |s| s.fwd_obligations.get_mut(&4).unwrap().margin += 1,
        max_profit => |s| s.fwd_obligations.get_mut(&4).unwrap().max_profit += 1,
        opened_ms => |s| s.fwd_obligations.get_mut(&4).unwrap().opened_ms += 1,
    }));
    all.extend(fields!(FwdBank {
        mine => |s| s.forward.bank.mine += 1,
        buy => |s| s.forward.bank.buy += 1,
        sell => |s| s.forward.bank.sell += 1,
        busy => |s| s.forward.bank.busy = !s.forward.bank.busy,
        traded => |s| s.forward.bank.traded += 1,
    }));
    all.extend(fields!(Position {
        contract => |s| s.positions.get_mut(&a(21)).unwrap().contract += 1,
        buy => |s| s.positions.get_mut(&a(21)).unwrap().buy += 1,
        sell => |s| s.positions.get_mut(&a(21)).unwrap().sell += 1,
        set => |s| s.positions.get_mut(&a(21)).unwrap().set += 1,
    }));
    all.extend(fields!(Settled {
        price => |s| s.settled.get_mut(&7).unwrap().price += 1,
        floor => |s| s.settled.get_mut(&7).unwrap().floor += 1,
        set => |s| s.settled.get_mut(&7).unwrap().set += 1,
        buy => |s| s.settled.get_mut(&7).unwrap().buy += 1,
        sell => |s| s.settled.get_mut(&7).unwrap().sell += 1,
        owed => |s| s.settled.get_mut(&7).unwrap().owed += 1,
        pot => |s| s.settled.get_mut(&7).unwrap().pot += 1,
    }));
    // The two indexes of waiting swaps are a function of the waiting swaps, and the index of
    // young accounts of the accounts: each is built again from leaves. The batch is empty
    // between blocks, and a state with one is no snapshot.
    for (name, change) in [
        (
            "Params::first_grants_a_day",
            Box::new(|s: &mut State| s.params.first_grants_a_day += 1) as Box<dyn Fn(&mut State)>,
        ),
        (
            "Params::daily_lights_a_day",
            Box::new(|s: &mut State| s.params.daily_lights_a_day += 1),
        ),
        (
            "Params::bots_daily_budget",
            Box::new(|s: &mut State| s.params.bots_daily_budget += 1),
        ),
        (
            "Params::rake_places_bps",
            Box::new(|s: &mut State| s.params.rake_places_bps += 1),
        ),
        (
            "Params::rake_stakers_bps",
            Box::new(|s: &mut State| s.params.rake_stakers_bps += 1),
        ),
        (
            "Params::credit_keep_ppb",
            Box::new(|s: &mut State| s.params.credit_keep_ppb -= 1),
        ),
        (
            "Params::boost_extra_bps",
            Box::new(|s: &mut State| s.params.boost_extra_bps += 1),
        ),
    ] {
        all.push((name, change));
    }
    for account in RuleAccount::ALL {
        all.push((
            "State::rule[i]",
            Box::new(move |s: &mut State| s.rule[account.index()] += 1),
        ));
    }
    all.extend(fields!(Account {
        nonce => |s| account(s).nonce += 1,
        mine => |s| account(s).mine += 1,
        bound => |s| account(s).bound += 1,
        fresh => |s| account(s).fresh += 1,
        in_play => |s| account(s).in_play += 1,
        checked => |s| account(s).checked += 1,
        debt => |s| account(s).debt += 1,
        open_shares => |s| account(s).open_shares += 1,
        embers => |s| account(s).embers += 1,
        credits => |s| account(s).credits += 1,
        credits_day => |s| account(s).credits_day += 1,
        inviter => |s| account(s).inviter = None,
        born_day => |s| {
            account(s).born_day = 1;
            s.born.remove(&(0, a(1)));
            s.born.insert((1, a(1)));
        },
        granted => |s| account(s).granted = true,
        light_day => |s| account(s).light_day += 1,
        instructions => |s| account(s).instructions.stake_months += 1,
        lane => |s| account(s).lane.leaves += 1,
        play_week => |s| account(s).play_week += 1,
        play_weeks => |s| account(s).play_weeks += 1,
        week_heats => |s| account(s).week_heats += 1,
        rake_paid => |s| account(s).rake_paid += 1,
        newcomer_drawn => |s| account(s).newcomer_drawn += 1,
        active_day => |s| account(s).active_day += 1,
        lost_to_pool => |s| account(s).lost_to_pool += 1,
        won_from_pool => |s| account(s).won_from_pool += 1,
        repaid => |s| account(s).repaid += 1,
        mining_days_mask => |s| account(s).mining_days_mask ^= 1,
        mining_last_day => |s| account(s).mining_last_day += 1,
        faucet_refills_total => |s| account(s).faucet_refills_total += 1,
        verified_losses => |s| account(s).verified_losses += 1,
        checked_mining_epochs => |s| account(s).checked_mining_epochs += 1,
        mining_allowance => |s| account(s).mining_allowance += 1,
        mining_allowance_min => |s| account(s).mining_allowance_min += 1,
    }));
    all.extend(fields!(VePool {
        total_locked => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().total_locked += 1;
        },
        pending_fees => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().pending_fees += 1;
        },
        settled_fees => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().settled_fees += 1;
        },
        claimed_fees => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().claimed_fees += 1;
        },
        last_settled_epoch => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().last_settled_epoch += 1;
        },
        last_total_weight => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().last_total_weight += 1;
        },
        odd_to_mine => |s| {
            let p = s.ve_pools.get_mut(&StakeToken::Mine).unwrap();
            p.odd_to_mine = !p.odd_to_mine;
        },
        stream_reservoir => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().stream_reservoir += 1;
        },
        stream_per_epoch => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().stream_per_epoch += 1;
        },
        next_settle_epoch => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().next_settle_epoch += 1;
        },
        active_bias => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().active_bias[0] += 1;
        },
        active_slope => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().active_slope[0] += 1;
        },
        acc_r => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().acc_r[0] += 1;
        },
        acc_er => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().acc_er[0] += 1;
        },
        materialized_fees => |s| {
            s.ve_pools.get_mut(&StakeToken::Mine).unwrap().materialized_fees += 1;
        },
    }));
    all.extend(fields!(VeLock {
        amount => |s| {
            s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap().amount += 1;
        },
        unlock_ms => |s| {
            s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap().unlock_ms += 1;
        },
        auto_extend => |s| {
            let l = s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap();
            l.auto_extend = !l.auto_extend;
        },
        eligible_epoch => |s| {
            s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap().eligible_epoch += 1;
        },
        claimable_mine => |s| {
            s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap().claimable_mine += 1;
        },
        pending_amount => |s| {
            s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap().pending_amount += 1;
        },
        pending_eligible_epoch => |s| {
            s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap().pending_eligible_epoch += 1;
        },
        next_earn_epoch => |s| {
            s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap().next_earn_epoch += 1;
        },
        origin => |s| {
            s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap().origin =
                mine_kernel::LockOrigin::LossClaim;
        },
        loss_claim_amount => |s| {
            s.ve_locks.get_mut(&(StakeToken::Mine, a(1))).unwrap().loss_claim_amount += 1;
        },
    }));
    all.extend(fields!(VeEpochDelta {
        bias_add => |s| {
            s.ve_epoch_deltas.get_mut(&(StakeToken::Mine, 4)).unwrap().bias_add[0] += 1;
        },
        bias_sub => |s| {
            s.ve_epoch_deltas.get_mut(&(StakeToken::Mine, 4)).unwrap().bias_sub[0] += 1;
        },
        slope_add => |s| {
            s.ve_epoch_deltas.get_mut(&(StakeToken::Mine, 4)).unwrap().slope_add[0] += 1;
        },
        slope_sub => |s| {
            s.ve_epoch_deltas.get_mut(&(StakeToken::Mine, 4)).unwrap().slope_sub[0] += 1;
        },
        snapshot_refs => |s| {
            s.ve_epoch_deltas.get_mut(&(StakeToken::Mine, 4)).unwrap().snapshot_refs += 1;
        },
    }));
    all.extend(fields!(VeEpochSnapshot {
        acc_r => |s| {
            s.ve_epoch_snapshots.get_mut(&(StakeToken::Mine, 2)).unwrap().acc_r[0] += 1;
        },
        acc_er => |s| {
            s.ve_epoch_snapshots.get_mut(&(StakeToken::Mine, 2)).unwrap().acc_er[0] += 1;
        },
        refs => |s| {
            s.ve_epoch_snapshots.get_mut(&(StakeToken::Mine, 2)).unwrap().refs += 1;
        },
    }));
    // The authoriser is the owner the account is named by, or its written owners with what
    // waits: both are in the leaf (`kcodec::keys`).
    all.extend(fields!(KeyRing {
        authoriser => |s| {
            written(s);
        },
        floor => |s| ring(s).floor += 1,
        keys => |s| {
            ring(s).keys.pop();
        },
        prompted => |s| ring(s).prompted.day += 1,
        spare_epoch => |s| ring(s).spare_epoch += 1,
        spare => |s| ring(s).spare += 1,
    }));
    {
        use mine_kernel::Prompted;
        all.extend(fields!(Prompted {
        day => |s| ring(s).prompted.day += 2,
        spent => |s| ring(s).prompted.spent += 1,
        tipped => |s| ring(s).prompted.tipped += 1,
        }));
    }
    use mine_kernel::OwnerSet;
    all.extend(fields!(OwnerSet {
        owners => |s| written(s).owners.push(mine_kernel::Owner::Passkey([2; 33])),
        pending => |s| written(s).pending = Some(mine_kernel::Pending {
            change: mine_kernel::OwnerChange::Remove(mine_kernel::Owner::Key([1; 32])),
            lands: 77,
            by: mine_kernel::Owner::Key([1; 32]),
        }),
    }));
    all.extend(fields!(SessionKey {
        key => |s| ring(s).keys[0].key = a(41),
        scope => |s| ring(s).keys[0].scope ^= 4,
        limit => |s| ring(s).keys[0].limit += 1,
        tips => |s| ring(s).keys[0].tips += 1,
        expires => |s| ring(s).keys[0].expires += 1,
        nonce => |s| ring(s).keys[0].nonce += 1,
        day => |s| ring(s).keys[0].day += 1,
        spent => |s| ring(s).keys[0].spent += 1,
        tipped => |s| ring(s).keys[0].tipped += 1,
        general_epoch => |s| ring(s).keys[0].general_epoch += 1,
        general => |s| ring(s).keys[0].general += 1,
        prompted => |s| ring(s).keys[0].prompted ^= true,
    }));
    all.extend(fields!(Instructions {
        mining_stake_bps => |s| account(s).instructions.mining_stake_bps += 1,
        mining_swap_bps => |s| account(s).instructions.mining_swap_bps += 1,
        win_stake_bps => |s| account(s).instructions.win_stake_bps += 1,
        win_swap_bps => |s| account(s).instructions.win_swap_bps += 1,
        win_send_bps => |s| account(s).instructions.win_send_bps += 1,
        win_send_to => |s| account(s).instructions.win_send_to = Some(a(2)),
        embers => |s| account(s).instructions.embers = EmberRule::SwapAt,
        embers_then_stake => |s| account(s).instructions.embers_then_stake = true,
        embers_level => |s| account(s).instructions.embers_level += 1,
        stake_months => |s| account(s).instructions.stake_months += 1,
    }));
    all.extend(fields!(LaneUse {
        general_epoch => |s| account(s).lane.general_epoch += 1,
        general => |s| account(s).lane.general += 1,
        enter_minute => |s| account(s).lane.enter_minute += 1,
        enters => |s| account(s).lane.enters += 1,
        leave_window => |s| account(s).lane.leave_window += 1,
        leaves => |s| account(s).lane.leaves += 1,
        received_epoch => |s| account(s).lane.received_epoch += 1,
        received => |s| account(s).lane.received += 1,
    }));
    all.extend(fields!(Stake {
        staked => |s| stake(s).staked += 1,
        leaving => |s| stake(s).leaving += 1,
        leave_day => |s| stake(s).leave_day += 1,
        months => |s| stake(s).months += 1,
        lock_end_day => |s| stake(s).lock_end_day += 1,
    }));
    all.extend(fields!(Hold {
        payee => |s| hold(s).payee = Payee::Bots,
        amount => |s| hold(s).amount += 1,
        bound => |s| hold(s).bound += 1,
    }));
    all.extend(fields!(Table {
        game => |s| table(s).game = GameId(2),
        lobby => |s| table(s).lobby.room += 1,
        kind => |s| table(s).kind = TableKind::Room,
        buy_in => |s| table(s).buy_in += 1,
        seats => |s| {
            table(s).seats.pop();
        },
        pool => |s| table(s).pool += 1,
        opened_ms => |s| table(s).opened_ms += 1,
        refundable => |s| table(s).refundable = false,
    }));
    all.extend(fields!(Seat {
        key => |s| table(s).seats[0].key = a(9),
        payee => |s| table(s).seats[0].payee = Payee::Account(a(8)),
        bound => |s| table(s).seats[0].bound += 1,
    }));
    all.extend(fields!(Session {
        owner => |s| session(s).owner = a(9),
        escrow => |s| session(s).escrow += 1,
        funded => |s| session(s).funded += 1,
        expires_epoch => |s| session(s).expires_epoch += 1,
        agent_bps => |s| session(s).agent_bps += 1,
        open => |s| session(s).open += 1,
    }));
    all.extend(fields!(Waiting {
        sell => |s| {
            waiting(s).sell = Asset::Mine;
            s.waiting_sell_embers.remove(&(10, a(12)));
            s.waiting_sell_mine.insert((10, a(12)));
        },
        amount => |s| waiting(s).amount += 1,
        min_out => |s| waiting(s).min_out += 1,
        then_stake => |s| waiting(s).then_stake = true,
        price_key => |s| {
            waiting(s).price_key = 11;
            s.waiting_sell_embers.remove(&(10, a(12)));
            s.waiting_sell_embers.insert((11, a(12)));
        },
    }));
    all.extend(fields!(Share {
        minutes => |s| share(s).minutes += 1,
        landed => |s| share(s).landed += 1,
        waiting => |s| share(s).waiting += 1,
        withheld => |s| share(s).withheld += 1,
        first => |s| share(s).first += 1,
        earliest => |s| share(s).earliest += 1,
    }));
    all.extend(fields!(Supply {
        genesis => |s| s.supply.genesis += 1,
        mined => |s| s.supply.mined += 1,
        treasury_credit => |s| s.supply.treasury_credit += 1,
        unchecked => |s| s.supply.unchecked += 1,
        owed => |s| s.supply.owed += 1,
        burned => |s| s.supply.burned += 1,
        embers => |s| s.supply.embers += 1,
        embers_destroyed => |s| s.supply.embers_destroyed += 1,
    }));
    all.extend(fields!(Mining {
        next_epoch => |s| s.mining.next_epoch += 1,
        landed => |s| s.mining.landed[0].1 |= 2,
        pending => |s| s.mining.pending += 1,
        fleet_low_days => |s| s.mining.fleet_low_days += 1,
        shares_today => |s| s.mining.shares_today += 1,
        fleet_shares_today => |s| s.mining.fleet_shares_today += 1,
        fleet_stopped => |s| s.mining.fleet_stopped = true,
    }));
    all.extend(fields!(Opened {
        faucet => |s| s.opened.faucet = !s.opened.faucet,
        tables_day => |s| s.opened.tables_day += 1,
        staking => |s| s.opened.staking = !s.opened.staking,
    }));
    all.extend(fields!(DayBudgets {
        first_grants => |s| s.budgets.first_grants += 1,
        lights => |s| s.budgets.lights += 1,
        bots_spent => |s| s.budgets.bots_spent += 1,
        bots_back => |s| s.budgets.bots_back += 1,
    }));
    all.extend(fields!(Pool {
        embers => |s| s.pool.embers += 1,
        mine => |s| s.pool.mine += 1,
    }));
    all.extend(fields!(Bank {
        embers => |s| s.bank.embers += 1,
        mine => |s| s.bank.mine += 1,
        busy => |s| s.bank.busy = !s.bank.busy,
        traded_epoch => |s| s.bank.traded_epoch += 1,
    }));
    all.extend(fields!(Revenue {
        mine_today => |s| s.revenue.mine_today += 1,
        embers_today => |s| s.revenue.embers_today += 1,
        mine_closed => |s| s.revenue.mine_closed += 1,
        embers_closed => |s| s.revenue.embers_closed += 1,
        price_mine_today => |s| s.revenue.price_mine_today += 1,
        price_embers_today => |s| s.revenue.price_embers_today += 1,
        price_mine_closed => |s| s.revenue.price_mine_closed += 1,
        price_embers_closed => |s| s.revenue.price_embers_closed += 1,
        played_today => |s| *s.revenue.played_today.get_mut(&a(14)).unwrap() += 1,
        played_closed => |s| {
            s.revenue.played_closed.remove(&a(15));
        },
        pending => |s| s.revenue.pending = !s.revenue.pending,
        pay_epoch => |s| s.revenue.pay_epoch += 1,
    }));
    all.extend(fields!(Ending {
        announced => |s| s.ending.announced += 1,
        done => |s| s.ending.done = !s.ending.done,
        crossing_day => |s| s.ending.crossing_day += 1,
    }));
    all.extend(fields!(Ladder {
        moves => |s| s.ladder.moves += 1,
        since_day => |s| s.ladder.since_day += 1,
        share_sum => |s| s.ladder.share_sum += 1,
        minutes => |s| s.ladder.minutes += 1,
    }));
    all.extend(fields!(Notice {
        change => |s| s.notices[0].change = Change::FirstGrantsADay(10),
        epoch => |s| s.notices[0].epoch += 1,
    }));
    // Every kind of change a notice can wait with.
    for change in [
        Change::DailyLightsADay(3),
        Change::BotsDailyBudget(4),
        Change::RakeSplit {
            places_bps: 60,
            stakers_bps: 40,
        },
        Change::CreditKeepPpb(5),
        Change::BoostExtraBps(6),
        Change::RulesUpgrade {
            rules_version: 2,
            height: 999,
        },
    ] {
        all.push((
            "Notice::change, each kind",
            Box::new(move |s: &mut State| s.notices[0].change = change),
        ));
    }
    all
}

#[test]
fn every_field_of_the_kernels_state_changes_the_root_and_comes_back_from_the_bytes() {
    let base = populated();
    let root = base.rebuilt_root();
    // What is populated is itself a state that reads back, and every leaf listed is the leaf
    // a proof is asked for by its key.
    let back = base.restore(&base.state_bytes()).expect("a state");
    assert_eq!(back.kernel, base.kernel);
    assert_eq!(back.root(), root);
    for (key, value) in base.leaves() {
        assert_eq!(base.leaf(&key), Some(value), "leaf {key:?}");
    }
    let list = mutations();
    assert!(list.len() > 150, "{}", list.len());
    for (name, change) in list {
        let mut changed = base.clone();
        change(&mut changed.kernel);
        sync_derived_indices(&mut changed.kernel);
        assert_ne!(changed.kernel, base.kernel, "{name}: the change changes");
        assert_ne!(
            changed.rebuilt_root(),
            root,
            "{name} is not under the state root"
        );
        let back = base
            .restore(&changed.state_bytes())
            .unwrap_or_else(|| panic!("{name}: the changed state is not read back"));
        assert_eq!(back.kernel, changed.kernel, "{name} does not come back");
        assert_eq!(back.root(), changed.rebuilt_root(), "{name}");
    }
}

#[test]
fn bytes_that_are_cut_short_go_on_or_hold_a_blocks_batch_are_no_state() {
    let state = populated().kernel;
    let bytes = state.to_bytes();
    assert_eq!(
        State::from_bytes(state.params.clone(), &bytes).as_ref(),
        Some(&state)
    );
    assert!(State::from_bytes(state.params.clone(), &bytes[..bytes.len() - 1]).is_none());
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(State::from_bytes(state.params.clone(), &longer).is_none());
    // A block's batch is empty between blocks; a state with one is not written as a snapshot.
    let mut state = state;
    state.batch.push(mine_kernel::state::Order {
        owner: mine_kernel::state::OrderOwner::Bank,
        sell: Asset::Mine,
        amount: 1,
        min_out: 0,
        then_stake: false,
    });
    assert!(State::from_bytes(state.params.clone(), &state.to_bytes()).is_none());
}

#[test]
fn read_perp_market_accepts_many_head_quotes_and_rejects_forged_count() {
    // HeadQuote encodes as 24 bytes (u64 height + u128 price). Under the old `count_of(32)`
    // bound, >= 8 head quotes exceeded `(24 * n + 57) / 32` and failed to decode.
    for count in [8usize, 16, 64] {
        let mut m = perp_market();
        m.head_quotes = (0..count)
            .map(|i| HeadQuote {
                height: 100 + i as u64,
                price: 1_000_000_000 + i as u128,
            })
            .collect();
        let bytes = mine_node::kcodec::perp_market(&m);
        let decoded = mine_node::kcodec::read_perp_market(&bytes)
            .unwrap_or_else(|| panic!("expected {count} head quotes to decode"));
        assert_eq!(decoded, m);
    }

    // Forging the head_quotes u32 length prefix beyond what the remaining bytes can hold
    // at 24 bytes per HeadQuote must be rejected before allocating.
    let mut m = perp_market();
    m.head_quotes = vec![
        HeadQuote {
            height: 1,
            price: 1_000_000_000,
        };
        2
    ];
    let mut bytes = mine_node::kcodec::perp_market(&m);
    // Tail after head_quotes is 57 bytes (3*u128 + 2*u32 + u8), preceded by 2 * 24 = 48 bytes
    // of quotes and the 4-byte count prefix.
    let tail_after_count = 2 * 24 + 57;
    let count_pos = bytes.len() - tail_after_count - 4;
    assert_eq!(
        u32::from_be_bytes(bytes[count_pos..count_pos + 4].try_into().unwrap()),
        2
    );
    let too_many = ((tail_after_count / 24) + 1) as u32;
    bytes[count_pos..count_pos + 4].copy_from_slice(&too_many.to_be_bytes());
    assert!(
        mine_node::kcodec::read_perp_market(&bytes).is_none(),
        "forged head_quotes count {too_many} must be rejected"
    );
}
