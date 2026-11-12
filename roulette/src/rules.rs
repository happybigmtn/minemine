//! The rules as plain functions over plain data: the options, a bet, and the split of a winning spot.
use crate::board::{covers, spot_by_id};
use mine_core::{Json, Refusal, Seat};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Share {
    /// A shared spot pays what its largest bet would have won, divided by stake.
    Split,
    /// Every bet is paid in full: the control the simulation measures the rule against.
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouletteOptions {
    /// Spins in a heat. All are always played.
    pub spins: i64,
    /// Each spin's score multiplier, one entry per spin.
    pub mult: Vec<i64>,
    /// Chips dealt to every seat when a spin opens. Unspent chips are gone at the close.
    pub allowance: i64,
    /// The bet unit.
    pub chip: i64,
    /// The most one seat may put on one spot in one spin.
    pub cap: i64,
    /// A bet that joins a taken spot in the last `tax_ms` of the window loses `tax_bps` of itself.
    pub tax_ms: i64,
    pub tax_bps: i64,
    pub share: Share,
    pub bet_ms: i64,
    pub spin_ms: i64,
    pub pay_ms: i64,
}

const KEYS: [&str; 11] = [
    "spins",
    "mult",
    "allowance",
    "chip",
    "cap",
    "taxMs",
    "taxBps",
    "share",
    "betMs",
    "spinMs",
    "payMs",
];
const DEFAULT_MULT: [i64; 6] = [1, 1, 2, 2, 3, 3];

fn default_of(key: &str) -> i64 {
    match key {
        "spins" => 6,
        "allowance" => 1000,
        "chip" => 200,
        "cap" => 600,
        "taxMs" => 3000,
        "taxBps" => 2500,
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
        None if spins_given.is_none() || spins_given == Some(&Json::Int(6)) => {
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
        Some(Json::Str(s)) if s == "split" => Share::Split,
        Some(Json::Str(s)) if s == "none" => Share::None,
        Some(_) => return Err("share is \"split\" or \"none\"".into()),
    };
    Ok(RouletteOptions {
        spins,
        mult,
        allowance,
        chip,
        cap,
        tax_ms: if options.get("taxMs").is_none() {
            3000.min(bet_ms)
        } else {
            whole(options, "taxMs", 0, bet_ms)?
        },
        tax_bps: whole(options, "taxBps", 0, 10_000)?,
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
            ("taxMs", Json::Int(self.tax_ms)),
            ("taxBps", Json::Int(self.tax_bps)),
            ("share", Json::from(self.share.as_str())),
            ("betMs", Json::Int(self.bet_ms)),
            ("spinMs", Json::Int(self.spin_ms)),
            ("payMs", Json::Int(self.pay_ms)),
        ])
    }
}

impl Share {
    pub fn as_str(self) -> &'static str {
        match self {
            Share::Split => "split",
            Share::None => "none",
        }
    }
}

/// One seat's chips on one spot in the current spin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeltRow {
    pub seat: Seat,
    pub spot: String,
    /// Chips that count on the spot: what was bet less any late tax.
    pub amount: i64,
    /// Chips taken from the hand. The cap counts these.
    pub spent: i64,
    /// Placed for an idle seat at the close.
    pub auto: bool,
}

impl FeltRow {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("seat", Json::from(self.seat)),
            ("spot", Json::from(&self.spot)),
            ("amount", Json::Int(self.amount)),
            ("spent", Json::Int(self.spent)),
            ("auto", Json::Bool(self.auto)),
        ])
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
}

pub struct Placed {
    pub felt: Vec<FeltRow>,
    pub hand: i64,
    pub tax: i64,
}

/// Put `amount` chips from a hand of `hand` on a spot. `late` is true inside the tax window; an
/// automatic bet is never late.
#[allow(clippy::too_many_arguments)]
pub fn place(
    o: &RouletteOptions,
    felt: &[FeltRow],
    hand: i64,
    seat: Seat,
    spot: &str,
    amount: i64,
    late: bool,
    auto: bool,
) -> Result<Placed, Refusal> {
    if spot_by_id(spot).is_none() {
        return Err(Refusal::new("no such spot"));
    }
    if amount <= 0 || amount % o.chip != 0 {
        return Err(Refusal::new(format!("bets are whole chips of {}", o.chip)));
    }
    if amount > hand {
        return Err(Refusal::new("not enough chips"));
    }
    let i = felt.iter().position(|r| r.seat == seat && r.spot == spot);
    let mine = i.map(|i| &felt[i]);
    let (had, spent) = mine.map_or((0, 0), |r| (r.amount, r.spent));
    if spent + amount > o.cap {
        return Err(Refusal::new(format!("max {} on a spot", o.cap)));
    }
    let taken = felt
        .iter()
        .any(|r| r.spot == spot && r.seat != seat && r.amount > 0);
    let tax = if late && taken {
        amount * o.tax_bps / 10_000
    } else {
        0
    };
    let row = FeltRow {
        seat,
        spot: spot.to_string(),
        amount: had + amount - tax,
        spent: spent + amount,
        auto: auto && mine.is_none(),
    };
    let mut next = felt.to_vec();
    match i {
        Some(i) => next[i] = row,
        None => next.push(row),
    }
    Ok(Placed {
        felt: next,
        hand: hand - amount,
        tax,
    })
}

/// Share a spot, split the win. A winning spot pays what its largest bet would have returned
/// alone, and each bet takes a part in proportion to its chips, rounded down. What the division
/// leaves over is paid to nobody.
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
        let max = on.iter().map(|r| r.amount).max().unwrap_or(0).max(0);
        let sum: i64 = on.iter().map(|r| r.amount).sum();
        let pool = max + max * pays;
        for r in &on {
            let back = if !won || sum == 0 {
                0
            } else if o.share == Share::Split {
                pool * r.amount / sum
            } else {
                r.amount + r.amount * pays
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
