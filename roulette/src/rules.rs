//! The rules as plain functions over plain data: the options, a chip on a spot, and the split of a
//! winning spot. Nothing here knows about phases, cues or seats' views; game.rs builds the
//! GameModule on it.
use crate::board::{covers, spot_by_id};
use mine_core::{Json, Refusal, Seat};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Share {
    /// A shared spot pays what its largest bet would have won, divided by stake.
    Split,
    /// Every bet is paid in full: the control the simulation measures the rule against.
    None,
}

impl Share {
    pub fn as_str(self) -> &'static str {
        match self {
            Share::Split => "split",
            Share::None => "none",
        }
    }

    pub fn parse(s: &str) -> Option<Share> {
        match s {
            "split" => Some(Share::Split),
            "none" => Some(Share::None),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouletteOptions {
    /// Spins in a heat. All are always played.
    pub spins: i64,
    /// Each spin's score multiplier, one entry per spin.
    pub mult: Vec<i64>,
    /// Points dealt to every seat when a spin opens, in whole chips. Unspent chips are gone at the close.
    pub allowance: i64,
    /// What one chip is worth. One action places one chip.
    pub chip: i64,
    /// The most one seat may put on one spot in one spin.
    pub cap: i64,
    pub share: Share,
    pub bet_ms: i64,
    pub spin_ms: i64,
    pub pay_ms: i64,
}

const KEYS: [&str; 9] = [
    "spins",
    "mult",
    "allowance",
    "chip",
    "cap",
    "share",
    "betMs",
    "spinMs",
    "payMs",
];
const DEFAULT_SPINS: i64 = 6;
const DEFAULT_MULT: [i64; 6] = [1, 1, 2, 2, 3, 3];

fn default_of(key: &str) -> i64 {
    match key {
        "spins" => DEFAULT_SPINS,
        "allowance" => 500,
        "chip" => 100,
        "cap" => 300,
        "betMs" => 9000,
        "spinMs" => 3200,
        "payMs" => 1800,
        _ => 0,
    }
}

// The TypeScript reads `o[key] ?? DEFAULTS[key]`: null counts as left out.
fn given<'a>(o: &'a Json, key: &str) -> Option<&'a Json> {
    o.get(key).filter(|v| !v.is_null())
}

fn whole(o: &Json, key: &str, min: i64, max: i64) -> Result<i64, String> {
    let v = match given(o, key) {
        None => Some(default_of(key)),
        Some(v) => v.as_int(),
    };
    match v {
        Some(v) if v >= min && v <= max => Ok(v),
        _ => Err(format!("{key} must be a whole number from {min} to {max}")),
    }
}

/// Check a heat's options and fill in the defaults. Given its own result it returns the same thing.
pub fn configure(options: &Json) -> Result<RouletteOptions, String> {
    let Some(map) = options.as_obj() else {
        return Err("options is an object".into());
    };
    if let Some(key) = map.keys().find(|k| !KEYS.contains(&k.as_str())) {
        return Err(format!("unknown option {key}"));
    }
    let spins_given = options.get("spins");
    let mult: Option<Vec<Json>> = match given(options, "mult") {
        Some(m) => m.as_arr().map(<[Json]>::to_vec),
        None if spins_given.is_none() || spins_given == Some(&Json::Int(DEFAULT_SPINS)) => {
            Some(DEFAULT_MULT.iter().map(|&m| Json::Int(m)).collect())
        }
        None => None,
    };
    let mult = match mult {
        Some(m) if !m.is_empty() && m.len() <= 24 => m,
        _ => return Err("mult needs one multiplier per spin, 1 to 24 of them".into()),
    };
    let Some(mult) = mult
        .iter()
        .map(|m| m.as_int().filter(|m| (1..=100).contains(m)))
        .collect::<Option<Vec<i64>>>()
    else {
        return Err("each multiplier is a whole number from 1 to 100".into());
    };
    let spins = if spins_given.is_none() {
        mult.len() as i64
    } else {
        whole(options, "spins", 1, 24)?
    };
    if spins != mult.len() as i64 {
        return Err("mult needs one multiplier per spin".into());
    }
    let chip = whole(options, "chip", 1, 1_000_000)?;
    let allowance = whole(options, "allowance", chip, 1_000_000_000)?;
    if allowance % chip != 0 {
        return Err("allowance must be a whole number of chips".into());
    }
    // Left out, the cap is 60% of the hand, in whole chips.
    let cap = if options.get("cap").is_none() {
        chip.max(allowance * 6 / (10 * chip) * chip)
    } else {
        whole(options, "cap", chip, allowance)?
    };
    if cap % chip != 0 {
        return Err("cap must be a whole number of chips".into());
    }
    let bet_ms = whole(options, "betMs", 100, 120_000)?;
    let share = match given(options, "share") {
        None => Share::Split,
        Some(Json::Str(s)) if Share::parse(s).is_some() => Share::parse(s).expect("checked"),
        Some(_) => return Err("share is \"split\" or \"none\"".into()),
    };
    Ok(RouletteOptions {
        spins,
        mult,
        allowance,
        chip,
        cap,
        share,
        bet_ms,
        spin_ms: whole(options, "spinMs", 0, 60_000)?,
        pay_ms: whole(options, "payMs", 0, 60_000)?,
    })
}

