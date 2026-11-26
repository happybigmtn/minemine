//! The island's market, exported to the page (`page::island`).
use super::{js, WebSession};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
impl WebSession {
    /// Ask for the market's leaves with every block, or stop.
    pub fn market(&mut self, on: bool) {
        self.0.market(on);
    }

    /// A signed trade of the forward: post MINE for shares of a side.
    pub fn fwd_open(
        &mut self,
        way: &str,
        mine: &str,
        least: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.fwd_open(way, mine, least, nonce as u64))
    }

    /// A signed close of shares of a side.
    pub fn fwd_close(
        &mut self,
        way: &str,
        shares: &str,
        least: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.fwd_close(way, shares, least, nonce as u64))
    }

    /// A signed order on the MINE/USDC leveraged listing.
    pub fn perp_open(
        &mut self,
        way: &str,
        margin: &str,
        leverage: u32,
        expect: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self
            .0
            .perp_open(way, margin, leverage, expect, nonce as u64))
    }

    /// A signed close of one leveraged position.
    pub fn perp_close(
        &mut self,
        obligation: &str,
        expect: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.perp_close(obligation, expect, nonce as u64))
    }

    /// A signed MEME trade.
    pub fn meme_swap(
        &mut self,
        way: &str,
        input: &str,
        min_out: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.meme_swap(way, input, min_out, nonce as u64))
    }

    /// A signed claim of what the forward owes the account.
    pub fn fwd_claim(&mut self, nonce: f64) -> String {
        self.0.fwd_claim(nonce as u64)
    }

    /// A signed stake of MINE.
    pub fn stake(&mut self, staked: &str, nonce: f64) -> Result<String, JsError> {
        js(self.0.stake(staked, nonce as u64))
    }

    /// A signed notice to withdraw part of the stake.
    pub fn unstake(&mut self, left: &str, nonce: f64) -> Result<String, JsError> {
        js(self.0.unstake(left, nonce as u64))
    }

    /// What opening a position would give at the pool as last proven, as JSON.
    pub fn fwd_quote(&self, way: &str, mine: &str) -> Result<String, JsError> {
        js(self.0.fwd_quote(way, mine))
    }

    /// What closing shares would give at the pool as last proven, as JSON.
    pub fn fwd_quote_close(&self, way: &str, shares: &str) -> Result<String, JsError> {
        js(self.0.fwd_quote_close(way, shares))
    }

    /// What shares are paid if the open contract settles at a price, as JSON.
    pub fn fwd_pay(&self, way: &str, shares: &str, price: &str) -> Result<String, JsError> {
        js(self.0.fwd_pay(way, shares, price))
    }
}
