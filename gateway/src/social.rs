//! What each account has won and lost at the public tables, by game and season, and the figures
//! across accounts that the Social tab places it among (`docs/build/SOCIAL.md`).
//!
//! This is the gateway's own arithmetic over the table layer's `Seated` and `Settled` events of
//! the blocks it followed, as `standing` is its arithmetic over state: no proof covers it, and a
//! page says so. It starts counting at the first block this gateway saw (`since`), so a gateway
//! that started after genesis knows less than one that ran from it. Anyone with the blocks can
//! work the same figures out again. The proven version is a leaf of the table layer
//! (`SOCIAL.md`, section 3, "The leaf"), not built yet.
//!
//! - A heat counts when it settles at a public tier (not a room, not a fault). Its buy-in is the
//!   kernel table's, read when it was seated; a house seat is no account and is not counted.
//! - A seat's place is by what it was paid and then by its score after penalties: `beaten` is
//!   the seats below it on both.
//! - Points (`SOCIAL.md` 2.3): 2 a heat and 1 for each seat beaten, twice for an account's first
//!   [`DOUBLED_A_DAY`] heats of a chain day. They never fall within a season.
//! - Everything across accounts (the strip of tenths, who is placed, the circle) is worked out at
//!   most once in [`SOCIAL_EVERY`]; an account's own rows are read as they stand.
use crate::hub::num;
use mine_core::Json;
use mine_kernel::{AccountId, GameId, Payee, State, TableId, TableKind};
use mine_node::{app::Published, exec::Note};
use mine_table::Event;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// A season's length in chain days, counted from genesis (`SOCIAL.md` 2.3).
pub const SEASON_DAYS: u64 = 28;
/// Heats of a game in a season before an account is placed in it (`SOCIAL.md` 2.1).
pub const PLACED_AFTER: u32 = 20;
/// How long the figures across accounts are served before they are worked out again.
pub const SOCIAL_EVERY: Duration = Duration::from_secs(30);
/// How many accounts a week's circle holds (`SOCIAL.md` 2.4).
pub const CIRCLE: usize = 30;
/// Heats together in a season that make two accounts rivals.
pub const RIVAL_HEATS: u32 = 5;
/// An account's heats a day whose points count twice.
pub const DOUBLED_A_DAY: u32 = 3;
/// The most strips (game and buy-in) served.
const STRIPS: usize = 64;
/// The most days of an account's line served.
const LINE_DAYS: u64 = 56;

/// One account's heats of one game in one season.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    /// Heats finished.
    pub heats: u32,
    /// What it put in: the buy-ins.
    pub paid_in: u128,
    /// What the tables paid it.
    pub paid_out: u128,
    /// How often it came first, second and third.
    pub places: [u32; 3],
    /// Seats it finished above.
    pub beaten: u32,
    /// Heats at each buy-in.
    pub buy_ins: BTreeMap<u128, u32>,
    /// The net as the percentile counts it (`SOCIAL.md` 4, the pair rule): a loss in full, and of
    /// a gain only the share won from house seats and from seats met in fewer than
    /// [`RIVAL_HEATS`] heats this season, this one included.
    pub counted: i128,
}

impl Row {
    /// Paid out less paid in.
    pub fn net(&self) -> i128 {
        self.paid_out as i128 - self.paid_in as i128
    }

    /// The buy-in played most; the larger of two played as often.
    pub fn buy_in(&self) -> u128 {
        self.buy_ins
            .iter()
            .max_by_key(|(b, n)| (**n, **b))
            .map_or(0, |(b, _)| *b)
    }
}

/// A seated table, as it will be counted when it settles.
#[derive(Clone, Debug)]
pub struct Seating {
    /// The game.
    pub game: GameId,
    /// Each seat's buy-in.
    pub buy_in: u128,
    /// Whose each seat is: none for a house seat.
    pub who: Vec<Option<AccountId>>,
}

/// What a page is told of the accounts at one game and buy-in this season.
#[derive(Clone, Debug, Default)]
struct Strip {
    /// Each placed account's net, best first.
    placed: Vec<(i128, AccountId)>,
}

