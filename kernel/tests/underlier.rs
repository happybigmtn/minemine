//! The underlier reference interface (`docs/build/UNDERLIER.md`): the observation layer's
//! head-of-block reads and monotonic dedup (§4), the mark engine's transforms and its
//! absent-mark rules (§6), the underlier and listing lifecycle maps (§8), and the
//! admission gates as checkable functions (§10) — all at mark level, without PERP
//! positions.
//!
//! Every real block goes through `Chain::apply` (`invariants::check_block`), and every
//! observation is the state at the block's head — what `apply` leaves of the forward
//! after `forward::clock` and `forward::end`, before any item — produced by
//! `Observer::observe_block`, which applies the block with its items stripped.

mod common;

use common::*;
use mine_kernel::num::part;
use mine_kernel::underlier::*;
use mine_kernel::{
    AccountId, Amount, BlockInputs, Effect, Item, Params, RuleAccount, Side, State, TxBody, MINE,
};

const M: Amount = 1_000_000 * MINE;

/// The forward as settled, on the real clock. No test block reaches height 18,000, so
/// the bank never trades.
fn real() -> Params {
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.pool_top_bps = 0;
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.fee_burn_bps = 0;
    p.fee_router_enabled = false;
    p
}

/// A staged launch for tests: a day of an hour, a contract of `life_days`, a fixing
/// window of `window` closes.
fn staged(life_days: u64, window: u32) -> Params {
    let mut p = real();
    p.forward.day_ms = HOUR;
    p.forward.life_days = life_days;
    p.forward.window_days = window;
    p
}

/// Accounts 1 to 8 with 250 MINE each of ordinary MINE, and 1 to 4 a million more out of
/// the market's reserve — the way `rules_forward` funds pushes.
fn chain(params: Params) -> Chain {
    let mut c = Chain::new(params);
    let players: Vec<(AccountId, u32)> = (1..=8).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    for n in 1..=4 {
        c.s.rule[RuleAccount::Investors.index()] -= M;
        c.s.accounts.get_mut(&u(n)).unwrap().mine += M;
    }
    c
}

/// The manifest a listing stands on — every [OPEN] of §12 set here explicitly; nothing
/// below is a chosen default.
fn manifest(transform: MarkTransform) -> NdfManifest {
    NdfManifest {
        first_contract: 1,
        max_obs_age_blocks: 8,
        gap_samples: GapSamples::CountAsObserved,
        transform,
        stale_liq_policy: StaleLiqPolicy::SuspendLiquidation,
        max_liquidations_per_block: 4,
        entry_bps: 50,
        exit_bps: 50,
        max_slippage_bps: 100,
        expiry_admission_cutoff: 2,
        max_liability: 500_000 * MINE,
        liability_bound: LiabilityBound::MaxOpenInterest(400_000 * MINE),
        market_budget: 1_000_000 * MINE,
        aggregate_budget: 10_000_000 * MINE,
        max_leverage: 20,
        max_position_margin: 10_000 * MINE,
        max_position_notional: 200_000 * MINE,
        min_depth: 100 * MINE,
        gate_bps: 100,
        min_manip_cost: MINE / 10,
        worst_mark_gap_bps: 200,
        liquidation_buffer_bps: 50,
    }
}

fn open(side: Side, mine: Amount, least: Amount) -> TxBody {
    TxBody::FwdOpen { side, mine, least }
}

/// The block at `time_ms` with `items`, observed at its head then applied for real.
fn next_at(c: &mut Chain, obs: &mut Observer, time_ms: u64, items: Vec<Item>) -> NdfObservation {
    let inputs = BlockInputs {
        height: c.s.height + 1,
        time_ms: time_ms.max(c.s.time_ms),
        beacon: None,
        seed: [0; 32],
        items,
    };
    let seen = obs
        .observe_block(&c.s, &inputs)
        .expect("a strictly newer head")
        .clone();
    c.apply(&inputs);
    seen
}

/// The immediate next block — the state's own time.
fn next(c: &mut Chain, obs: &mut Observer, items: Vec<Item>) -> NdfObservation {
    let t = c.s.time_ms;
    next_at(c, obs, t, items)
}

