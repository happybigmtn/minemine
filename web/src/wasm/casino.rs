//! The casino, exported to the page (`page::casino`; `docs/build/HOUSE-API.md`, "The page").
use super::{js, WebSession};
use crate::page::Page;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
impl WebSession {
    /// A signed casino book: `bets` is `[{"kind":…,"amount":"…"}]`.
    #[wasm_bindgen(js_name = houseBet)]
    pub fn house_bet(&mut self, game: u32, bets: &str, nonce: f64) -> Result<String, JsError> {
        js(self.0.house_bet(game, bets, nonce as u64))
    }

    /// A signed claim of the MINE this account's EDGE has accrued.
    #[wasm_bindgen(js_name = houseClaim)]
    pub fn house_claim(&mut self, nonce: f64) -> String {
        self.0.house_claim(nonce as u64)
    }

    /// The key of a casino leaf (`bank`, `edge`, `close`, `pending`, `queue`, `exposure`,
    /// `totals`, `recent`, `round`, `book`); `account` empty for this one.
    #[wasm_bindgen(js_name = casinoKey)]
    pub fn casino_key(&self, kind: &str, number: f64, account: &str) -> Result<String, JsError> {
        js(self.0.casino_key(kind, number as u64, account))
    }

    /// A gateway's `read` of a casino leaf, held against the verified root at its height.
    #[wasm_bindgen(js_name = readCasino)]
    pub fn read_casino(&mut self, kind: &str, number: f64, account: &str, reply: &str) -> String {
        self.0.read_casino(kind, number as u64, account, reply)
    }

    /// An account's EDGE settled to the last close from proven reads of the house, its EDGE leaf
    /// and the closes `edgeCloseDays` names.
    #[wasm_bindgen(js_name = edgeNow)]
    pub fn edge_now(&mut self, account: &str, bank: &str, edge: &str, closes: &str) -> String {
        self.0.edge_now(account, bank, edge, closes)
    }
}

/// The days whose closes an EDGE leaf (hex) needs to be settled, as a JSON list.
#[wasm_bindgen(js_name = edgeCloseDays)]
pub fn edge_close_days(edge_leaf: &str) -> Result<String, JsError> {
    js(Page::edge_close_days(edge_leaf))
}

/// A casino game's catalogue.
#[wasm_bindgen(js_name = casinoCatalogue)]
pub fn casino_catalogue(game: u32) -> String {
    Page::casino_catalogue(game)
}

/// Every casino game with its catalogue.
#[wasm_bindgen(js_name = casinoGames)]
pub fn casino_games() -> String {
    Page::casino_games()
}

/// A book's quote: stake, maximum profit and C.
#[wasm_bindgen(js_name = casinoQuote)]
pub fn casino_quote(game: u32, bets: &str) -> String {
    Page::casino_quote(game, bets)
}

/// What a book returns on a drawn outcome (hex).
#[wasm_bindgen(js_name = casinoSettle)]
pub fn casino_settle(game: u32, bets: &str, outcome: &str) -> String {
    Page::casino_settle(game, bets, outcome)
}

/// The largest stake each bet of a game would be accepted at, from the house's and the game's
/// exposure leaves (hex).
#[wasm_bindgen(js_name = casinoLargest)]
pub fn casino_largest(
    game: u32,
    bank: &str,
    exposure: &str,
    genesis_ms: f64,
    time_ms: f64,
) -> String {
    Page::casino_largest(game, bank, exposure, genesis_ms as u64, time_ms as u64)
}
