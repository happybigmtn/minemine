//! The house's ledger for its owners (`docs/build/HOUSE-API.md`, section 7B): what an EDGE holder,
//! a part-owner of the house, wants to see of how it is doing, kept as a few small counters the
//! casino layer updates from the kernel's own settlements and closes, so every figure is a proven
//! leaf and none is a gateway's count.
//!
//! - **Each game** (`B`+`t`+game): its books settled, staked, returned and the EDGE they earned
//!   (their exact expected cost C, whole units), all time and today. The house's hold at a game
//!   is `staked − returned`; its expected take is the EDGE.
//! - **Today** (`B`+`d`): the books of the chain's day across every game, what the house won from
//!   players and paid them, how many accounts played, how many of them stand in each band of net
//!   result against the house (from each account's own casino day, `kv`), and the day's largest
//!   single win and loss. It clears at each daily close, when the day becomes a row of the closes.
//! - **The closes** (`B`+`h`): every day's totals since genesis summed, and the last [`KEPT`] days
//!   each as a row: its books, won and paid, players, and the close's equity, earnings, split and
//!   reward index, and the EDGE that shared at it.
//! - **An account's EDGE by day** (`B`+`e`+account): the EDGE its books earned on each of its last
//!   [`EDGE_DAYS`] days with play, and all it earned before them. EDGE is never spent and shares
//!   from the close after the day it was earned, so the account's EDGE at every close, its share of
//!   what shared there (the closes' `eligible`) and what each close paid it (its EDGE times the
//!   index's step) follow from this leaf and the closes, proven, with no history kept per close.
//!
//! Bounded on purpose: one leaf per game, one for today, one for the closes, and one per account
//! that played, written only when its own books settle (an account's day is the kernel's `kv`, and
//! its totals are `B`+`a`). The cost per block is a pass over the block's own settlements, and a
//! rewrite of the closes once a day.
use crate::codec::{Reader, Writer};
use crate::state::Totals;
use mine_kernel::{effect::Effect, GameId, State as Kernel};
use std::collections::{BTreeMap, BTreeSet};

/// The days the closes keep as rows.
pub const KEPT: usize = 60;

/// The days with play an account's EDGE by day keeps; earlier days are summed into `before`.
pub const EDGE_DAYS: usize = 30;

/// An account's EDGE by the day its books earned it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EdgeDays {
    /// All it earned on days before the first kept.
    pub before: u128,
    /// Each day with play and the EDGE earned on it, oldest first, at most [`EDGE_DAYS`].
    pub days: Vec<(u64, u128)>,
}

impl EdgeDays {
    fn add(&mut self, day: u64, edge: u128) {
        match self.days.last_mut() {
            Some((d, e)) if *d == day => *e = e.saturating_add(edge),
            _ => self.days.push((day, edge)),
        }
        while self.days.len() > EDGE_DAYS {
            let (_, e) = self.days.remove(0);
            self.before = self.before.saturating_add(e);
        }
    }

    /// A take from the Hearth or a close's share of the light left cancelled `edge` of what
    /// `day` earned. A take's day is the last kept; a share's can be an earlier kept day or one
    /// already rolled into `before` (catch-up closes).
    fn cancel(&mut self, day: u64, edge: u128) {
        if let Some((_, e)) = self.days.iter_mut().find(|(d, _)| *d == day) {
            *e = e.saturating_sub(edge);
        } else {
            self.before = self.before.saturating_sub(edge);
        }
    }

    /// The EDGE earned before `day`: what shares at the close of `day`.
    pub fn before_day(&self, day: u64) -> u128 {
        self.days
            .iter()
            .filter(|(d, _)| *d < day)
            .fold(self.before, |a, (_, e)| a.saturating_add(*e))
    }
}

/// The bands of an account's net result on the day against the house, in whole MINE: down 1,000
/// or more, 100, 10, 1, less than 1; even; up less than 1, 1, 10, 100, 1,000 or more.
pub const BANDS: usize = 11;