/// A block at the first millisecond of the forward's day `day` (counted from genesis),
/// observed then applied.
fn at_day(c: &mut Chain, obs: &mut Observer, day: u64, items: Vec<Item>) -> NdfObservation {
    let at = c.s.params.genesis_ms + day * c.s.params.forward.day_ms;
    next_at(c, obs, at, items)
}

/// One block at the next forward-day boundary, unobserved.
fn at_day_no_obs(c: &mut Chain) {
    let next_day = c.s.forward.day + 1;
    let at = c.s.params.genesis_ms + next_day * c.s.params.forward.day_ms;
    c.at(at, None, vec![]);
}

// ---- §4 — the observation layer ----

#[test]
fn the_head_observation_reads_the_state_before_any_item() {
    let mut c = chain(staged(40, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    let mut obs = Observer::for_listing(&spec);
    let first = next(&mut c, &mut obs, vec![]);
    assert!(first.live);
    assert_eq!(first.underlier, UnderlierState::Open);

    // A trade big enough to move the quote lands in the block: the head observation
    // reads the pool as it was before the item — the head-of-block state of §4.1.
    let before_pools = (c.s.forward.pool_buy, c.s.forward.pool_sell);
    let pre_quote = c.s.forward_price();
    let item = c.tx(u(1), open(Side::Buy, 200_000 * MINE, 0));
    let o = next(&mut c, &mut obs, vec![item]);
    assert_eq!((o.pool_buy, o.pool_sell), before_pools);
    assert_eq!(o.live_price, Some(pre_quote));
    assert_ne!(
        (c.s.forward.pool_buy, c.s.forward.pool_sell),
        before_pools,
        "the trade moved the pool after the head the observation read"
    );
    // The same head replayed cannot apply twice (monotonic dedup, §4.1).
    assert!(obs.observe(&c.s, &[]).is_none());
}

#[test]
fn replaying_a_head_cannot_apply_an_observation_twice() {
    let c = chain(staged(40, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    let mut obs = Observer::for_listing(&spec);
    let bare = BlockInputs {
        height: c.s.height + 1,
        time_ms: c.s.time_ms,
        beacon: None,
        seed: [0; 32],
        items: vec![],
    };
    let (head, fx) = mine_kernel::apply(&c.s, &bare);
    let first = obs.observe(&head, &fx).unwrap().clone();
    // The same head again: no new observation, the record is unchanged.
    assert!(obs.observe(&head, &fx).is_none());
    assert_eq!(obs.latest().unwrap(), &first);
    // Nor an older one.
    let mut stale_head = head.clone();
    stale_head.height = head.height - 1;
    assert!(obs.observe(&stale_head, &[]).is_none());
}

// ---- §6 — the mark engine ----

#[test]
fn the_mark_is_a_pure_function_of_the_observations() {
    let mut c = chain(staged(40, 5));
    // A scenario with a day close, trades and a block gap, so every transform has input.
    let mut heads: Vec<(State, Vec<Effect>)> = Vec::new();
    let mut drive = |c: &mut Chain, inputs: BlockInputs| {
        let mut bare = inputs.clone();
        bare.items = Vec::new();
        let (head, fx) = mine_kernel::apply(&c.s, &bare);
        c.apply(&inputs);
        heads.push((head, fx));
    };
    let d0 = c.s.forward.day + 1;
    let item = c.tx(u(1), open(Side::Buy, 50_000 * MINE, 0));
    let (h, t) = (c.s.height + 1, c.s.time_ms);
    drive(
        &mut c,
        BlockInputs {
            height: h,
            time_ms: t,
            beacon: None,
            seed: [0; 32],
            items: vec![item],
        },
    );
    let item = c.tx(u(2), open(Side::Sell, 20_000 * MINE, 0));
    let h = c.s.height + 1;
    let t = c.s.params.genesis_ms + (d0 + 1) * c.s.params.forward.day_ms;
    drive(
        &mut c,
        BlockInputs {
            height: h,
            time_ms: t,
            beacon: None,
            seed: [0; 32],
            items: vec![item],
        },
    );
    let h = c.s.height + 1;
    let t = c.s.params.genesis_ms + (d0 + 5) * c.s.params.forward.day_ms;
    drive(
        &mut c,
        BlockInputs {
            height: h,
            time_ms: t,
            beacon: None,
            seed: [0; 32],
            items: vec![],
        },
    );

    let transforms = [
        MarkTransform::Identity,
        MarkTransform::Reference,
        MarkTransform::BandedLive { band_bps: 500 },
        MarkTransform::WindowedStat {
            source: SampleSource::DailyCloses,
            window: 3,
            stat: Stat::Mean,
        },
        MarkTransform::WindowedStat {
            source: SampleSource::DailyCloses,
            window: 3,
            stat: Stat::Median,
        },
        MarkTransform::WindowedStat {
            source: SampleSource::HeadPrices,
            window: 3,
            stat: Stat::Mean,
        },
        MarkTransform::WindowedStat {
            source: SampleSource::HeadPrices,
            window: 2,
            stat: Stat::Median,
        },
    ];
    for transform in transforms {
        // Two evaluators with the same spec over the same observations compute the same
        // mark — the whole point of the contract.
        let mut marks: Vec<Vec<Option<Mark>>> = Vec::new();
        for _ in 0..2 {
            let spec = UnderlierSpec::ndf(&manifest(transform), &heads[0].0);
            let mut obs = Observer::for_listing(&spec);
            let mut ms = Vec::new();
            for (head, fx) in &heads {
                obs.observe(head, fx);
                ms.push(spec.risk_mark(obs.latest().unwrap(), head.height));
            }
            marks.push(ms);
        }
        assert_eq!(
            marks[0], marks[1],
            "transform {transform:?} was not deterministic"
        );
        assert!(marks[0].iter().any(|m| m.is_some()));
    }
}

#[test]
fn a_missing_stale_or_inactive_input_leaves_no_mark() {
    let mut c = chain(staged(40, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    let mut obs = Observer::for_listing(&spec);
    let o = next(&mut c, &mut obs, vec![]);
    let h = o.height;

    // Missing: no observation at all is no mark.
    let none = Observer::for_listing(&spec);
    assert!(none.mark(&spec, h).is_none());
    // Stale: an observation more than `max_obs_age_blocks` behind the head is absent,
    // never stale-usable — at the bound it still counts.
    assert!(spec.risk_mark(&o, h + 8).is_some());
    assert!(spec.risk_mark(&o, h + 9).is_none());
    // Inactive: an underlier not `Open` is absent immediately, no grace — even at age 0,
    // and even where the transform's input stands (`Reference` has one).
    let mut dead = o.clone();
    dead.underlier = UnderlierState::BetweenContracts;
    for t in [
        MarkTransform::Identity,
        MarkTransform::Reference,
        MarkTransform::BandedLive { band_bps: 500 },
        MarkTransform::WindowedStat {
            source: SampleSource::DailyCloses,
            window: 3,
            stat: Stat::Mean,
        },
        MarkTransform::WindowedStat {
            source: SampleSource::HeadPrices,
            window: 3,
            stat: Stat::Mean,
        },
    ] {
        let spec = UnderlierSpec::ndf(&manifest(t), &c.s);
        assert!(spec.risk_mark(&dead, h).is_none(), "transform {t:?}");
    }
    // Terminal likewise.
    dead.underlier = UnderlierState::Terminal;
    assert!(spec.risk_mark(&dead, h).is_none());
}

#[test]
fn an_empty_pool_quotes_nothing_and_the_marks_are_absent() {
    let c = chain(staged(40, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    let mut obs = Observer::for_listing(&spec);
    // A constructed head for the case §4 names — `open` but the pool cannot form, so
    // not `forward_live`. `price_of` returns the floor there, which is no live price.
    let mut head = c.s.clone();
    head.height += 1;
    head.forward.pool_buy = 0;
    head.forward.pool_sell = 0;
    let o = obs.observe(&head, &[]).unwrap().clone();
    assert!(o.open);
    assert!(!o.live);
    assert_eq!(o.live_price, None);
    assert!(o.floor > 0, "the floor still stands; it is not a quote");
    assert_eq!(o.underlier, UnderlierState::BetweenContracts);
    for t in [
        MarkTransform::Identity,
        MarkTransform::Reference,
        MarkTransform::BandedLive { band_bps: 500 },
        MarkTransform::WindowedStat {
            source: SampleSource::HeadPrices,
            window: 3,
            stat: Stat::Mean,
        },
    ] {
        let spec = UnderlierSpec::ndf(&manifest(t), &c.s);
        assert!(spec.risk_mark(&o, o.height).is_none(), "transform {t:?}");
    }
}

#[test]
fn banded_live_clamps_and_windowed_stats_count_what_they_mean() {
    let mut c = chain(staged(40, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::BandedLive { band_bps: 500 }), &c.s);
    let mut obs = Observer::for_listing(&spec);
    let o = next(&mut c, &mut obs, vec![]);

    // The live quote pushed far past the band clamps to reference + band: the band is
    // `part(reference, band_bps)`, floored once.
    let mut pushed = o.clone();
    let band = part(o.reference, 500);
    pushed.live_price = Some(o.reference + 10 * band);
    let mark = spec.risk_mark(&pushed, pushed.height).unwrap();
    assert_eq!(mark.price, o.reference + band);
    // Pushed under: clamps to reference − band.
    pushed.live_price = Some(o.reference - 2 * band);
    let mark = spec.risk_mark(&pushed, pushed.height).unwrap();
    assert_eq!(mark.price, o.reference - band);
    // Inside the band: the live quote is the mark.
    pushed.live_price = Some(o.reference + band / 2);
    let mark = spec.risk_mark(&pushed, pushed.height).unwrap();
    assert_eq!(mark.price, o.reference + band / 2);

    // Windowed stats over a known series: the mean is floored, the median is the lower
    // middle — an actual sample. The samples stand above the floor so `mean`'s floor
    // bound does not bite.
    let stats = |window: u32, stat: Stat| {
        UnderlierSpec::ndf(
            &manifest(MarkTransform::WindowedStat {
                source: SampleSource::DailyCloses,
                window,
                stat,
            }),
            &c.s,
        )
    };
    let mut known = o.clone();
    let prices: [Amount; 4] = [o.floor + 100, o.floor + 300, o.floor + 200, o.floor + 500];
    known.samples = prices
        .iter()
        .enumerate()
        .map(|(i, &price)| DailySample {
            day: i as u64,
            price,
            height: o.height,
            gap_filled: false,
        })
        .collect();
    assert_eq!(
        stats(4, Stat::Mean)
            .risk_mark(&known, o.height)
            .unwrap()
            .price,
        o.floor + 275
    );
    assert_eq!(
        stats(4, Stat::Median)
            .risk_mark(&known, o.height)
            .unwrap()
            .price,
        o.floor + 200
    );
    // The window takes the newest entries only.
    assert_eq!(
        stats(2, Stat::Mean)
            .risk_mark(&known, o.height)
            .unwrap()
            .price,
        o.floor + 350
    );
    // An empty window is an absent mark.
    known.samples = vec![];
    assert!(stats(4, Stat::Mean).risk_mark(&known, o.height).is_none());
}

#[test]
fn the_mark_does_not_care_how_a_block_orders_its_items() {
    let mut c = chain(staged(40, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    let mut obs = Observer::for_listing(&spec);
    next(&mut c, &mut obs, vec![]);

    // One head, two orderings of the same two pushes: the head is a function of the
    // state, the height, the time and the seed — never of the items — so the mark is
    // identical in both orders (M5 at mark level).
    let before = c.s.clone();
    let height = before.height + 1;
    let order_a = vec![
        c.tx(u(1), open(Side::Buy, 90_000 * MINE, 0)),
        c.tx(u(2), open(Side::Sell, 70_000 * MINE, 0)),
    ];
    let mut order_b = order_a.clone();
    order_b.reverse();
    let block = |items: Vec<Item>| BlockInputs {
        height,
        time_ms: before.time_ms,
        beacon: None,
        seed: [0; 32],
        items,
    };
    let (after_a, _) = mine_kernel::apply(&before, &block(order_a));
    let (after_b, _) = mine_kernel::apply(&before, &block(order_b));

    let mut a = obs.clone();
    let mut b = obs.clone();
    let (head, fx) = mine_kernel::apply(&before, &block(vec![]));
    let oa = a.observe(&head, &fx).unwrap().clone();
    let ob = b.observe(&head, &fx).unwrap().clone();
    assert_eq!(oa, ob);
    assert_eq!(spec.risk_mark(&oa, height), spec.risk_mark(&ob, height));
    // The order moved the book, never the mark: the head quote the mark read is the
    // pre-item pool's, not the post-block one's.
    assert_eq!(oa.live_price, Some(before.forward_price()));
    assert_ne!(
        after_a.forward_price(),
        oa.live_price.unwrap(),
        "the items moved the quote after the head the mark read"
    );
    assert_ne!(
        after_b.forward_price(),
        oa.live_price.unwrap(),
        "the items moved the quote after the head the mark read"
    );
}

#[test]
fn staleness_and_inactivity_freeze_the_mark() {
    // M8 at mark level: no qualifying observation within `max_obs_age_blocks`, or an
    // inactive underlier — either way there is no mark and no opens can be priced.
    let mut c = chain(staged(40, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    let mut obs = Observer::for_listing(&spec);
    let o = next(&mut c, &mut obs, vec![]);
    // Fresh at the bound, absent one past it.
    assert!(spec.risk_mark(&o, o.height + 8).is_some());
    assert!(spec.risk_mark(&o, o.height + 9).is_none());
    // Inactive is absent at once, inside the bound.
    let mut dead = o.clone();
    dead.underlier = UnderlierState::BetweenContracts;
    assert!(spec.risk_mark(&dead, o.height).is_none());
    assert_eq!(spec.listing_state(&dead, 1), ListingState::Degraded);
}

// ---- §8 — lifecycle ----

#[test]
fn the_underlier_maps_open_between_and_terminal() {
    let mut c = chain(staged(8, 5));
    // Incubation ends on the backstop inside the second contract's run: past the
    // first's expiry (`opened_day + 8`), before the second's (`opened_day + 16`).
    let epochs_per_fwd_day = (c.s.params.forward.day_ms / c.s.params.epoch_ms).max(1);
    c.s.params.backstop_epoch = (c.s.forward.opened_day + 12) * epochs_per_fwd_day;
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    let mut obs = Observer::for_listing(&spec);

    // Open: a contract is listed with a formed pool.
    let o = next(&mut c, &mut obs, vec![]);
    assert_eq!(o.underlier, UnderlierState::Open);
    assert_eq!(spec.listing_state(&o, 1), ListingState::Active);

    // BetweenContracts: `FwdSettled` landed, no successor `FwdListed` yet. A healthy
    // chain never shows it at a head — settle and relist share one — so this head is
    // constructed: `open` down, pool drained by `settle`, contract's own. Positions
    // bound to the contract settle at the fixing: `Settled`, not `Degraded`.
    let mut head = c.s.clone();
    head.height += 1;
    head.forward.open = false;
    head.forward.pool_buy = 0;
    head.forward.pool_sell = 0;
    let mut between_obs = Observer::for_listing(&spec);
    let between = between_obs.observe(&head, &[]).unwrap().clone();
    assert_eq!(between.underlier, UnderlierState::BetweenContracts);
    assert_eq!(spec.listing_state(&between, 1), ListingState::Settled);
    assert!(spec.risk_mark(&between, between.height).is_none());
    // A chain without the forward is there too: no contract has ever listed.
    let off = State::genesis(Params::with_ember(mine_kernel::testkit::keys(), GENESIS_MS)).unwrap();
    assert_eq!(underlier_state(&off), UnderlierState::BetweenContracts);

    // Expiry: `FwdSettled` of contract 1 and `FwdListed` of contract 2 share one head in
    // a staged launch — the underlier is `Open` the whole way.
    let expiry = c.s.forward.opened_day + 8;
    let o = at_day(&mut c, &mut obs, expiry, vec![]);
    assert_eq!(o.contract, 2);
    assert!(o
        .events
        .iter()
        .any(|e| matches!(e, Effect::FwdSettled { contract: 1, .. })));
    assert!(o
        .events
        .iter()
        .any(|e| matches!(e, Effect::FwdListed { contract: 2, .. })));
    assert_eq!(o.underlier, UnderlierState::Open);

    // Terminal: `forward::end` at the backstop — the final `FwdSettled` lands and no
    // successor can ever list.
    let end_ms = c.s.params.genesis_ms + c.s.params.backstop_epoch * c.s.params.epoch_ms;
    let o = next_at(&mut c, &mut obs, end_ms, vec![]);
    assert_eq!(o.underlier, UnderlierState::Terminal);
    assert!(o.ending_done);
    assert!(spec.risk_mark(&o, o.height).is_none());
    assert_eq!(spec.listing_state(&o, 2), ListingState::Terminated);
}

#[test]
fn a_bound_contract_settles_into_its_own_fixing_and_never_rolls() {
    // M10 at binding level: a position binds `(market_id, contract)` at open; its
    // contract's `FwdSettled` is its fixing; the successor's price settles nothing of
    // it.
    let mut c = chain(staged(6, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    let mut obs = Observer::for_listing(&spec);
    let first = next(&mut c, &mut obs, vec![]);
    assert_eq!(first.contract, 1);
    assert_eq!(spec.listing_state(&first, 1), ListingState::Active);

    // Trade so the contract has real closes, then run the days to expiry.
    let item = c.tx(u(1), open(Side::Buy, 20_000 * MINE, 0));
    next(&mut c, &mut obs, vec![item]);
    let expiry = c.s.forward.opened_day + 6;
    let o = at_day(&mut c, &mut obs, expiry, vec![]);
    let settled_price = o
        .events
        .iter()
        .find_map(|e| match e {
            Effect::FwdSettled {
                contract: 1, price, ..
            } => Some(*price),
            _ => None,
        })
        .expect("contract 1 settled at its expiry head");
    // The terminal fixing is the kernel's record — `FwdSettled.price`, `Settled.price`
    // and the `last_price` the forward keeps all agree; it is read, never recomputed.
    assert_eq!(spec.fixing(&o, 1), Some(settled_price));
    if let Some((_, r)) = o.settled.iter().find(|(c, _)| *c == 1) {
        assert_eq!(r.price, settled_price);
    }
    assert_eq!(o.last_price, settled_price);
    assert!(spec.contract_settled(&o, 1));
    assert_eq!(spec.listing_state(&o, 1), ListingState::Settled);
    // The successor carries no fixing for the bound contract: contract 2 has not
    // settled, and nothing of contract 1 rolls into it.
    assert_eq!(spec.fixing(&o, 2), None);
    assert!(!spec.contract_settled(&o, 2));
    assert_eq!(o.contract, 2);
    assert_eq!(spec.listing_state(&o, 2), ListingState::Active);
}

#[test]
fn a_block_gap_fills_days_and_gap_samples_says_what_they_mean() {
    // M13: `close_days` fills days a block-gap closes with the pool quote as the last
    // block left it; `gap_samples` declares which reading a windowed stat takes.
    let mut c = chain(staged(20, 5));
    let transform = MarkTransform::WindowedStat {
        source: SampleSource::DailyCloses,
        window: 5,
        stat: Stat::Mean,
    };
    let spec_in = UnderlierSpec::ndf(&manifest(transform), &c.s);
    let mut ex_manifest = manifest(transform);
    ex_manifest.gap_samples = GapSamples::Exclude;
    let spec_ex = UnderlierSpec::ndf(&ex_manifest, &c.s);
    let mut obs = Observer::for_listing(&spec_in);

    // Two traded days: each pushes the quote up, each close lands a different sample.
    // The window the tracker adopted at its first head is unvouched — it did not watch
    // the closes land — so only the two it saw count under `Exclude`.
    let d0 = c.s.forward.day + 1;
    let item = c.tx(u(1), open(Side::Buy, 60_000 * MINE, 0));
    at_day(&mut c, &mut obs, d0, vec![item]);
    let item = c.tx(u(2), open(Side::Buy, 60_000 * MINE, 0));
    at_day(&mut c, &mut obs, d0 + 1, vec![item]);
    let o = at_day(&mut c, &mut obs, d0 + 2, vec![]);
    assert_eq!(o.samples.iter().filter(|s| !s.gap_filled).count(), 2);

    // The gap: three days pass in one block — `close_days` pushes the close of the last
    // traded day and `min(passed - 1, window)` fills of the pool quote.
    let o = at_day(&mut c, &mut obs, d0 + 6, vec![]);
    let fills = o.samples.iter().filter(|s| s.gap_filled).count();
    assert_eq!(fills, 3, "days {}..{} had no blocks", d0 + 4, d0 + 6);
    let last: Vec<DailySample> = o.samples.iter().rev().take(3).cloned().collect();
    assert!(last.iter().all(|s| s.gap_filled));
    // Every fill carries the quote as the last block left it.
    let showing = last[0].price;
    assert!(last.iter().all(|s| s.price == showing));

    // The two readings: `CountAsObserved` means the window over all the samples, the
    // repeated quote included; `Exclude` reads only the days a block truly closed.
    let all: Vec<Amount> = o.samples.iter().map(|s| s.price).collect();
    let real: Vec<Amount> = o
        .samples
        .iter()
        .filter(|s| !s.gap_filled)
        .map(|s| s.price)
        .collect();
    let mean_of = |v: &[Amount]| v.iter().sum::<Amount>() / v.len() as Amount;
    let m_in = spec_in.risk_mark(&o, o.height).unwrap();
    let m_ex = spec_ex.risk_mark(&o, o.height).unwrap();
    assert_eq!(m_in.price, mean_of(&all).max(o.floor));
    assert_eq!(m_ex.price, mean_of(&real).max(o.floor));
    assert!(m_in.price > m_ex.price, "the fills repeat the pushed quote");
}

#[test]
fn accepts_no_positions_inside_the_expiry_cutoff() {
    // §8.3: `expiry_admission_cutoff` — a position cannot be opened inside a window its
    // holder cannot understand.
    let mut c = chain(staged(10, 5));
    let mut m = manifest(MarkTransform::Identity);
    m.expiry_admission_cutoff = 3;
    let spec = UnderlierSpec::ndf(&m, &c.s);
    let expiry = c.s.forward.opened_day + 10;
    assert!(spec.accepts_new_positions(&c.s));
    // Three days before expiry: exactly the cutoff, refused.
    while c.s.forward.day + 3 < expiry {
        at_day_no_obs(&mut c);
    }
    assert!(!spec.accepts_new_positions(&c.s));
    // The cutoff is a spec field: with it zero the same head accepts.
    let mut m0 = manifest(MarkTransform::Identity);
    m0.expiry_admission_cutoff = 0;
    let spec0 = UnderlierSpec::ndf(&m0, &c.s);
    assert!(spec0.accepts_new_positions(&c.s));
}

// ---- §10 — admission ----

#[test]
fn the_admission_gates_pass_and_fail_as_checkable_functions() {
    let c = chain(staged(40, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    let reports = check_admission(&spec, &c.s, 0);
    assert_eq!(reports.len(), 10);
    assert!(
        reports.iter().all(|r| r.passed),
        "a sound manifest passes every gate: {reports:?}"
    );
    assert!(admission_passed(&spec, &c.s, 0));

    let fail = |m: &NdfManifest, gate: Gate, s: &State| {
        let spec = UnderlierSpec::ndf(m, s);
        !check_admission(&spec, s, 0)
            .iter()
            .find(|r| r.gate == gate)
            .unwrap()
            .passed
    };
    let m = manifest(MarkTransform::Identity);
    // G1: the binding must resolve — identity 0 never does.
    {
        let mut spec = spec.clone();
        spec.underlier_id = 0;
        assert!(!g1_binding(&spec, &c.s));
    }
    // G2: a DailyCloses window the kernel cannot feed cannot be carried.
    {
        let mut spec = spec.clone();
        spec.mark.transform = MarkTransform::WindowedStat {
            source: SampleSource::DailyCloses,
            window: 99,
            stat: Stat::Mean,
        };
        assert!(!g2_observation(&spec, &c.s));
        spec.mark.transform = MarkTransform::WindowedStat {
            source: SampleSource::DailyCloses,
            window: 0,
            stat: Stat::Mean,
        };
        assert!(!g2_observation(&spec, &c.s));
    }
    // G3: depth below the manifest's floor.
    {
        let mut m = m;
        m.min_depth = c.s.forward.pool_in + 1;
        assert!(fail(&m, Gate::Depth, &c.s));
    }
    // G4: a manipulation cost under the manifest's floor.
    {
        let mut m = m;
        m.min_manip_cost = manip_cost_estimate(&spec, &c.s) + 1;
        assert!(fail(&m, Gate::ManipulationCost, &c.s));
        // And the estimate itself is the FORWARD-BUILD §6.4 figure for an Identity
        // mark: the posted position of `gate_bps` plus its round-trip spread.
        let fee = c.s.params.swap_fee_bps as Amount;
        let posted = c.s.forward.pool_in * spec.admission.gate_bps as Amount / 10_000;
        assert_eq!(
            manip_cost_estimate(&spec, &c.s),
            posted + posted * 2 * fee / 10_000
        );
    }
    // G5: offered leverage past the gap bound.
    {
        let mut m = m;
        m.worst_mark_gap_bps = 9_950;
        m.liquidation_buffer_bps = 40;
        assert!(fail(&m, Gate::GapBound, &c.s));
        // The bound itself: `BPS/L − b > g` ⟺ `L < BPS/(g+b)`.
        assert_eq!(gap_bound_leverage(200, 50), 39);
        assert_eq!(gap_bound_leverage(9_960, 40), 0);
    }
    // G6: the fixing must be the kernel record.
    {
        let mut spec = spec.clone();
        spec.kind = UnderlierKind::Prediction;
        spec.series = SeriesBinding::PredictionSeries { series_id: 7 };
        assert!(!g6_fixing(&spec));
    }
    // G7: no listing on a Terminal series, and a cutoff must be defined.
    {
        let mut spec = spec.clone();
        spec.lifecycle.expiry_admission_cutoff = 0;
        assert!(!g7_lifecycle(&spec, &c.s));
        let mut ended = c.s.clone();
        ended.ending.done = true;
        ended.forward.open = false;
        assert!(!g7_lifecycle(&spec, &ended));
    }
    // G8: budgets must be recorded and checkable — Σ market ≤ aggregate, leverage
    // inside the ceiling, the liability fundable.
    {
        let mut spec = spec.clone();
        spec.budgets.market_budget = spec.budgets.aggregate_budget + 1;
        assert!(!g8_budgets(&spec, 0));
        let mut spec = spec.clone();
        spec.budgets.aggregate_budget = spec.budgets.market_budget * 2;
        assert!(g8_budgets(&spec, spec.budgets.market_budget));
        assert!(!g8_budgets(&spec, spec.budgets.market_budget + 1));
    }
    // G10: the admitted leverage is the least of ceiling, gap bound and reviewed
    // config — never the ceiling by default.
    {
        let mut spec = spec.clone();
        spec.budgets.max_leverage = 50;
        // Reviewed 50, gap bound 39 → admitted 39.
        assert_eq!(admitted_leverage(&spec), 39);
        spec.admission.admitted_leverage = 50;
        assert!(!g10_leverage(&spec));
        let mut spec = spec.clone();
        spec.budgets.max_leverage = 101;
        assert!(!g10_leverage(&spec));
    }
}

#[test]
fn the_depth_and_cost_gates_rerecheck_on_live_state() {
    // G3 and G4 read live state: the record standing at admission is checked against
    // what the underlier shows now.
    let mut c = chain(staged(40, 5));
    let spec = UnderlierSpec::ndf(&manifest(MarkTransform::Identity), &c.s);
    assert!(g3_depth(&spec, &c.s));
    c.s.forward.pool_in = 0;
    assert!(!g3_depth(&spec, &c.s));
    // With no depth to defend a price the cost estimate is nothing — the gate fails.
    assert_eq!(manip_cost_estimate(&spec, &c.s), 0);
    assert!(!g4_manipulation_cost(&spec, &c.s));
}