impl RouletteOptions {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("spins", Json::Int(self.spins)),
            ("mult", Json::arr(self.mult.iter().copied())),
            ("allowance", Json::Int(self.allowance)),
            ("chip", Json::Int(self.chip)),
            ("cap", Json::Int(self.cap)),
            ("share", Json::from(self.share.as_str())),
            ("betMs", Json::Int(self.bet_ms)),
            ("spinMs", Json::Int(self.spin_ms)),
            ("payMs", Json::Int(self.pay_ms)),
        ])
    }
}

/// One seat's chips on one spot in the current spin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeltRow {
    pub seat: Seat,
    pub spot: String,
    /// Points on the spot, in whole chips.
    pub amount: i64,
    /// Placed for an idle seat at the close.
    pub auto: bool,
}

impl FeltRow {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("seat", Json::from(self.seat)),
            ("spot", Json::from(&self.spot)),
            ("amount", Json::Int(self.amount)),
            ("auto", Json::Bool(self.auto)),
        ])
    }

    pub fn from_json(j: &Json) -> Option<FeltRow> {
        Some(FeltRow {
            seat: usize::try_from(j.get("seat")?.as_int()?).ok()?,
            spot: j.get("spot")?.as_str()?.to_string(),
            amount: j.get("amount")?.as_int()?,
            auto: j.get("auto")?.as_bool()?,
        })
    }
}

/// One row of a spin's result: what a bet got back, before the multiplier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReturnRow {
    pub seat: Seat,
    pub spot: String,
    pub amount: i64,
    pub back: i64,
    /// How many seats were on the spot.
    pub sharers: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpinResult {
    pub round: i64,
    pub pocket: i64,
    pub multiplier: i64,
    pub rows: Vec<ReturnRow>,
    /// Each seat's points from this spin, multiplier applied.
    pub gains: Vec<i64>,
}

impl SpinResult {
    pub fn to_json(&self) -> Json {
        let rows = self.rows.iter().map(|r| {
            Json::obj([
                ("seat", Json::from(r.seat)),
                ("spot", Json::from(&r.spot)),
                ("amount", Json::Int(r.amount)),
                ("back", Json::Int(r.back)),
                ("sharers", Json::from(r.sharers)),
            ])
        });
        Json::obj([
            ("round", Json::Int(self.round)),
            ("pocket", Json::Int(self.pocket)),
            ("multiplier", Json::Int(self.multiplier)),
            ("rows", Json::Arr(rows.collect())),
            ("gains", Json::arr(self.gains.iter().copied())),
        ])
    }