/// The band of an account's day that staked `staked` and got back `returned`.
pub fn band(staked: u128, returned: u128) -> usize {
    const ONE: u128 = 1_000_000_000_000_000_000;
    let step = |x: u128| -> usize {
        match x / ONE {
            0 => 0,
            1..=9 => 1,
            10..=99 => 2,
            100..=999 => 3,
            _ => 4,
        }
    };
    if returned < staked {
        4 - step(staked - returned)
    } else if returned == staked {
        5
    } else {
        6 + step(returned - staked)
    }
}

/// A game's ledger: all time, and the day `day`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GameLedger {
    /// Every book of the game settled since genesis.
    pub all: Totals,
    /// The day `today` counts.
    pub day: u64,
    /// Its books settled on `day`; on any other day they count as nothing.
    pub today: Totals,
}

/// A single book's result at its extreme: what it won or lost, and at which game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extreme {
    /// Its net, in 10^-18 MINE: profit for a win, the stake lost for a loss.
    pub amount: u128,
    /// The game.
    pub game: u32,
}

/// The chain's day at the house, across every game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Today {
    /// The day.
    pub day: u64,
    /// Every book settled that day.
    pub books: Totals,
    /// What the house won from books that lost: their stakes less what came back.
    pub won: u128,
    /// What the house owed books that won: their profit, paid or queued.
    pub lost: u128,
    /// Accounts with a book settled that day.
    pub accounts: u32,
    /// How many of them stand in each band of net result ([`band`]).
    pub bands: [u32; BANDS],
    /// The largest single win of the day (a book's profit).
    pub best: Extreme,
    /// The largest single loss of the day (a book's stake less what came back).
    pub worst: Extreme,
    /// The house's equity after the day's last settlement (cash less the queue).
    pub equity: u128,
}

/// One day, closed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CloseRow {
    /// The day.
    pub day: u64,
    /// Its books.
    pub books: Totals,
    /// What the house won from players that day.
    pub won: u128,
    /// What it owed players that won.
    pub lost: u128,
    /// Accounts that played.
    pub players: u32,
    /// The house's equity at the close, before the split.
    pub equity: u128,
    /// What the close counted as earned (`won − lost`, nothing when negative).
    pub earnings: u128,
    /// Of it, what stayed with the house.
    pub house: u128,
    /// What went to EDGE holders.
    pub holders: u128,
    /// What closes with less than `MIN_SHARING` EDGE eligible kept back as retained capital.
    pub retained: u128,
    /// The reward index after the close (MINE per EDGE, in 10^-18).
    pub index: u128,
    /// The EDGE that shared at the close: all eligible after it.
    pub eligible: u128,
}

/// Every closed day summed, and the last [`KEPT`] as rows, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Closes {
    /// Days closed with any book or payout.
    pub days: u64,
    /// Their books.
    pub books: Totals,
    /// Won from players.
    pub won: u128,
    /// Owed to players.
    pub lost: u128,
    /// To EDGE holders.
    pub holders: u128,
    /// Kept by the house.
    pub house: u128,
    /// Retained capital.
    pub retained: u128,
    /// The last days, oldest first.
    pub rows: Vec<CloseRow>,
}

/// The ledger.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    games: BTreeMap<GameId, GameLedger>,
    today: Today,
    closes: Closes,
    edge: BTreeMap<mine_kernel::AccountId, EdgeDays>,
}

/// The key of a game's ledger, under `B`.
pub fn game_key(game: GameId) -> Vec<u8> {
    let mut k = vec![b't'];
    k.extend_from_slice(&game.0.to_be_bytes());
    k
}
/// The key of an account's EDGE by day, under `B`.
pub fn edge_key(account: &mine_kernel::AccountId) -> Vec<u8> {
    let mut k = vec![b'e'];
    k.extend_from_slice(&account.0);
    k
}
/// The key of today, under `B`.
pub const TODAY_KEY: &[u8] = b"d";
/// The key of the closes, under `B`.
pub const CLOSES_KEY: &[u8] = b"h";

fn add(t: &mut Totals, staked: u128, returned: u128, edge: u128) {
    t.rounds += 1;
    t.staked = t.staked.saturating_add(staked);
    t.returned = t.returned.saturating_add(returned);
    t.edge = t.edge.saturating_add(edge);
}