/// Everything the gateway has counted.
#[derive(Debug, Default)]
pub struct Ledger {
    /// The first height counted.
    pub since: Option<u64>,
    open: BTreeMap<u64, Seating>,
    rows: BTreeMap<(AccountId, u64, GameId), Row>,
    points: BTreeMap<(AccountId, u64), u64>,
    week: BTreeMap<(u64, AccountId), u64>,
    daily: BTreeMap<(AccountId, u64), (u32, i128)>,
    met: BTreeMap<(AccountId, u64), BTreeMap<AccountId, u32>>,
}

/// The name a page knows a game by.
pub fn game_name(game: GameId) -> String {
    mine_table::games::game(game).map_or_else(|| format!("game-{}", game.0), |g| g.name.to_string())
}

impl Ledger {
    /// A table was seated: note whose each seat is, unless it is a room's.
    pub fn seated(&mut self, table: u64, seating: Seating) {
        self.open.insert(table, seating);
    }

    /// A table faulted or went back: it is not counted.
    pub fn dropped(&mut self, table: u64) {
        self.open.remove(&table);
    }

    /// A table settled on chain day `day`: count it for every account at it.
    pub fn settled(
        &mut self,
        table: u64,
        day: u64,
        scores: &[i64],
        penalties: &[i64],
        split: &[u128],
    ) {
        let Some(seating) = self.open.remove(&table) else {
            return;
        };
        let n = seating.who.len();
        if split.len() != n {
            return;
        }
        let key = |i: usize| {
            let score =
                scores.get(i).copied().unwrap_or(0) - penalties.get(i).copied().unwrap_or(0);
            (split[i], score)
        };
        let season = day / SEASON_DAYS;
        let week = day / 7;
        for (i, who) in seating.who.iter().enumerate() {
            let Some(who) = *who else { continue };
            let mine = key(i);
            let above = (0..n).filter(|&j| key(j) > mine).count();
            let beaten = (0..n).filter(|&j| key(j) < mine).count() as u32;
            // The pair rule: a gain is split over the seats that lost, each by what it lost (the
            // proportional rule), and only the parts from house seats and from seats met in fewer
            // than RIVAL_HEATS heats this season, this one included, count in the percentile.
            let net = split[i] as i128 - seating.buy_in as i128;
            let counted = if net <= 0 {
                net
            } else {
                let met = self.met.get(&(who, season));
                let (mut all, mut fresh) = (0i128, 0i128);
                for (j, other) in seating.who.iter().enumerate() {
                    if j == i {
                        continue;
                    }
                    let lost = (seating.buy_in as i128 - split[j] as i128).max(0);
                    let together = other
                        .and_then(|o| met.and_then(|m| m.get(&o)).copied())
                        .unwrap_or(0);
                    all += lost;
                    if *other != Some(who) && (other.is_none() || together + 1 < RIVAL_HEATS) {
                        fresh += lost;
                    }
                }
                if all == 0 {
                    net
                } else {
                    net * fresh / all
                }
            };
            let row = self.rows.entry((who, season, seating.game)).or_default();
            row.counted += counted;
            row.heats += 1;
            row.paid_in += seating.buy_in;
            row.paid_out += split[i];
            if above < 3 {
                row.places[above] += 1;
            }
            row.beaten += beaten;
            *row.buy_ins.entry(seating.buy_in).or_insert(0) += 1;
            let today = self.daily.entry((who, day)).or_insert((0, 0));
            let doubled = today.0 < DOUBLED_A_DAY;
            today.0 += 1;
            today.1 += net;
            let points = u64::from(2 + beaten) * if doubled { 2 } else { 1 };
            *self.points.entry((who, season)).or_insert(0) += points;
            *self.week.entry((week, who)).or_insert(0) += points;
            for other in seating.who.iter().flatten().filter(|o| **o != who) {
                *self
                    .met
                    .entry((who, season))
                    .or_default()
                    .entry(*other)
                    .or_insert(0) += 1;
            }
        }
    }

