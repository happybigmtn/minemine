//! The island's market as a page calls it (`session::island`): text in, JSON as text out.
use super::{signed, Page};
use mine_core::Json;
use mine_kernel::Side;

fn side(text: &str) -> Result<Side, String> {
    match text {
        "buy" => Ok(Side::Buy),
        "sell" => Ok(Side::Sell),
        _ => Err("not a side: buy or sell".to_string()),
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

    /// A signed trade of the forward: `side` is `buy` or `sell`; `mine` is what is posted and
    /// `least` the fewest shares to accept, decimals in the smallest unit.
    pub fn fwd_open(
        &mut self,
        way: &str,
        mine: &str,
        least: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(self.0.fwd_open(
            side(way)?,
            amount(mine)?,
            amount(least)?,
            nonce,
        )))
    }

    /// A signed close of `shares` of a side, for at least `least` MINE.
    pub fn fwd_close(
        &mut self,
        way: &str,
        shares: &str,
        least: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(self.0.fwd_close(
            side(way)?,
            amount(shares)?,
            amount(least)?,
            nonce,
        )))
    }

    /// A signed order on the MINE/USDC leveraged listing.
    pub fn perp_open(
        &mut self,
        way: &str,
        margin: &str,
        leverage: u32,
        expect: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(self.0.perp_open(
            side(way)?,
            amount(margin)?,
            leverage,
            amount(expect)?,
            nonce,
        )))
    }

    /// A signed close of one leveraged position.
    pub fn perp_close(
        &mut self,
        obligation: &str,
        expect: &str,
        nonce: u64,
    ) -> Result<String, String> {
        let id = obligation
            .parse()
            .map_err(|_| "invalid position id".to_string())?;
        Ok(signed(self.0.perp_close(id, amount(expect)?, nonce)))
    }

    /// A signed MEME trade with a minimum acceptable output.
    pub fn meme_swap(
        &mut self,
        way: &str,
        input: &str,
        min_out: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(self.0.meme_swap(
            side(way)?,
            amount(input)?,
            amount(min_out)?,
            nonce,
        )))
    }

    /// A signed claim of what the forward owes the account.
    pub fn fwd_claim(&mut self, nonce: u64) -> String {
        signed(self.0.fwd_claim(nonce))
    }

    /// A signed stake of MINE.
    pub fn stake(&mut self, staked: &str, nonce: u64) -> Result<String, String> {
        Ok(signed(self.0.stake(amount(staked)?, nonce)))
    }

    /// A signed notice to withdraw part of the stake.
    pub fn unstake(&mut self, left: &str, nonce: u64) -> Result<String, String> {
        Ok(signed(self.0.unstake(amount(left)?, nonce)))
    }

    /// What opening a position with `mine` would give at the pool as last proven, by the
    /// kernel's arithmetic: `{"fee","cost","shares","price","height"}`, or `null`.
    pub fn fwd_quote(&self, way: &str, mine: &str) -> Result<String, String> {
        let quote = self.0.fwd_quote(side(way)?, amount(mine)?);
        Ok(quote.unwrap_or(Json::Null).canonical())
    }

    /// What closing `shares` would give: `{"gross","fee","out","price","height"}`, or `null`.
    pub fn fwd_quote_close(&self, way: &str, shares: &str) -> Result<String, String> {
        let quote = self.0.fwd_quote_close(side(way)?, amount(shares)?);
        Ok(quote.unwrap_or(Json::Null).canonical())
    }

    /// What `shares` of a side are paid if the open contract settles at `price`, as a decimal
    /// in the smallest unit of MINE, or `null`.
    pub fn fwd_pay(&self, way: &str, shares: &str, price: &str) -> Result<String, String> {
        let pay = self.0.fwd_pay(side(way)?, amount(shares)?, amount(price)?);
        Ok(pay
            .map(|v| Json::from(v.to_string()))
            .unwrap_or(Json::Null)
            .canonical())
    }
}