impl Ledger {
    /// A game's ledger as it counts on the chain's day `day`.
    pub fn game(&self, game: GameId, day: u64) -> GameLedger {
        let mut g = self.games.get(&game).copied().unwrap_or_default();
        if g.day != day {
            g.day = day;
            g.today = Totals::default();
        }
        g
    }

    /// Today, as stored.
    pub fn today(&self) -> &Today {
        &self.today
    }

    /// The closes.
    pub fn closes(&self) -> &Closes {
        &self.closes
    }

    /// An account's EDGE by day, if any book of it has settled.
    pub fn edge_days(&self, who: &mine_kernel::AccountId) -> Option<&EdgeDays> {
        self.edge.get(who)
    }

    /// The kernel's block: its closes and its settlements counted. Returns the leaves it changed.
    pub fn count(&mut self, kernel: &Kernel, effects: &[Effect]) -> BTreeSet<Vec<u8>> {
        let mut dirty = BTreeSet::new();
        let day = kernel.day;
        if self.today.day != day {
            self.roll(kernel, effects, day);
            dirty.insert(TODAY_KEY.to_vec());
            dirty.insert(CLOSES_KEY.to_vec());
        }
        // What each account's books in this block moved its day by.
        let mut moved: BTreeMap<mine_kernel::AccountId, (u128, u128)> = BTreeMap::new();
        for e in effects {
            // A take from the Hearth cancels the day's EDGE it hands back, and a close's share
            // of the light left cancels the EDGE of the day it closes (the kernel's
            // `house::cancel_today`/`cancel_day`): the account's days follow, so a share worked
            // out from them is the kernel's. A game's counts keep the EDGE its books issued.
            if let Effect::HearthTaken { account, edge, .. } = e {
                if *edge > 0 {
                    if let Some(d) = self.edge.get_mut(account) {
                        d.cancel(day, *edge);
                        dirty.insert(edge_key(account));
                    }
                }
                continue;
            }
            if let Effect::HearthShared {
                day: shared,
                account,
                edge,
                ..
            } = e
            {
                if *edge > 0 {
                    if let Some(d) = self.edge.get_mut(account) {
                        d.cancel(*shared, *edge);
                        dirty.insert(edge_key(account));
                    }
                }
                continue;
            }
            let Effect::HouseSettled {
                account,
                game,
                stake,
                returned,
                edge,
                ..
            } = e
            else {
                continue;
            };
            let (stake, returned, edge) = (*stake, *returned, *edge);
            let mut g = self.game(*game, day);
            add(&mut g.all, stake, returned, edge);
            add(&mut g.today, stake, returned, edge);
            self.games.insert(*game, g);
            dirty.insert(game_key(*game));
            let t = &mut self.today;
            add(&mut t.books, stake, returned, edge);
            if returned < stake {
                let lost = stake - returned;
                t.won = t.won.saturating_add(lost);
                if lost > t.worst.amount {
                    t.worst = Extreme {
                        amount: lost,
                        game: game.0,
                    };
                }
            } else {
                let won = returned - stake;
                t.lost = t.lost.saturating_add(won);
                if won > t.best.amount {
                    t.best = Extreme {
                        amount: won,
                        game: game.0,
                    };
                }
            }
            if edge > 0 {
                self.edge.entry(*account).or_default().add(day, edge);
                dirty.insert(edge_key(account));
            }
            let m = moved.entry(*account).or_default();
            m.0 = m.0.saturating_add(stake);
            m.1 = m.1.saturating_add(returned);
        }
        if moved.is_empty() {
            return dirty;
        }
        // Each account's day after the block is the kernel's own tally; before it, that less this
        // block's books. An account whose day held nothing before joins the count.
        for (who, (staked, returned)) in moved {
            let now = mine_kernel::hearth::today(kernel, &who);
            let (was_staked, was_returned) = (
                now.staked.saturating_sub(staked),
                now.returned.saturating_sub(returned),
            );
            let t = &mut self.today;
            if was_staked == 0 {
                t.accounts += 1;
            } else {
                let b = &mut t.bands[band(was_staked, was_returned)];
                *b = b.saturating_sub(1);
            }
            t.bands[band(now.staked, now.returned)] += 1;
        }
        self.today.equity = mine_kernel::house::equity(kernel);
        dirty.insert(TODAY_KEY.to_vec());
        dirty
    }