    /// Take a final block: its seated, settled and faulted tables.
    pub fn observe(&mut self, height: u64, day: u64, notes: &[Note], kernel: &State) {
        self.since.get_or_insert(height);
        for note in notes {
            let Note::Table(event) = note else { continue };
            match event {
                Event::Seated { table, .. } => {
                    if let Some(seating) = seating_of(kernel, *table) {
                        self.seated(*table, seating);
                    }
                }
                Event::Settled {
                    table,
                    scores,
                    penalties,
                    split,
                    ..
                } => self.settled(*table, day, scores, penalties, split),
                Event::Faulted { table, .. } | Event::Returned { table } => self.dropped(*table),
                _ => {}
            }
        }
    }

    fn strips(&self, season: u64) -> BTreeMap<(GameId, u128), Strip> {
        let mut strips: BTreeMap<(GameId, u128), Strip> = BTreeMap::new();
        for ((who, s, game), row) in &self.rows {
            if *s != season || row.heats < PLACED_AFTER {
                continue;
            }
            strips
                .entry((*game, row.buy_in()))
                .or_default()
                .placed
                .push((row.counted, *who));
        }
        for strip in strips.values_mut() {
            strip.placed.sort_by(|a, b| b.cmp(a));
        }
        strips
    }

    /// The figures across accounts: for each game and buy-in, how many are placed and the mean
    /// net of each tenth of them, best first (each placed account a bar of its own under ten).
    pub fn across(&self, season: u64) -> Json {
        let strips = self.strips(season);
        let list = strips.iter().take(STRIPS).map(|((game, buy_in), strip)| {
            let n = strip.placed.len();
            let parts = n.min(10);
            let tenths = (0..parts).map(|k| {
                let (from, to) = (k * n / parts, (k + 1) * n / parts);
                let sum: i128 = strip.placed[from..to].iter().map(|(net, _)| *net).sum();
                Json::from((sum / (to - from) as i128).to_string())
            });
            Json::obj([
                ("game", Json::from(game_name(*game))),
                ("buyIn", Json::from(buy_in.to_string())),
                ("placed", num(n)),
                ("tenths", Json::Arr(tenths.collect())),
            ])
        });
        Json::Arr(list.collect())
    }

    /// One account's own figures this season, placed among `strips`.
    fn you(&self, who: AccountId, day: u64, strips: &BTreeMap<(GameId, u128), Strip>) -> Json {
        let season = day / SEASON_DAYS;
        let games = self
            .rows
            .range((who, season, GameId(0))..=(who, season, GameId(u32::MAX)))
            .map(|((_, _, game), row)| {
                let buy_in = row.buy_in();
                let placed = row.heats >= PLACED_AFTER;
                let strip = strips.get(&(*game, buy_in));
                let others: Vec<i128> = strip
                    .map(|s| {
                        s.placed
                            .iter()
                            .filter(|(_, a)| *a != who)
                            .map(|(n, _)| *n)
                            .collect()
                    })
                    .unwrap_or_default();
                let ahead = (placed && !others.is_empty()).then(|| {
                    let below = others.iter().filter(|n| **n < row.counted).count();
                    num(below * 100 / others.len())
                });
                Json::obj([
                    ("game", Json::from(game_name(*game))),
                    ("heats", num(row.heats)),
                    ("paidIn", Json::from(row.paid_in.to_string())),
                    ("paidOut", Json::from(row.paid_out.to_string())),
                    ("net", Json::from(row.net().to_string())),
                    ("places", Json::arr(row.places.iter().map(|p| num(*p)))),
                    ("beaten", num(row.beaten)),
                    ("buyIn", Json::from(buy_in.to_string())),
                    ("others", num(others.len())),
                    ("ahead", ahead.unwrap_or(Json::Null)),
                ])
            });
        let all: i128 = self
            .rows
            .iter()
            .filter(|((a, _, _), _)| *a == who)
            .map(|(_, r)| r.net())
            .sum();
        let seasons = self
            .points
            .range((who, 0)..=(who, u64::MAX))
            .map(|((_, s), p)| Json::arr([num(*s), num(*p)]));
        let line = self
            .daily
            .range((who, day.saturating_sub(LINE_DAYS))..=(who, day))
            .map(|((_, d), (heats, net))| {
                Json::arr([num(*d), num(*heats), Json::from(net.to_string())])
            });
        // Days in a row with a heat, up to today, or up to yesterday while today is still open.
        let played = |d: u64| self.daily.contains_key(&(who, d));
        let mut streak = 0u64;
        let mut d = if played(day) {
            day
        } else {
            day.wrapping_sub(1)
        };
        while d != u64::MAX && played(d) {
            streak += 1;
            d = d.wrapping_sub(1);
        }
        let mut rivals: Vec<(u32, AccountId)> = self
            .met
            .get(&(who, season))
            .map(|m| {
                m.iter()
                    .filter(|(_, n)| **n >= RIVAL_HEATS)
                    .map(|(a, n)| (*n, *a))
                    .collect()
            })
            .unwrap_or_default();
        rivals.sort_by(|a, b| b.cmp(a));
        let rivals = rivals.iter().take(5).map(|(n, a)| {
            Json::obj([
                ("who", Json::from(mine_core::hex(&a.0))),
                ("heats", num(*n)),
            ])
        });
        Json::obj([
            ("games", Json::Arr(games.collect())),
            ("allNet", Json::from(all.to_string())),
            ("seasons", Json::Arr(seasons.collect())),
            ("line", Json::Arr(line.collect())),
            ("streak", num(streak)),
            ("circle", self.circle(who, day / 7)),
            ("rivals", Json::Arr(rivals.collect())),
        ])
    }

