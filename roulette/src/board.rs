//! The wheel and the twelve spots. An American wheel of 38 pockets: 1 to 36, 0 and 00 (pocket 37).
//! The classic wheel's two colours are day and night here, and the two zeros are dawn.
use mine_core::Json;

pub const POCKETS: u64 = 38;
pub const DOUBLE_ZERO: i64 = 37;

const DAY: [i64; 18] = [
    1, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotKind {
    Even,
    Dozen,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub id: &'static str,
    pub kind: SpotKind,
    pub label: &'static str,
    /// The payout to one: 1 on an even-money spot, 2 on a dozen or a column.
    pub pays: i64,
}

impl Spot {
    pub fn to_json(&self) -> Json {
        let kind = match self.kind {
            SpotKind::Even => "even",
            SpotKind::Dozen => "dozen",
            SpotKind::Column => "column",
        };
        Json::obj([
            ("id", Json::from(self.id)),
            ("kind", Json::from(kind)),
            ("label", Json::from(self.label)),
            ("pays", Json::Int(self.pays)),
        ])
    }
}

const fn spot(id: &'static str, kind: SpotKind, label: &'static str) -> Spot {
    Spot {
        id,
        kind,
        label,
        pays: if matches!(kind, SpotKind::Even) { 1 } else { 2 },
    }
}

pub const SPOTS: [Spot; 12] = [
    spot("day", SpotKind::Even, "DAY"),
    spot("night", SpotKind::Even, "NIGHT"),
    spot("even", SpotKind::Even, "EVEN"),
    spot("odd", SpotKind::Even, "ODD"),
    spot("low", SpotKind::Even, "1-18"),
    spot("high", SpotKind::Even, "19-36"),
    spot("dozen-1", SpotKind::Dozen, "1-12"),
    spot("dozen-2", SpotKind::Dozen, "13-24"),
    spot("dozen-3", SpotKind::Dozen, "25-36"),
    spot("column-1", SpotKind::Column, "ROW 1"),
    spot("column-2", SpotKind::Column, "ROW 2"),
    spot("column-3", SpotKind::Column, "ROW 3"),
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

/// The pocket as the table calls it: "17 NIGHT", "00 DAWN".
pub fn pocket_name(p: i64) -> String {
    format!("{} {}", pocket_label(p), pocket_tone(p).to_uppercase())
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
        "column-1" => n && p % 3 == 1,
        "column-2" => n && p % 3 == 2,
        "column-3" => n && p % 3 == 0,
        _ => false,
    }
}
