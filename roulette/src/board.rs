//! The wheel and the nine spots. An American wheel of 38 pockets: 1 to 36, 0 and 00 (pocket 37).
//! The classic wheel's two colours are day and night here, and the two zeros are dawn.
use mine_core::Json;

pub const POCKETS: u64 = 38;
pub const DOUBLE_ZERO: i64 = 37;

const DAY: [i64; 18] = [
    1, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36,
];

/// The pockets in the order they sit on the wheel.
pub const WHEEL: [i64; 38] = [
    0, 28, 9, 26, 30, 11, 7, 20, 32, 17, 5, 22, 34, 15, 3, 24, 36, 13, 1, 37, 27, 10, 25, 29, 12,
    8, 19, 31, 18, 6, 21, 33, 16, 4, 23, 35, 14, 2,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotKind {
    Even,
    Dozen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub id: &'static str,
    pub kind: SpotKind,
    pub label: &'static str,
    /// The payout to one: 1 on an even-money spot, 2 on a dozen.
    pub pays: i64,
    /// The one key that puts a chip on it.
    pub key: &'static str,
}

impl Spot {
    pub fn to_json(&self) -> Json {
        let kind = match self.kind {
            SpotKind::Even => "even",
            SpotKind::Dozen => "dozen",
        };
        Json::obj([
            ("id", Json::from(self.id)),
            ("kind", Json::from(kind)),
            ("label", Json::from(self.label)),
            ("pays", Json::Int(self.pays)),
            ("key", Json::from(self.key)),
        ])
    }
}

const fn spot(id: &'static str, kind: SpotKind, label: &'static str, key: &'static str) -> Spot {
    Spot {
        id,
        kind,
        label,
        pays: if matches!(kind, SpotKind::Even) { 1 } else { 2 },
        key,
    }
}

pub const SPOTS: [Spot; 9] = [
    spot("day", SpotKind::Even, "DAY", "d"),
    spot("night", SpotKind::Even, "NIGHT", "n"),
    spot("even", SpotKind::Even, "EVEN", "e"),
    spot("odd", SpotKind::Even, "ODD", "o"),
    spot("low", SpotKind::Even, "1-18", "l"),
    spot("high", SpotKind::Even, "19-36", "h"),
    spot("dozen-1", SpotKind::Dozen, "1-12", "f"),
    spot("dozen-2", SpotKind::Dozen, "13-24", "s"),
    spot("dozen-3", SpotKind::Dozen, "25-36", "t"),
];

fn numbered(p: i64) -> bool {
    (1..=36).contains(&p)
}

pub fn pocket_label(p: i64) -> String {
    if p == DOUBLE_ZERO {
        "00".to_string()
    } else {
        p.to_string()
    }
}

pub fn pocket_tone(p: i64) -> &'static str {
    if !numbered(p) {
        "dawn"
    } else if DAY.contains(&p) {
        "day"
    } else {
        "night"
    }
}

/// The pocket as the table calls it: "17 NIGHT". On a zero nobody scores, and the line says so.
pub fn pocket_name(p: i64) -> String {
    if numbered(p) {
        format!("{} {}", pocket_label(p), pocket_tone(p).to_uppercase())
    } else {
        format!("{} NOBODY SCORES", pocket_label(p))
    }
}

pub fn spot_by_id(id: &str) -> Option<&'static Spot> {
    SPOTS.iter().find(|s| s.id == id)
}

pub fn covers(id: &str, p: i64) -> bool {
    let n = numbered(p);
    match id {
        "day" => n && DAY.contains(&p),
        "night" => n && !DAY.contains(&p),
        "even" => n && p % 2 == 0,
        "odd" => n && p % 2 == 1,
        "low" => n && p <= 18,
        "high" => n && p >= 19,
        "dozen-1" => n && p <= 12,
        "dozen-2" => (13..=24).contains(&p),
        "dozen-3" => (25..=36).contains(&p),
        _ => false,
    }
}
