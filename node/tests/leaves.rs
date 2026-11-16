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
use mine_kernel::{
    state::{
        Bank, DayBudgets, Ending, Hold, Ladder, LaneUse, Mining, Notice, Opened, Pool, Revenue,
        Seat, Session, Share, Supply, Table, Waiting,
    },
    Account, AccountId, Asset, Authoriser, Change, DayTally, EdgeAccount, EmberRule, Exposure,
    Forward, FwdBank, GameId, Hearth, HouseBank, HouseRound, Instructions, JackpotPool, KeyRing,
    Lobby, Payee, PlaceHolder, PoolEnd, PoolTerms, Position, Queued, RuleAccount, SessionKey,
    Settled, SharedRound, Stake, State, TableId, TableKind, MINE,
};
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
    let mut chain = local.chain();
    let s = &mut chain.kernel;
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
    chain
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
    } not leaves: waiting_sell_embers, waiting_sell_mine, born, batch));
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
        games => |s| s.house.games ^= 4,
        hour => |s| s.house.hour += 1,
        hour_profit => |s| s.house.hour_profit += 1,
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
        prices => |s| s.forward.prices[0] += 1,
        last_price => |s| s.forward.last_price += 1,
        last_floor => |s| s.forward.last_floor += 1,
        last_set => |s| s.forward.last_set += 1,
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
        fleet_low_epochs => |s| s.mining.fleet_low_epochs += 1,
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
