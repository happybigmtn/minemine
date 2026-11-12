//! The island's market as a page calls it (`session::island`): text in, JSON as text out.
use super::{signed, Page};
use mine_core::Json;
use mine_kernel::Asset;

fn asset(text: &str) -> Result<Asset, String> {
    match text {
        "mine" => Ok(Asset::Mine),
        "ember" => Ok(Asset::Ember),
        _ => Err("not an asset: mine or ember".to_string()),
    }
}

fn amount(text: &str) -> Result<u128, String> {
    text.parse().map_err(|_| "not an amount".to_string())
}

impl Page {
    /// Ask for the market's leaves with every block, or stop. Subscribe again afterwards.
    pub fn market(&mut self, on: bool) {
        self.0.market(on);
    }

    /// A signed swap: `sell` is `mine` or `ember`; the amounts are decimals in the smallest
    /// unit. Nothing moves unless the swap buys at least `min_out`.
    pub fn swap(
        &mut self,
        sell: &str,
        sold: &str,
        min_out: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(self.0.swap(
            asset(sell)?,
            amount(sold)?,
            amount(min_out)?,
            nonce,
        )))
    }

    /// A signed stake of MINE.
    pub fn stake(&mut self, staked: &str, nonce: u64) -> Result<String, String> {
        Ok(signed(self.0.stake(amount(staked)?, nonce)))
    }

    /// A signed notice to withdraw part of the stake.
    pub fn unstake(&mut self, left: &str, nonce: u64) -> Result<String, String> {
        Ok(signed(self.0.unstake(amount(left)?, nonce)))
    }

    /// What a swap would receive if it were its block's only one, by the kernel's arithmetic
    /// on the pool as last proven: `{"fee","out","height"}`, or `null` before a pool is proven.
    pub fn quote(&self, sell: &str, sold: &str) -> Result<String, String> {
        let quote = self.0.quote(asset(sell)?, amount(sold)?);
        Ok(quote
            .map(|q| {
                Json::obj([
                    ("fee", Json::from(q.fee.to_string())),
                    ("out", Json::from(q.out.to_string())),
                    ("height", Json::Int(q.height as i64)),
                ])
            })
            .unwrap_or(Json::Null)
            .canonical())
    }
}