    /// The day ends: it becomes a row of the closes, with the kernel's close of it, and today
    /// starts afresh on `day`.
    fn roll(&mut self, kernel: &Kernel, effects: &[Effect], day: u64) {
        let t = self.today;
        let close = effects.iter().find_map(|e| match e {
            Effect::HouseClosed {
                day: d,
                equity,
                earnings,
                house,
                holders,
                retained,
                supply,
                ..
            } if *d == t.day => Some((*equity, *earnings, *house, *holders, *retained, *supply)),
            _ => None,
        });
        // A close the kernel did not record earned nothing and moved nothing: its equity is the
        // day's last.
        let (equity, earnings, house, holders, retained, eligible) =
            close.unwrap_or((t.equity, 0, 0, 0, 0, kernel.house.supply));
        // A day with no book earned nothing: it is no row (a close that only made EDGE eligible).
        if t.books.rounds > 0 || earnings > 0 {
            let c = &mut self.closes;
            c.days += 1;
            c.books.rounds += t.books.rounds;
            c.books.staked = c.books.staked.saturating_add(t.books.staked);
            c.books.returned = c.books.returned.saturating_add(t.books.returned);
            c.books.edge = c.books.edge.saturating_add(t.books.edge);
            c.won = c.won.saturating_add(t.won);
            c.lost = c.lost.saturating_add(t.lost);
            c.holders = c.holders.saturating_add(holders);
            c.house = c.house.saturating_add(house);
            c.retained = c.retained.saturating_add(retained);
            c.rows.push(CloseRow {
                day: t.day,
                books: t.books,
                won: t.won,
                lost: t.lost,
                players: t.accounts,
                equity,
                earnings,
                house,
                holders,
                retained,
                index: kernel
                    .house_closes
                    .get(&t.day)
                    .copied()
                    .unwrap_or(kernel.house.index),
                eligible,
            });
            if c.rows.len() > KEPT {
                let over = c.rows.len() - KEPT;
                c.rows.drain(..over);
            }
        }
        self.today = Today {
            day,
            equity: mine_kernel::house::equity(kernel),
            ..Today::default()
        };
    }

    /// Every leaf's key, under `B`.
    pub fn leaf_keys(&self) -> Vec<Vec<u8>> {
        let mut keys = vec![TODAY_KEY.to_vec(), CLOSES_KEY.to_vec()];
        keys.extend(self.games.keys().map(|g| game_key(*g)));
        keys.extend(self.edge.keys().map(edge_key));
        keys
    }

    /// A leaf's bytes by its key under `B`, or none; `None` too for a key that is not the ledger's.
    pub fn leaf(&self, key: &[u8]) -> Option<Option<Vec<u8>>> {
        match key {
            b"d" => Some(Some(encode_today(&self.today))),
            b"h" => Some(Some(encode_closes(&self.closes))),
            [b't', rest @ ..] if rest.len() == 4 => {
                let game = GameId(u32::from_be_bytes(rest.try_into().ok()?));
                Some(self.games.get(&game).map(encode_game))
            }
            [b'e', rest @ ..] if rest.len() == 32 => {
                let who = mine_kernel::AccountId(rest.try_into().ok()?);
                Some(self.edge.get(&who).map(encode_edge_days))
            }
            _ => None,
        }
    }

    /// The ledger as bytes, for a snapshot.
    pub fn encode(&self, w: &mut Writer) {
        w.u32(self.games.len() as u32);
        for (g, l) in &self.games {
            w.u32(g.0);
            w.bytes(&encode_game(l));
        }
        w.bytes(&encode_today(&self.today));
        w.bytes(&encode_closes(&self.closes));
        w.u32(self.edge.len() as u32);
        for (a, e) in &self.edge {
            w.fixed(&a.0);
            w.bytes(&encode_edge_days(e));
        }
    }

