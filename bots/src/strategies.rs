//! Roulette's strategy presets. One decide function reads a small set of parameters, and each
//! preset is a row of them. Every preset spends the whole hand every spin.
use crate::bots::{BotTiming, BOT_TIMING};
use crate::next_f64;
use mine_core::{Action, Json, Rng, View};
use std::collections::BTreeMap;

/// A strategy document: a named preset with parameters laid over it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StrategyDoc {
    pub game: String,
    pub preset: String,
    pub params: BTreeMap<String, Json>,
}

impl StrategyDoc {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("v", Json::Int(1)),
            ("game", Json::from(&self.game)),
            ("preset", Json::from(&self.preset)),
            ("params", Json::Obj(self.params.clone())),
        ])
    }

    pub fn from_json(j: &Json) -> Result<StrategyDoc, String> {
        if j.get("v") != Some(&Json::Int(1)) {
            return Err("a strategy has v: 1".into());
        }
        let game = j
            .get("game")
            .and_then(Json::as_str)
            .ok_or("a strategy names a game")?;
        let preset = j
            .get("preset")
            .and_then(Json::as_str)
            .ok_or("a strategy names a preset")?;
        let params = match j.get("params") {
            None => BTreeMap::new(),
            Some(Json::Obj(o)) => o.clone(),
            Some(_) => return Err("params is an object".into()),
        };
        Ok(StrategyDoc {
            game: game.to_string(),
            preset: preset.to_string(),
            params,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kinds {
    Even,
    Long,
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    Random,
    Open,
    Leader,
    /// Copies the nearest seat behind it while it holds a paid place, and plays `Open` otherwise.
    Cover,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timing {
    Early,
    Mid,
    Late,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StrategyParams {
    /// Which spots it plays: the even-money six, the dozens, or all of them.
    pub kinds: Kinds,
    /// `Random` ignores the table. `Open` takes the spots with the fewest other seats. `Leader`
    /// copies the score leader. `Cover` copies the nearest seat behind it while it holds a paid
    /// place, and plays `Open` otherwise.
    pub seek: Seek,
    pub timing: Timing,
    /// How many spots to split the hand over. 0 is as few as the cap allows.
    pub spread: i64,
    /// A spot always taken first, or "" for none.
    pub first: String,
    /// The kinds to play instead when outside the paid places. None is the same kinds.
    pub behind: Option<Kinds>,
}

fn doc(preset: &str, changes: &[(&str, Json)]) -> StrategyDoc {
    let mut params: BTreeMap<String, Json> = [
        ("kinds", Json::from("even")),
        ("seek", Json::from("random")),
        ("timing", Json::from("early")),
        ("spread", Json::Int(0)),
        ("first", Json::from("")),
        ("behind", Json::from("same")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    for (k, v) in changes {
        params.insert(k.to_string(), v.clone());
    }
    StrategyDoc {
        game: "roulette".into(),
        preset: preset.into(),
        params,
    }
}

pub fn presets() -> Vec<StrategyDoc> {
    let s = Json::from;
    let open = |kinds: &'static str, timing: &'static str| {
        [
            ("kinds", Json::from(kinds)),
            ("seek", Json::from("open")),
            ("timing", Json::from(timing)),
        ]
    };
    vec![
        // The dull ones a player tries first.
        doc("day", &[("first", s("day"))]),
        doc("even-money", &[]),
        doc("long-shot", &[("kinds", s("long"))]),
        doc("spread", &[("spread", Json::Int(5))]),
        // The ones that read the other seats.
        doc("safe-ground", &open("even", "mid")),
        doc("open-ground", &open("long", "mid")),
        doc("any-ground", &open("any", "mid")),
        doc("late-safe", &open("even", "late")),
        doc("late-ground", &open("long", "late")),
        doc("shadow", &[("seek", s("leader")), ("timing", s("late"))]),
        doc(
            "chaser",
            &[
                ("seek", s("open")),
                ("timing", s("mid")),
                ("behind", s("long")),
            ],
        ),
        doc(
            "cover",
            &[
                ("kinds", s("any")),
                ("seek", s("cover")),
                ("timing", s("late")),
            ],
        ),
    ]
}

pub fn preset(name: &str) -> Option<StrategyDoc> {
    presets().into_iter().find(|p| p.preset == name)
}

/// The house bots, one seat each: the table best response settles on from two different starts.
/// Three seats on the six spots that pay double, two on the three that pay triple, two that go
/// wherever the fewest seats are, and one that spreads.
pub fn house_mix() -> Vec<StrategyDoc> {
    [
        "any-ground",
        "any-ground",
        "even-money",
        "even-money",
        "even-money",
        "long-shot",
        "long-shot",
        "spread",
    ]
    .iter()
    .filter_map(|n| preset(n))
    .collect()
}

/// How the house bots are timed: every bot looks from the first moment and keeps looking.
pub fn house_timing() -> BotTiming {
    BotTiming {
        first_from: 0.03,
        first_to: 0.05,
        ..BOT_TIMING
    }
}

/// Check a document against the game and lay its parameters over its preset's.
pub fn parse_strategy(d: &StrategyDoc) -> Result<StrategyDoc, String> {
    if d.game != "roulette" {
        return Err(format!("this strategy is for {}, not roulette", d.game));
    }
    let Some(base) = preset(&d.preset) else {
        return Err(format!("roulette has no preset \"{}\"", d.preset));
    };
    let mut params = base.params;
    for (k, v) in &d.params {
        if !matches!(v, Json::Str(_) | Json::Int(_) | Json::Bool(_)) {
            return Err(format!(
                "param {k} must be a number, a string or true/false"
            ));
        }
        params.insert(k.clone(), v.clone());
    }
    Ok(StrategyDoc {
        game: d.game.clone(),
        preset: d.preset.clone(),
        params,
    })
}

fn kinds(v: &str) -> Option<Kinds> {
    match v {
        "even" => Some(Kinds::Even),
        "long" => Some(Kinds::Long),
        "any" => Some(Kinds::Any),
        _ => None,
    }
}

fn read(d: &StrategyDoc) -> Result<StrategyParams, String> {
    let one = |key: &str| {
        d.params
            .get(key)
            .and_then(Json::as_str)
            .ok_or(format!("{key} is not one of its values"))
    };
    let spread = d
        .params
        .get("spread")
        .and_then(Json::as_int)
        .filter(|s| (0..=12).contains(s))
        .ok_or("spread is a whole number from 0 to 12")?;
    Ok(StrategyParams {
        kinds: kinds(one("kinds")?).ok_or("kinds is one of even, long, any")?,
        seek: match one("seek")? {
            "random" => Seek::Random,
            "open" => Seek::Open,
            "leader" => Seek::Leader,
            "cover" => Seek::Cover,
            _ => return Err("seek is one of random, open, leader, cover".into()),
        },
        timing: match one("timing")? {
            "early" => Timing::Early,
            "mid" => Timing::Mid,
            "late" => Timing::Late,
            _ => return Err("timing is one of early, mid, late".into()),
        },
        spread,
        first: one("first")?.to_string(),
        behind: match one("behind")? {
            "same" => None,
            other => Some(kinds(other).ok_or("behind is one of same, even, long, any")?),
        },
    })
}

// A bot looks again within about 720 ms and then sends a chip about every 200 ms, at worst every
// 300, and nothing in the last 120 ms. A look this close to the end is the last with room for five.
const LAST_LOOK_MS: i64 = 2100;
/// A leader's bets have usually shown by now.
const SHADOW_FROM_MS: i64 = 2500;

struct Row {
    seat: usize,
    spot: String,
    amount: i64,
}

/// What the strategy reads of the table.
struct Table {
    round: i64,
    hand: i64,
    chip: i64,
    cap: i64,
    /// Each spot's id and whether it pays even money.
    spots: Vec<(String, bool)>,
    felt: Vec<Row>,
}

fn table(t: &Json) -> Option<Table> {
    let int = |key: &str| t.get(key).and_then(Json::as_int);
    let spots = t.get("spots")?.as_arr()?.iter().map(|s| {
        Some((
            s.get("id")?.as_str()?.to_string(),
            s.get("kind")?.as_str()? == "even",
        ))
    });
    let felt = t.get("felt")?.as_arr()?.iter().map(|r| {
        Some(Row {
            seat: r.get("seat")?.as_int()? as usize,
            spot: r.get("spot")?.as_str()?.to_string(),
            amount: r.get("amount")?.as_int()?,
        })
    });
    Some(Table {
        round: int("round")?,
        hand: int("hand")?,
        chip: int("chip")?,
        cap: int("cap")?,
        spots: spots.collect::<Option<_>>()?,
        felt: felt.collect::<Option<_>>()?,
    })
}

/// The whole hand over these spots in order, a chip an action: equal parts over `parts` of them,
/// the remainder on the first with room.
fn fill(t: &Table, me: usize, order: &[String], spread: i64) -> Vec<Action> {
    if t.chip <= 0 || t.cap <= 0 {
        return Vec::new();
    }
    let room = |id: &str| {
        (t.cap
            - t.felt
                .iter()
                .find(|r| r.seat == me && r.spot == id)
                .map_or(0, |r| r.amount))
        .div_euclid(t.chip)
    };
    let open: Vec<&String> = order.iter().filter(|id| room(id) >= 1).collect();
    let chips = t.hand.div_euclid(t.chip);
    let ceil = (t.hand + t.cap - 1).div_euclid(t.cap);
    let parts = spread.max(ceil).min(chips).min(open.len() as i64).max(1);
    let each = chips / parts;
    let mut bets: Vec<(&String, i64)> = Vec::new();
    let mut left = chips;
    for id in open.iter().take(parts as usize) {
        let n = each.min(room(id)).min(left);
        bets.push((id, n));
        left -= n;
    }
    for id in &open {
        if left <= 0 {
            break;
        }
        let had = bets.iter().position(|(b, _)| b == id);
        let more = left.min(room(id) - had.map_or(0, |i| bets[i].1));
        if more <= 0 {
            continue;
        }
        match had {
            Some(i) => bets[i].1 += more,
            None => bets.push((id, more)),
        }
        left -= more;
    }
    bets.into_iter()
        .flat_map(|(spot, n)| (0..n.max(0)).map(move |_| Action::new(spot)))
        .collect()
}

/// One seat's strategy. It keeps the jitter it drew for the spin, so it is made once per seat per heat.
#[derive(Clone, Debug)]
pub struct Strategy {
    p: StrategyParams,
    round: i64,
    jitter: f64,
}

impl Strategy {
    pub fn new(doc: &StrategyDoc) -> Result<Strategy, String> {
        Ok(Strategy {
            p: read(&parse_strategy(doc)?)?,
            round: -1,
            jitter: 0.0,
        })
    }

    fn ready(&self, view: &View) -> bool {
        match self.p.timing {
            Timing::Early => view.ms_in as f64 >= 300.0 + self.jitter * 1700.0,
            // After the early seats have shown, and with every chip down before a late window opens.
            Timing::Mid => view.ms_in as f64 >= 3000.0 + self.jitter * 1500.0,
            Timing::Late => view.ms_left <= LAST_LOOK_MS,
        }
    }

    /// The actions to send now for this view. `rng` is the strategy's own randomness, never the game's.
    pub fn decide(&mut self, view: &View, rng: &mut Rng) -> Vec<Action> {
        let (Some(me), Some(t)) = (view.me, table(&view.table)) else {
            return Vec::new();
        };
        if t.hand < t.chip || view.legal.is_empty() {
            return Vec::new();
        }
        if t.round != self.round {
            self.round = t.round;
            self.jitter = next_f64(rng);
        }
        let p = &self.p;
        let rank = view.seats.get(me).map_or(1, |s| s.rank);
        let behind = p.behind.is_some() && rank > view.paid;
        let kinds = if behind {
            p.behind.unwrap_or(p.kinds)
        } else {
            p.kinds
        };
        let reads = p.seek != Seek::Random;
        // Fewest other seats first, then fewest chips. `tie` settles the rest, so two bots reading
        // the same table part ways.
        let mut ranked: Vec<(&String, f64, f64)> = t
            .spots
            .iter()
            .filter(|(_, even)| kinds == Kinds::Any || (kinds == Kinds::Even) == *even)
            .map(|(id, _)| {
                let others: Vec<&Row> = t
                    .felt
                    .iter()
                    .filter(|r| &r.spot == id && r.seat != me)
                    .collect();
                let load = if reads {
                    others.len() as f64 * 1e6 + others.iter().map(|r| r.amount as f64).sum::<f64>()
                } else {
                    0.0
                };
                (id, load, next_f64(rng))
            })
            .collect();
        ranked.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)));
        let ranked: Vec<String> = ranked.into_iter().map(|(id, _, _)| id.clone()).collect();

        let covering = p.seek == Seek::Cover
            && rank <= view.paid
            && view.seats.iter().any(|s| s.score > 0);
        if p.seek == Seek::Leader || covering {
            let mut rivals: Vec<_> = view
                .seats
                .iter()
                .filter(|s| s.seat != me && (!covering || s.rank > rank))
                .collect();
            rivals.sort_by(|a, b| a.rank.cmp(&b.rank).then(a.seat.cmp(&b.seat)));
            let mut theirs: Vec<&Row> = t
                .felt
                .iter()
                .filter(|r| Some(r.seat) == rivals.first().map(|s| s.seat))
                .collect();
            theirs.sort_by_key(|r| std::cmp::Reverse(r.amount));
            let theirs: Vec<String> = theirs.into_iter().map(|r| r.spot.clone()).collect();
            let last = view.ms_left <= LAST_LOOK_MS;
            // A cover waits for the last look, when the seat it copies can no longer move away.
            let wait = if covering || theirs.is_empty() {
                !last
            } else {
                view.ms_in < SHADOW_FROM_MS
            };
            if wait {
                return Vec::new();
            }
            let rest: Vec<String> = ranked
                .into_iter()
                .filter(|id| !theirs.contains(id))
                .collect();
            return fill(&t, me, &[theirs, rest].concat(), p.spread);
        }
        if !self.ready(view) {
            return Vec::new();
        }
        let order = if !p.first.is_empty() && ranked.contains(&p.first) {
            std::iter::once(p.first.clone())
                .chain(ranked.into_iter().filter(|id| id != &p.first))
                .collect()
        } else {
            ranked
        };
        fill(&t, me, &order, p.spread)
    }
}
