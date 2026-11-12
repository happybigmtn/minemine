//! [`Page`] exported to JavaScript. Nothing is decided here.
use crate::page::Page;
use wasm_bindgen::prelude::*;

mod island;
mod mining;

#[wasm_bindgen]
extern "C" {
    /// What signs for a session whose key is held outside the page: `sign(namespace, message)`,
    /// both hex, returns the 64-byte signature as hex, or an empty string if it refuses.
    pub type ExternalSigner;
    #[wasm_bindgen(method)]
    fn sign(this: &ExternalSigner, namespace: &str, message: &str) -> String;
}

/// One account's session with a chain.
#[wasm_bindgen]
pub struct WebSession(Page);

fn js(result: Result<String, String>) -> Result<String, JsError> {
    result.map_err(|e| JsError::new(&e))
}

#[wasm_bindgen]
impl WebSession {
    /// A session from the anchor and the account's 32-byte key, both hex.
    #[wasm_bindgen(constructor)]
    pub fn new(anchor: &str, secret_key: &str) -> Result<WebSession, JsError> {
        Page::new(anchor, secret_key)
            .map(WebSession)
            .map_err(|e| JsError::new(&e))
    }

    /// A session for the account `address` (hex) whose key is held outside the page and whose
    /// signatures `signer` makes: the key never enters the page.
    #[wasm_bindgen(js_name = withSigner)]
    pub fn with_signer(
        anchor: &str,
        address: &str,
        signer: ExternalSigner,
    ) -> Result<WebSession, JsError> {
        let sign = move |namespace: &[u8], message: &[u8]| -> Option<[u8; 64]> {
            let text = signer.sign(&mine_core::hex(namespace), &mine_core::hex(message));
            mine_core::parse_hex(&text)?.try_into().ok()
        };
        Page::external(anchor, address, Box::new(sign))
            .map(WebSession)
            .map_err(|e| JsError::new(&e))
    }

    /// The account's address.
    pub fn address(&self) -> String {
        self.0.address()
    }

    /// The chain's id.
    #[wasm_bindgen(js_name = chainId)]
    pub fn chain_id(&self) -> String {
        self.0.chain_id()
    }

    /// The leaves a subscription should watch.
    pub fn watch(&self) -> String {
        self.0.watch()
    }

    /// Check a gateway's description; the rules it proves.
    pub fn describe(&mut self, description: &str) -> Result<String, JsError> {
        js(self.0.describe(description))
    }

    /// Take a `handoffs` answer; the term now held.
    pub fn handoffs(&mut self, reply: &str) -> Result<f64, JsError> {
        self.0
            .handoffs(reply)
            .map(|t| t as f64)
            .map_err(|e| JsError::new(&e))
    }

    /// A tier's buy-in, or nothing before the description is checked.
    #[wasm_bindgen(js_name = buyIn)]
    pub fn buy_in(&self, tier: u8) -> Option<String> {
        self.0.buy_in(tier)
    }

    /// A signed buy-in.
    pub fn enter(&mut self, tier: u8, nonce: f64) -> String {
        self.0.enter(tier, nonce as u64)
    }

    /// A signed buy-in that asks for one game of the catalogue, by its number.
    #[wasm_bindgen(js_name = enterGame)]
    pub fn enter_game(&mut self, tier: u8, nonce: f64, game: u32) -> String {
        self.0.enter_game(tier, nonce as u64, game)
    }

    /// What this account has sealed and not seen revealed, as JSON to keep; `null` when nothing.
    pub fn sealing(&self) -> String {
        self.0.sealing()
    }

    /// Take up what `sealing` returned before a reload.
    #[wasm_bindgen(js_name = restoreSealing)]
    pub fn restore_sealing(&mut self, sealing: &str) -> bool {
        self.0.restore_sealing(sealing)
    }

    /// Take up a heat bought into before the page loaded.
    pub fn resume(&mut self, tier: u8, heat: f64) {
        self.0.resume(tier, heat as u64)
    }

    /// A signed leaving of a lobby.
    pub fn leave(&mut self, tier: u8, nonce: f64) -> String {
        self.0.leave(tier, nonce as u64)
    }

    /// A signed transfer of MINE.
    pub fn transfer(&mut self, to: &str, amount: &str, nonce: f64) -> Result<String, JsError> {
        js(self.0.transfer(to, amount, nonce as u64))
    }

    /// From here on a session key signs play, mining and trades; its public half, hex.
    #[wasm_bindgen(js_name = useSessionKey)]
    pub fn use_session_key(&mut self, secret: &str) -> Result<String, JsError> {
        js(self.0.use_session_key(secret))
    }

    /// The account's own key signs everything again. False if no session key was in use.
    #[wasm_bindgen(js_name = useAccountKey)]
    pub fn use_account_key(&mut self) -> bool {
        self.0.use_account_key()
    }

    /// The session key that signs play, hex; empty if the account's own key does.
    #[wasm_bindgen(js_name = sessionKey)]
    pub fn session_key(&self) -> String {
        self.0.session_key()
    }

    /// The key of the leaf that holds this account's session keys, hex.
    #[wasm_bindgen(js_name = keysLeaf)]
    pub fn keys_leaf(&self) -> String {
        self.0.keys_leaf()
    }

    /// A signed authorisation of a session key, by the account's own key.
    pub fn authorise(
        &self,
        session: &str,
        scope: u8,
        limit: &str,
        tips: &str,
        expires: f64,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self
            .0
            .authorise(session, scope, limit, tips, expires as u64, nonce as u64))
    }

    /// A signed revocation of a session key, by the account's own key.
    #[wasm_bindgen(js_name = revokeKey)]
    pub fn revoke_key(&self, session: &str, nonce: f64) -> Result<String, JsError> {
        js(self.0.revoke_key(session, nonce as u64))
    }

    /// A signed tip, by the key that signs play.
    pub fn tip(
        &mut self,
        to: &str,
        amount: &str,
        heat: &str,
        nonce: f64,
    ) -> Result<String, JsError> {
        js(self.0.tip(to, amount, heat, nonce as u64))
    }

    /// Follow a table.
    pub fn follow(&mut self, table: &str) -> Result<bool, JsError> {
        self.0.follow(table).map_err(|e| JsError::new(&e))
    }

    /// A signed action at the followed table.
    pub fn act(&mut self, action: &str) -> Result<String, JsError> {
        js(self.0.act(action))
    }

    /// Take a block message.
    pub fn block(&mut self, message: &str) -> String {
        self.0.block(message)
    }

    /// What the session has checked so far.
    pub fn stats(&self) -> String {
        self.0.stats()
    }
}

/// The public half of an ed25519 key's 32 bytes, both hex: a session key's name.
#[wasm_bindgen(js_name = publicKeyOf)]
pub fn public_key_of(secret: &str) -> Result<String, JsError> {
    js(Page::public_of(secret))
}

/// How the pool is split by place at a table of `game` with `seats`, in basis points, as JSON:
/// the game's own split.
#[wasm_bindgen(js_name = payoutBps)]
pub fn payout_bps(game: u32, seats: u32) -> String {
    Page::payout_bps(game, seats as usize)
}