    /// What [`Ledger::encode`] wrote.
    pub fn decode(r: &mut Reader) -> Option<Ledger> {
        let mut l = Ledger::default();
        for _ in 0..r.count(8)? {
            let g = GameId(r.u32()?);
            l.games.insert(g, decode_game(r.bytes()?)?);
        }
        l.today = decode_today(r.bytes()?)?;
        l.closes = decode_closes(r.bytes()?)?;
        for _ in 0..r.count(36)? {
            let a = mine_kernel::AccountId(r.arr()?);
            l.edge.insert(a, decode_edge_days(r.bytes()?)?);
        }
        Some(l)
    }
}

fn write_totals(w: &mut Writer, t: &Totals) {
    w.u64(t.rounds);
    w.u128(t.staked);
    w.u128(t.returned);
    w.u128(t.edge);
}

fn read_totals(r: &mut Reader) -> Option<Totals> {
    Some(Totals {
        rounds: r.u64()?,
        staked: r.u128()?,
        returned: r.u128()?,
        edge: r.u128()?,
    })
}

/// A game's ledger: all time (totals), the day (8), today (totals).
pub fn encode_game(g: &GameLedger) -> Vec<u8> {
    let mut w = Writer::default();
    write_totals(&mut w, &g.all);
    w.u64(g.day);
    write_totals(&mut w, &g.today);
    w.0
}

/// A game's ledger from its leaf.
pub fn decode_game(bytes: &[u8]) -> Option<GameLedger> {
    let mut r = Reader::new(bytes);
    let g = GameLedger {
        all: read_totals(&mut r)?,
        day: r.u64()?,
        today: read_totals(&mut r)?,
    };
    r.done().then_some(g)
}

/// Today: day (8), books (totals), won, lost (16 each), accounts (4), the bands (4 each), the best
/// and the worst (16 and 4 each), equity (16).
pub fn encode_today(t: &Today) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(t.day);
    write_totals(&mut w, &t.books);
    w.u128(t.won);
    w.u128(t.lost);
    w.u32(t.accounts);
    for b in t.bands {
        w.u32(b);
    }
    for x in [t.best, t.worst] {
        w.u128(x.amount);
        w.u32(x.game);
    }
    w.u128(t.equity);
    w.0
}

/// Today from its leaf.
pub fn decode_today(bytes: &[u8]) -> Option<Today> {
    let mut r = Reader::new(bytes);
    let mut t = Today {
        day: r.u64()?,
        books: read_totals(&mut r)?,
        won: r.u128()?,
        lost: r.u128()?,
        accounts: r.u32()?,
        ..Today::default()
    };
    for b in &mut t.bands {
        *b = r.u32()?;
    }
    for x in [&mut t.best, &mut t.worst] {
        x.amount = r.u128()?;
        x.game = r.u32()?;
    }
    t.equity = r.u128()?;
    r.done().then_some(t)
}

/// The closes: days (8), books (totals), won, lost, holders, house, retained (16 each), then the
/// rows, a count first, each day (8), books, won, lost, players (4), equity, earnings, house,
/// holders, retained, index, eligible (16 each).
pub fn encode_closes(c: &Closes) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(c.days);
    write_totals(&mut w, &c.books);
    for x in [c.won, c.lost, c.holders, c.house, c.retained] {
        w.u128(x);
    }
    w.u32(c.rows.len() as u32);
    for x in &c.rows {
        w.u64(x.day);
        write_totals(&mut w, &x.books);
        w.u128(x.won);
        w.u128(x.lost);
        w.u32(x.players);
        for v in [
            x.equity, x.earnings, x.house, x.holders, x.retained, x.index, x.eligible,
        ] {
            w.u128(v);
        }
    }
    w.0
}