    pub fn from_json(j: &Json) -> Option<SpinResult> {
        let rows = j
            .get("rows")?
            .as_arr()?
            .iter()
            .map(|r| {
                Some(ReturnRow {
                    seat: usize::try_from(r.get("seat")?.as_int()?).ok()?,
                    spot: r.get("spot")?.as_str()?.to_string(),
                    amount: r.get("amount")?.as_int()?,
                    back: r.get("back")?.as_int()?,
                    sharers: usize::try_from(r.get("sharers")?.as_int()?).ok()?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(SpinResult {
            round: j.get("round")?.as_int()?,
            pocket: j.get("pocket")?.as_int()?,
            multiplier: j.get("multiplier")?.as_int()?,
            rows,
            gains: ints(j.get("gains")?)?,
        })
    }
}

pub(crate) fn ints(j: &Json) -> Option<Vec<i64>> {
    j.as_arr()?.iter().map(Json::as_int).collect()
}

pub struct Placed {
    pub felt: Vec<FeltRow>,
    pub hand: i64,
}

/// Why `seat` cannot put a chip on `spot`, or None when it can.
pub fn blocked(
    o: &RouletteOptions,
    felt: &[FeltRow],
    hand: i64,
    seat: Seat,
    spot: &str,
) -> Option<String> {
    if hand < o.chip {
        return Some("your hand is empty".into());
    }
    let mine = felt
        .iter()
        .find(|r| r.seat == seat && r.spot == spot)
        .map_or(0, |r| r.amount);
    if mine + o.chip > o.cap {
        return Some(format!("max {} chips on a spot", o.cap / o.chip));
    }
    None
}

/// Put one chip from a hand of `hand` on a spot.
pub fn place(
    o: &RouletteOptions,
    felt: &[FeltRow],
    hand: i64,
    seat: Seat,
    spot: &str,
    auto: bool,
) -> Result<Placed, Refusal> {
    if spot_by_id(spot).is_none() {
        return Err(Refusal::new("no such spot"));
    }
    if let Some(why) = blocked(o, felt, hand, seat, spot) {
        return Err(Refusal::new(why));
    }
    let i = felt.iter().position(|r| r.seat == seat && r.spot == spot);
    let mine = i.map(|i| &felt[i]);
    let row = FeltRow {
        seat,
        spot: spot.to_string(),
        amount: mine.map_or(0, |r| r.amount) + o.chip,
        auto: auto && mine.is_none(),
    };
    let mut next = felt.to_vec();
    match i {
        Some(i) => next[i] = row,
        None => next.push(row),
    }
    Ok(Placed {
        felt: next,
        hand: hand - o.chip,
    })
}

/// What `amount` points on a spot return when it wins, given every bet on it (`amount` among
/// them). The spot pays what its largest bet would have returned alone, and each bet takes a part
/// in proportion to its chips, rounded down. What the division leaves over is paid to nobody.
pub fn share_of(share: Share, pays: i64, amount: i64, on: &[i64]) -> i64 {
    if share == Share::None {
        return amount + amount * pays;
    }
    let max = on.iter().copied().fold(0, i64::max);
    let sum: i64 = on.iter().sum();
    if sum == 0 {
        0
    } else {
        ((max + max * pays) * amount).div_euclid(sum)
    }
}

/// Share a spot, split the win.
pub fn settle(
    o: &RouletteOptions,
    felt: &[FeltRow],
    pocket: i64,
    seats: usize,
    round: i64,
) -> SpinResult {
    let multiplier = o.mult.get(round as usize).copied().unwrap_or(1);
    // Spots in the order they were first bet on, as the TypeScript Map keeps them.
    let mut by_spot: Vec<(&str, Vec<&FeltRow>)> = Vec::new();
    for row in felt {
        match by_spot.iter_mut().find(|(id, _)| *id == row.spot) {
            Some((_, on)) => on.push(row),
            None => by_spot.push((&row.spot, vec![row])),
        }
    }
    let mut rows = Vec::new();
    let mut gains = vec![0; seats];
    for (id, on) in by_spot {
        let pays = spot_by_id(id).map_or(0, |s| s.pays);
        let won = covers(id, pocket);
        let amounts: Vec<i64> = on.iter().map(|r| r.amount).collect();
        for r in &on {
            let back = if won {
                share_of(o.share, pays, r.amount, &amounts)
            } else {
                0
            };
            rows.push(ReturnRow {
                seat: r.seat,
                spot: id.to_string(),
                amount: r.amount,
                back,
                sharers: on.len(),
            });
            gains[r.seat] += back * multiplier;
        }
    }
    SpinResult {
        round,
        pocket,
        multiplier,
        rows,
        gains,
    }
}