    /// This week's circle around an account: up to [`CIRCLE`] accounts that played this week,
    /// those nearest it by the week's points, ranked by them. Each row names the account by its
    /// key and its points; nothing else.
    fn circle(&self, who: AccountId, week: u64) -> Json {
        let mut all: Vec<(u64, AccountId)> = self
            .week
            .range((week, AccountId([0; 32]))..=(week, AccountId([0xff; 32])))
            .map(|((_, a), p)| (*p, *a))
            .collect();
        if !all.iter().any(|(_, a)| *a == who) {
            all.push((0, who));
        }
        all.sort_by(|a, b| b.cmp(a));
        let at = all.iter().position(|(_, a)| *a == who).unwrap_or(0);
        let from = at
            .saturating_sub(CIRCLE / 2)
            .min(all.len().saturating_sub(CIRCLE));
        let rows = all
            .iter()
            .enumerate()
            .skip(from)
            .take(CIRCLE)
            .map(|(i, (p, a))| {
                Json::obj([
                    ("rank", num(i + 1)),
                    ("who", Json::from(mine_core::hex(&a.0))),
                    ("points", num(*p)),
                ])
            });
        Json::Arr(rows.collect())
    }
}

/// Whose each seat of a newly seated table is, from the kernel's table: none for a public table
/// that is not there or for a room.
pub fn seating_of(kernel: &State, table: u64) -> Option<Seating> {
    let t = kernel.tables.get(&TableId(table))?;
    if t.kind == TableKind::Room {
        return None;
    }
    let who = t
        .seats
        .iter()
        .map(|seat| match seat.payee {
            Payee::Account(a) => Some(a),
            Payee::Bots => None,
            Payee::Session(key) | Payee::Mandate(key) => {
                Some(kernel.sessions.get(&key).map_or(key, |s| s.owner))
            }
        })
        .collect();
    Some(Seating {
        game: t.game,
        buy_in: t.buy_in,
        who,
    })
}

/// The figures across accounts as last worked out: the JSON served and the strips behind it.
type Across = Arc<(Json, BTreeMap<(GameId, u128), Strip>)>;

/// What the gateway keeps for the `social` read.
#[derive(Default)]
pub struct Social {
    ledger: Mutex<Ledger>,
    /// When, for which season, and what.
    cached: Mutex<Option<(Instant, u64, Across)>>,
}

impl Social {
    /// A block is final: count its tables.
    pub fn observe(&self, published: &Published) {
        let k = &published.chain.kernel;
        self.ledger
            .lock()
            .unwrap()
            .observe(k.height, k.day, &published.outcome.notes, k);
    }

