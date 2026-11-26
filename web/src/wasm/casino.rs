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

    /// A signed book joining this account's open hand `hand` (a decimal string): Ridge's bets
    /// placed between rolls of a hand in progress.
    #[wasm_bindgen(js_name = houseJoin)]
    pub fn house_join(
        &mut self,
        game: u32,
        hand: &str,
        bets: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        let hand: u64 = hand.parse().map_err(|_| JsError::new("hand"))?;
        js(self.0.house_join(game, hand, bets, nonce as u64))
    }

    /// A signed choice in an open casino round: Ridge's roll (0), take-down (64 + i), odds
    /// (128 + i) or PRESS (176 + i).
    #[wasm_bindgen(js_name = houseAct)]
    pub fn house_act(&mut self, round: f64, step: u32, action: u8) -> String {
        self.0.house_act(round as u64, step, action)
    }

    /// A signed claim of the MINE this account's EDGE has accrued.
    #[wasm_bindgen(js_name = houseClaim)]
    pub fn house_claim(&mut self, nonce: f64) -> String {
        self.0.house_claim(nonce as u64)
    }

    /// A signed gift of `amount` (a decimal string) to the Hearth.
    #[wasm_bindgen(js_name = hearthGive)]
    pub fn hearth_give(&mut self, amount: &str, nonce: f64) -> Result<String, JsError> {
        js(self.0.hearth_give(amount, nonce as u64))
    }

    /// A signed take from the Hearth.
    #[wasm_bindgen(js_name = hearthTake)]
    pub fn hearth_take(&mut self, nonce: f64) -> String {
        self.0.hearth_take(nonce as u64)
    }

    /// A signed gift of `amount` (a decimal string) of light left for the day's close.
    #[wasm_bindgen(js_name = hearthLeave)]
    pub fn hearth_leave(&mut self, amount: &str, nonce: f64) -> Result<String, JsError> {
        js(self.0.hearth_leave(amount, nonce as u64))
    }

    /// A signed gift of glow to `to` (hex) at a casino game; `seq` any number not used before.
    #[wasm_bindgen(js_name = houseGlow)]
    pub fn house_glow(&mut self, to: &str, game: u32, seq: f64) -> Result<String, JsError> {
        js(self.0.house_glow(to, game, seq as u64))
    }

    /// A signed tip of `amount` (a decimal string) to `to` (hex) at a casino game.
    #[wasm_bindgen(js_name = houseTip)]
    pub fn house_tip(
        &mut self,
        to: &str,
        game: u32,
        amount: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.house_tip(to, game, amount, nonce as u64))
    }

    /// A game's jackpot pool from a proven read, with the chance a book of `stake` wins it now.
    #[wasm_bindgen(js_name = casinoJackpot)]
    pub fn casino_jackpot(&mut self, game: u32, stake: &str, reply: &str) -> String {
        self.0.casino_jackpot(game, stake, reply)
    }

    /// An account's casino day and what it may take from the Hearth, from proven reads of the
    /// house, its day leaf and the Hearth at one height.
    #[wasm_bindgen(js_name = casinoDay)]
    pub fn casino_day(&mut self, account: &str, bank: &str, day: &str, hearth: &str) -> String {
        self.0.casino_day(account, bank, day, hearth)
    }

    /// The key of a casino leaf (`bank`, `edge`, `close`, `pending`, `queue`, `exposure`,
    /// `totals`, `recent`, `round`, `book`, `pool`, `day`, `hearth`, `presence`, `glow`,
    /// `gifts`); `account` empty for this one (for `gifts`, the giver's hex then the receiver's).
    #[wasm_bindgen(js_name = casinoKey)]
    pub fn casino_key(&self, kind: &str, number: f64, account: &str) -> Result<String, JsError> {
        js(self.0.casino_key(kind, number as u64, account))
    }

    /// A gateway's `read` of a casino leaf, held against the verified root at its height.
    #[wasm_bindgen(js_name = readCasino)]
    pub fn read_casino(&mut self, kind: &str, number: f64, account: &str, reply: &str) -> String {
        self.0.read_casino(kind, number as u64, account, reply)
    }

    /// The largest stake of each bet of a game now, from proven reads of the house and the
    /// game's exposure at one height (and optionally the kernel's globals leaf `kg` for the
    /// active `rules_version`), with that height's verified block time.
    #[wasm_bindgen(js_name = casinoLimits)]
    pub fn casino_limits(
        &mut self,
        game: u32,
        bank: &str,
        exposure: &str,
        globals: Option<String>,
    ) -> String {
        self.0
            .casino_limits_with_globals(game, bank, exposure, globals.as_deref())
    }

    /// The most one tap of a passkey may grant a session key now (its daily limit and its
    /// tips), from a proven read of the kernel's globals leaf (`kg`) and the checked rules: the
    /// page asks for no more.
    #[wasm_bindgen(js_name = promptCeilings)]
    pub fn prompt_ceilings(&mut self, globals: &str) -> String {
        self.0.prompt_ceilings(globals)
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

/// Each bet's gross on a drawn outcome with its round's strikes, for a game with lightning.
#[wasm_bindgen(js_name = casinoSettleStruck)]
pub fn casino_settle_struck(game: u32, bets: &str, outcome: &str, strike: &str) -> String {
    Page::casino_settle_struck(game, bets, outcome, strike)
}

/// A Span (Blackjack) round replayed by the rules, with the true odds at a choice.
#[wasm_bindgen(js_name = casinoSpan)]
pub fn casino_span(bets: &str, shown: &str) -> String {
    Page::casino_span(bets, shown)
}

/// An Equinox (coin flip) round replayed by the rules from its book and what it has shown.
#[wasm_bindgen(js_name = casinoEquinox)]
pub fn casino_equinox(bets: &str, shown: &str) -> String {
    Page::casino_equinox(bets, shown)
}

/// An Equinox round replayed with its strike (`[]` for none): a struck flip's worth and ride cost
/// at the strike's multiple, as the chain pays them.
#[wasm_bindgen(js_name = casinoEquinoxStruck)]
pub fn casino_equinox_struck(bets: &str, shown: &str, strike: &str) -> String {
    Page::casino_equinox_struck(bets, shown, strike)
}

/// A Ridge (Craps) round replayed by the rules from its book and what it has shown.
#[wasm_bindgen(js_name = casinoCraps)]
pub fn casino_craps(bets: &str, shown: &str) -> String {
    Page::casino_craps(bets, shown)
}
