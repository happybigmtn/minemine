//! The island's market, exported to the page (`page::island`).
use super::{js, WebSession};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
impl WebSession {
    /// Ask for the market's leaves with every block, or stop.
    pub fn market(&mut self, on: bool) {
        self.0.market(on);
    }

    /// A signed swap in the next block's batch.
    pub fn swap(
        &mut self,
        sell: &str,
        sold: &str,
        min_out: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.swap(sell, sold, min_out, nonce as u64))
    }

    /// A signed stake of MINE.
    pub fn stake(&mut self, staked: &str, nonce: f64) -> Result<String, JsError> {
        js(self.0.stake(staked, nonce as u64))
    }

    /// A signed notice to withdraw part of the stake.
    pub fn unstake(&mut self, left: &str, nonce: f64) -> Result<String, JsError> {
        js(self.0.unstake(left, nonce as u64))
    }

    /// What a lone swap would receive at the pool as last proven, as JSON.
    pub fn quote(&self, sell: &str, sold: &str) -> Result<String, JsError> {
        js(self.0.quote(sell, sold))
    }
}