    /// The `social` read: the figures across accounts, and an account's own when one is named.
    pub fn answer(&self, s: &State, who: Option<AccountId>, now: Instant) -> Json {
        let season = s.day / SEASON_DAYS;
        let across = {
            let mut cached = self.cached.lock().unwrap();
            match cached.as_ref() {
                Some((at, was, a)) if *was == season && now.duration_since(*at) < SOCIAL_EVERY => {
                    a.clone()
                }
                _ => {
                    let ledger = self.ledger.lock().unwrap();
                    let a = Arc::new((ledger.across(season), ledger.strips(season)));
                    *cached = Some((now, season, a.clone()));
                    a
                }
            }
        };
        let ledger = self.ledger.lock().unwrap();
        Json::obj([
            ("t", Json::from("social")),
            ("height", num(s.height)),
            ("since", ledger.since.map_or(Json::Null, num)),
            ("day", num(s.day)),
            ("season", num(season)),
            ("seasonDays", num(SEASON_DAYS)),
            ("placedAfter", num(PLACED_AFTER)),
            ("games", across.0.clone()),
            (
                "you",
                who.map_or(Json::Null, |w| ledger.you(w, s.day, &across.1)),
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: AccountId = AccountId([1; 32]);
    const B: AccountId = AccountId([2; 32]);
    const G: GameId = GameId(7);

    fn heat(l: &mut Ledger, table: u64, day: u64, split: &[u128]) {
        l.seated(
            table,
            Seating {
                game: G,
                buy_in: 10,
                who: vec![Some(A), Some(B), None],
            },
        );
        l.settled(table, day, &[3, 2, 1], &[0, 0, 0], split);
    }

    #[test]
    fn a_heat_counts_buy_ins_payouts_places_and_points() {
        let mut l = Ledger::default();
        heat(&mut l, 1, 0, &[20, 7, 2]);
        let a = &l.rows[&(A, 0, G)];
        assert_eq!((a.heats, a.paid_in, a.paid_out, a.net()), (1, 10, 20, 10));
        assert_eq!((a.places, a.beaten), ([1, 0, 0], 2));
        let b = &l.rows[&(B, 0, G)];
        assert_eq!((b.net(), b.places, b.beaten), (-3, [0, 1, 0], 1));
        // The first three heats of a day count twice: (2 + 2) * 2 and (2 + 1) * 2.
        assert_eq!((l.points[&(A, 0)], l.points[&(B, 0)]), (8, 6));
        // A house seat is no account.
        assert_eq!(l.rows.len(), 2);
    }

    #[test]
    fn points_never_fall_and_only_three_heats_a_day_count_twice() {
        let mut l = Ledger::default();
        for t in 0..5 {
            heat(&mut l, t, 3, &[20, 7, 2]);
        }
        assert_eq!(l.points[&(A, 0)], 3 * 8 + 2 * 4);
        heat(&mut l, 9, 4, &[2, 7, 20]);
        assert_eq!(l.points[&(A, 0)], 3 * 8 + 2 * 4 + 2 * 2);
        // A new season counts apart.
        heat(&mut l, 10, SEASON_DAYS, &[20, 7, 2]);
        assert_eq!(l.points[&(A, 1)], 8);
    }

    #[test]
    fn an_account_is_placed_after_its_heats_and_ranked_among_others_at_its_buy_in() {
        let mut l = Ledger::default();
        for t in 0..u64::from(PLACED_AFTER) {
            heat(&mut l, t, 0, &[20, 7, 2]);
        }
        let s = l.strips(0);
        let strip = &s[&(G, 10)];
        // The pair rule: after four heats together only what the house seat lost counts, 10 × 8 / 11.
        assert_eq!(strip.placed, vec![(4 * 10 + 16 * 7, A), (-60, B)]);
        let you = l.you(B, 0, &s);
        let game = &you.get("games").unwrap().as_arr().unwrap()[0];
        assert_eq!(game.get("ahead").unwrap().as_int(), Some(0));
        let you = l.you(A, 0, &s);
        let game = &you.get("games").unwrap().as_arr().unwrap()[0];
        assert_eq!(game.get("ahead").unwrap().as_int(), Some(100));
        // Two placed: each its own bar.
        let across = l.across(0);
        let tenths = across.as_arr().unwrap()[0]
            .get("tenths")
            .unwrap()
            .as_arr()
            .unwrap()
            .to_vec();
        assert_eq!(tenths, vec![Json::from("152"), Json::from("-60")]);
        // Twenty heats together: rivals.
        let rivals = you.get("rivals").unwrap().as_arr().unwrap();
        assert_eq!(rivals[0].get("heats").unwrap().as_int(), Some(20));
    }

    #[test]
    fn an_unplaced_account_has_no_percentile_and_a_fault_is_not_counted() {
        let mut l = Ledger::default();
        heat(&mut l, 1, 0, &[20, 7, 2]);
        l.seated(
            2,
            Seating {
                game: G,
                buy_in: 10,
                who: vec![Some(A)],
            },
        );
        l.dropped(2);
        l.settled(2, 0, &[1], &[0], &[10]);
        let you = l.you(A, 0, &l.strips(0));
        let game = &you.get("games").unwrap().as_arr().unwrap()[0];
        assert_eq!(game.get("heats").unwrap().as_int(), Some(1));
        assert_eq!(game.get("ahead"), Some(&Json::Null));
    }

    #[test]
    fn the_streak_runs_to_today_or_yesterday() {
        let mut l = Ledger::default();
        for (t, d) in [3u64, 4, 5].iter().enumerate() {
            heat(&mut l, t as u64, *d, &[20, 7, 2]);
        }
        let s = l.strips(0);
        assert_eq!(l.you(A, 5, &s).get("streak").unwrap().as_int(), Some(3));
        assert_eq!(l.you(A, 6, &s).get("streak").unwrap().as_int(), Some(3));
        assert_eq!(l.you(A, 7, &s).get("streak").unwrap().as_int(), Some(0));
    }

    #[test]
    fn the_circle_is_ranked_by_the_weeks_points_and_holds_the_account() {
        let mut l = Ledger::default();
        heat(&mut l, 1, 0, &[20, 7, 2]);
        let circle = l.circle(B, 0);
        let rows = circle.as_arr().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get("points").unwrap().as_int(), Some(8));
        assert_eq!(rows[1].get("rank").unwrap().as_int(), Some(2));
        // An account that has not played this week is still in its own circle, last.
        let c = AccountId([3; 32]);
        assert_eq!(l.circle(c, 0).as_arr().unwrap().len(), 3);
    }

    /// `SOCIAL.md` 4, the pair rule: in the percentile, MINE won counts only the share won from
    /// seats met in fewer than 5 heats this season. B loses everything to A on purpose, twenty
    /// heats running; a third account C plays honestly elsewhere.
    #[test]
    fn a_partner_losing_on_purpose_stops_counting_at_the_fifth_heat_together() {
        let c = AccountId([3; 32]);
        let mut l = Ledger::default();
        for t in 0..u64::from(PLACED_AFTER) {
            // A takes B's buy-in; the house seat breaks even.
            heat(&mut l, t, 0, &[20, 0, 10]);
            l.seated(
                1000 + t,
                Seating {
                    game: G,
                    buy_in: 10,
                    who: vec![Some(c), None],
                },
            );
            l.settled(1000 + t, 0, &[2, 1], &[0, 0], &[13, 7]);
        }
        // What A was paid stays what it was paid.
        assert_eq!(l.rows[&(A, 0, G)].net(), 200);
        // In the percentile only the first four heats with B count: 40, under C's honest 60.
        let s = l.strips(0);
        assert_eq!(s[&(G, 10)].placed, vec![(60, c), (40, A), (-200, B)]);
        let you = l.you(A, 0, &s);
        let game = &you.get("games").unwrap().as_arr().unwrap()[0];
        assert_eq!(game.get("ahead").unwrap().as_int(), Some(50));
        assert_eq!(game.get("net").unwrap().as_str(), Some("200"));
    }
}
