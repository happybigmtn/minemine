//! Curated ART marketplace and curve calls exposed behind text arguments (`session::art`).
use super::{signed, Page};

fn amount(text: &str) -> Result<u128, String> {
    text.trim().parse().map_err(|_| "not an amount".to_string())
}

impl Page {
    /// Signed blind mint (`ArtMint`).
    pub fn art_mint(
        &self,
        release: u32,
        count: u8,
        max_cost: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(self.0.art_mint(release, count, amount(max_cost)?, nonce)))
    }

    /// Signed sell-to-curve burn (`ArtBurn`).
    pub fn art_burn(
        &self,
        release: u32,
        serial: u32,
        min_proceeds: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(
            self.0
                .art_burn(release, serial, amount(min_proceeds)?, nonce),
        ))
    }

    /// Signed fixed-price listing (`ArtList`).
    pub fn art_list_fixed(
        &self,
        release: u32,
        serial: u32,
        ask: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(
            self.0.art_list_fixed(release, serial, amount(ask)?, nonce),
        ))
    }

    /// Signed curve-relative listing (`ArtListCurvePlus`).
    pub fn art_list_curve_plus(
        &self,
        release: u32,
        serial: u32,
        premium: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(
            self.0
                .art_list_curve_plus(release, serial, amount(premium)?, nonce),
        ))
    }

    /// Signed listing cancellation (`ArtUnlist`).
    pub fn art_unlist(&self, release: u32, serial: u32, nonce: u64) -> String {
        signed(self.0.art_unlist(release, serial, nonce))
    }

    /// Signed P2P buy bid (`ArtBuy`).
    pub fn art_buy(
        &self,
        release: u32,
        serial: u32,
        max_price: &str,
        nonce: u64,
    ) -> Result<String, String> {
        Ok(signed(
            self.0.art_buy(release, serial, amount(max_price)?, nonce),
        ))
    }
}
