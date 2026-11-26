//! Curated ART marketplace and curve WebAssembly bindings (`page::art`).
use super::{js, WebSession};
use crate::page::owner;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
impl WebSession {
    /// A signed ART blind mint (`ArtMint`).
    pub fn art_mint(
        &self,
        release: u32,
        count: u8,
        max_cost: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.art_mint(release, count, max_cost, nonce as u64))
    }

    /// A signed ART burn back to the bonding curve (`ArtBurn`).
    pub fn art_burn(
        &self,
        release: u32,
        serial: u32,
        min_proceeds: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.art_burn(release, serial, min_proceeds, nonce as u64))
    }

    /// A signed ART fixed-price listing (`ArtList`).
    pub fn art_list_fixed(
        &self,
        release: u32,
        serial: u32,
        ask: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.art_list_fixed(release, serial, ask, nonce as u64))
    }

    /// A signed ART curve-relative listing (`ArtListCurvePlus`).
    pub fn art_list_curve_plus(
        &self,
        release: u32,
        serial: u32,
        premium: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self
            .0
            .art_list_curve_plus(release, serial, premium, nonce as u64))
    }

    /// A signed ART listing cancellation (`ArtUnlist`).
    pub fn art_unlist(&self, release: u32, serial: u32, nonce: f64) -> String {
        self.0.art_unlist(release, serial, nonce as u64)
    }

    /// A signed ART secondary P2P buy bid (`ArtBuy`).
    pub fn art_buy(
        &self,
        release: u32,
        serial: u32,
        max_price: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.art_buy(release, serial, max_price, nonce as u64))
    }
}

/// Owner-signed ART blind mint call bytes (`Call::Kernel(TxBody::ArtMint)`).
#[wasm_bindgen(js_name = callArtMint)]
pub fn call_art_mint(release: u32, count: u8, max_cost: &str) -> Result<String, JsError> {
    js(owner::art_mint(release, count, max_cost))
}

/// Owner-signed ART curve burn call bytes (`Call::Kernel(TxBody::ArtBurn)`).
#[wasm_bindgen(js_name = callArtBurn)]
pub fn call_art_burn(release: u32, serial: u32, min_proceeds: &str) -> Result<String, JsError> {
    js(owner::art_burn(release, serial, min_proceeds))
}

/// Owner-signed ART fixed-price listing call bytes (`Call::Kernel(TxBody::ArtList)`).
#[wasm_bindgen(js_name = callArtListFixed)]
pub fn call_art_list_fixed(release: u32, serial: u32, ask: &str) -> Result<String, JsError> {
    js(owner::art_list_fixed(release, serial, ask))
}

/// Owner-signed ART curve-relative listing call bytes (`Call::Kernel(TxBody::ArtListCurvePlus)`).
#[wasm_bindgen(js_name = callArtListCurvePlus)]
pub fn call_art_list_curve_plus(
    release: u32,
    serial: u32,
    premium: &str,
) -> Result<String, JsError> {
    js(owner::art_list_curve_plus(release, serial, premium))
}

/// Owner-signed ART listing cancellation call bytes (`Call::Kernel(TxBody::ArtUnlist)`).
#[wasm_bindgen(js_name = callArtUnlist)]
pub fn call_art_unlist(release: u32, serial: u32) -> String {
    owner::art_unlist(release, serial)
}

/// Owner-signed ART secondary P2P buy call bytes (`Call::Kernel(TxBody::ArtBuy)`).
#[wasm_bindgen(js_name = callArtBuy)]
pub fn call_art_buy(release: u32, serial: u32, max_price: &str) -> Result<String, JsError> {
    js(owner::art_buy(release, serial, max_price))
}