/// The closes from their leaf.
pub fn decode_closes(bytes: &[u8]) -> Option<Closes> {
    let mut r = Reader::new(bytes);
    let mut c = Closes {
        days: r.u64()?,
        books: read_totals(&mut r)?,
        won: r.u128()?,
        lost: r.u128()?,
        holders: r.u128()?,
        house: r.u128()?,
        retained: r.u128()?,
        rows: Vec::new(),
    };
    for _ in 0..r.count(64)? {
        let mut x = CloseRow {
            day: r.u64()?,
            books: read_totals(&mut r)?,
            won: r.u128()?,
            lost: r.u128()?,
            players: r.u32()?,
            ..CloseRow::default()
        };
        for v in [
            &mut x.equity,
            &mut x.earnings,
            &mut x.house,
            &mut x.holders,
            &mut x.retained,
            &mut x.index,
            &mut x.eligible,
        ] {
            *v = r.u128()?;
        }
        c.rows.push(x);
    }
    (c.rows.len() <= KEPT && r.done()).then_some(c)
}

/// An account's EDGE by day: before (16), then the days, a count first, each day (8), EDGE (16).
pub fn encode_edge_days(e: &EdgeDays) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(e.before);
    w.u32(e.days.len() as u32);
    for (d, x) in &e.days {
        w.u64(*d);
        w.u128(*x);
    }
    w.0
}

/// An account's EDGE by day from its leaf.
pub fn decode_edge_days(bytes: &[u8]) -> Option<EdgeDays> {
    let mut r = Reader::new(bytes);
    let mut e = EdgeDays {
        before: r.u128()?,
        days: Vec::new(),
    };
    for _ in 0..r.count(24)? {
        e.days.push((r.u64()?, r.u128()?));
    }
    (e.days.len() <= EDGE_DAYS && r.done()).then_some(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINE: u128 = 1_000_000_000_000_000_000;

    #[test]
    fn bands_split_down_even_and_up_by_whole_mine() {
        assert_eq!(band(10 * MINE, 10 * MINE), 5);
        assert_eq!(band(MINE, MINE / 2), 4);
        assert_eq!(band(2 * MINE, 0), 3);
        assert_eq!(band(50 * MINE, 0), 2);
        assert_eq!(band(500 * MINE, 0), 1);
        assert_eq!(band(5_000 * MINE, 0), 0);
        assert_eq!(band(MINE, MINE + 1), 6);
        assert_eq!(band(MINE, 3 * MINE), 7);
        assert_eq!(band(MINE, 36 * MINE), 8);
        assert_eq!(band(MINE, 350 * MINE), 9);
        assert_eq!(band(MINE, 5_000 * MINE), 10);
    }

    #[test]
    fn leaves_read_back_as_written() {
        let g = GameLedger {
            all: Totals {
                rounds: 3,
                staked: 7,
                returned: 5,
                edge: 1,
            },
            day: 4,
            today: Totals {
                rounds: 1,
                staked: 2,
                returned: 0,
                edge: 1,
            },
        };
        assert_eq!(decode_game(&encode_game(&g)), Some(g));
        let mut t = Today {
            day: 9,
            won: 4,
            lost: 2,
            accounts: 3,
            equity: 99,
            ..Today::default()
        };
        t.bands[2] = 2;
        t.bands[7] = 1;
        t.best = Extreme {
            amount: 6,
            game: 100,
        };
        t.worst = Extreme {
            amount: 8,
            game: 102,
        };
        assert_eq!(decode_today(&encode_today(&t)), Some(t));
        let c = Closes {
            days: 2,
            won: 5,
            rows: vec![
                CloseRow {
                    day: 1,
                    players: 2,
                    index: 77,
                    ..CloseRow::default()
                };
                3
            ],
            ..Closes::default()
        };
        assert_eq!(decode_closes(&encode_closes(&c)), Some(c.clone()));
        let mut e = EdgeDays::default();
        for d in 0..40u64 {
            e.add(d, 2);
            e.add(d, 1);
        }
        assert_eq!(e.days.len(), EDGE_DAYS);
        assert_eq!(e.before, 30);
        assert_eq!(e.before_day(40), 120);
        assert_eq!(e.before_day(11), 33);
        assert_eq!(decode_edge_days(&encode_edge_days(&e)), Some(e));
        let mut bad = encode_closes(&c);
        bad.push(0);
        assert_eq!(decode_closes(&bad), None);
    }
}
