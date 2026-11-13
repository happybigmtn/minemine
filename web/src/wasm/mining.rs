//! Mining from a browser tab, exported to the page (`page::mining`).
use super::{js, WebSession};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
impl WebSession {
    /// A signed claim of a minute, with the commitment to the piece's result (hex).
    pub fn claim(&mut self, minute: f64, commitment: &str) -> Result<String, JsError> {
        js(self.0.claim(minute as u64, commitment))
    }

    /// A signed answer to an hour's lot: minutes, results and proofs as hex.
    pub fn answer(
        &mut self,
        hour: f64,
        minutes: &str,
        outputs: &str,
        proofs: &str,
    ) -> Result<String, JsError> {
        js(self.0.answer(hour as u64, minutes, outputs, proofs))
    }

    /// A signed first check of a minute: its result and proof as hex.
    pub fn first(&mut self, minute: f64, output: &str, proof: &str) -> Result<String, JsError> {
        js(self.0.first(minute as u64, output, proof))
    }

    /// The key of a mining leaf: `opened`, `hour` or `claims`.
    #[wasm_bindgen(js_name = miningKey)]
    pub fn mining_key(&self, kind: &str, number: f64) -> Result<String, JsError> {
        js(self.0.mining_key(kind, number as u64))
    }

    /// A gateway's `read` of a mining leaf, held against the verified root at its height.
    #[wasm_bindgen(js_name = readMining)]
    pub fn read_mining(&mut self, kind: &str, number: f64, reply: &str) -> String {
        self.0.read_mining(kind, number as u64, reply)
    }
}
