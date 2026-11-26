//! [`Page`] exported to JavaScript. Nothing is decided here.
use crate::page::{owner, Page, PasskeyAssertion};
use wasm_bindgen::prelude::*;

mod art;
mod casino;
mod island;
mod mining;
mod poker;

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

    /// A session for the account `address` (hex) that this device holds no key of. `session_key`
    /// signs play once an owner has authorised it.
    #[wasm_bindgen(js_name = forAccount)]
    pub fn for_account(
        anchor: &str,
        address: &str,
        session_key: &str,
    ) -> Result<WebSession, JsError> {
        Page::for_account(anchor, address, session_key)
            .map(WebSession)
            .map_err(|e| JsError::new(&e))
    }

    /// Whether this device holds no key of the account.
    pub fn detached(&self) -> bool {
        self.0.detached()
    }

    /// What an owner signs to send `call` at the account's `nonce`: `{bytes, challenge}`, hex.
    #[wasm_bindgen(js_name = ownerMessage)]
    pub fn owner_message(
        &self,
        call: &str,
        nonce: f64,
        until: Option<f64>,
    ) -> Result<String, JsError> {
        js(self.0.owner_message_until(
            call,
            nonce as u64,
            until.map(|h| h as u64).or(self.0 .0.valid_until()),
        ))
    }

    /// The transaction a passkey's assertion makes of `call`.
    #[wasm_bindgen(js_name = ownerTxPasskey)]
    pub fn owner_tx_passkey(
        &self,
        call: &str,
        nonce: f64,
        pk: &str,
        auth_data: &str,
        client_data: &str,
        signature: &str,
        until: Option<f64>,
    ) -> Result<String, JsError> {
        js(self.0.owner_tx_passkey_until(
            call,
            nonce as u64,
            pk,
            PasskeyAssertion {
                auth_data,
                client_data,
                signature,
            },
            until.map(|h| h as u64).or(self.0 .0.valid_until()),
        ))
    }

    /// The transaction a plain key that owns this account makes of `call`.
    #[wasm_bindgen(js_name = ownerTxKey)]
    pub fn owner_tx_key(
        &self,
        call: &str,
        nonce: f64,
        secret: &str,
        until: Option<f64>,
    ) -> Result<String, JsError> {
        js(self.0.owner_tx_key_until(
            call,
            nonce as u64,
            secret,
            until.map(|h| h as u64).or(self.0 .0.valid_until()),
        ))
    }

    /// The transaction the account's own key makes of `call`, in the ordinary form.
    #[wasm_bindgen(js_name = ownerTxOwn)]
    pub fn owner_tx_own(
        &self,
        call: &str,
        nonce: f64,
        until: Option<f64>,
    ) -> Result<String, JsError> {
        js(self.0.owner_tx_own_until(
            call,
            nonce as u64,
            until.map(|h| h as u64).or(self.0 .0.valid_until()),
        ))
    }

    /// The call that adds a plain key as an owner of this account, with its agreement.
    #[wasm_bindgen(js_name = addOwnerByKey)]
    pub fn add_owner_by_key(&self, secret: &str, expires: f64) -> Result<String, JsError> {
        js(self.0.add_owner_by_key(secret, expires as u64))
    }

    /// The challenge a passkey signs to agree to be an owner of this account.
    #[wasm_bindgen(js_name = acceptChallenge)]
    pub fn accept_challenge(&self, expires: f64) -> String {
        self.0.accept_challenge(expires as u64)
    }

    /// The call that adds a passkey as an owner of this account, with its agreement.
    #[wasm_bindgen(js_name = addOwnerPasskey)]
    pub fn add_owner_passkey(
        &self,
        pk: &str,
        expires: f64,
        auth_data: &str,
        client_data: &str,
        signature: &str,
    ) -> Result<String, JsError> {
        js(self
            .0
            .add_owner_passkey(pk, expires as u64, auth_data, client_data, signature))
    }

    /// Whether `account` exists, proven from a gateway's `read`.
    #[wasm_bindgen(js_name = readAccount)]
    pub fn read_account(&mut self, account: &str, reply: &str) -> String {
        self.0.read_account(account, reply)
    }

    /// The owners and session keys of `account`, proven from a gateway's `read`.
    #[wasm_bindgen(js_name = readKeys)]
    pub fn read_keys(&mut self, account: &str, reply: &str) -> String {
        self.0.read_keys(account, reply)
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

    /// Have every block's message prove the account's ring too, so a session key's terms and
    /// nonce are known at the top without a read. Resubscribe after changing it.
    #[wasm_bindgen(js_name = watchRing)]
    pub fn watch_ring(&mut self, on: bool) {
        self.0.watch_ring(on);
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

/// The number of blocks an owner's transaction remains valid after the verified top.
#[wasm_bindgen(js_name = txLifeBlocks)]
pub fn tx_life_blocks() -> f64 {
    crate::session::TX_LIFE_BLOCKS as f64
}

/// The number of blocks a transaction the key that signs play signs remains valid after the
/// verified top: a bet, an act, a buy-in.
#[wasm_bindgen(js_name = playLifeBlocks)]
pub fn play_life_blocks() -> f64 {
    crate::session::PLAY_LIFE_BLOCKS as f64
}

/// How the pool is split by place at a table of `game` with `seats`, in basis points, as JSON:
/// the game's own split.
#[wasm_bindgen(js_name = payoutBps)]
pub fn payout_bps(game: u32, seats: u32) -> String {
    Page::payout_bps(game, seats as usize)
}

/// The calls only an owner may send, and what a passkey and a secret phrase are in bytes
/// (`page::owner`). Every argument and answer is text.
#[wasm_bindgen(js_name = keysLeafOf)]
pub fn keys_leaf_of(account: &str) -> Result<String, JsError> {
    js(Page::keys_leaf_of(account))
}

/// A call that authorises a session key at once.
#[wasm_bindgen(js_name = callAuthorise)]
pub fn call_authorise(
    session: &str,
    scope: u8,
    limit: &str,
    tips: &str,
    expires: f64,
) -> Result<String, JsError> {
    js(owner::authorise(
        session,
        scope,
        limit,
        tips,
        expires as u64,
    ))
}

/// A call that authorises a session key after the wait.
#[wasm_bindgen(js_name = callAuthoriseLater)]
pub fn call_authorise_later(
    session: &str,
    scope: u8,
    limit: &str,
    tips: &str,
    expires: f64,
) -> Result<String, JsError> {
    js(owner::authorise_later(
        session,
        scope,
        limit,
        tips,
        expires as u64,
    ))
}

/// A call that revokes a session key.
#[wasm_bindgen(js_name = callRevoke)]
pub fn call_revoke(session: &str) -> Result<String, JsError> {
    js(owner::revoke(session))
}

/// A call that asks for an owner to be removed.
#[wasm_bindgen(js_name = callRemoveOwner)]
pub fn call_remove_owner(owner: &str) -> Result<String, JsError> {
    js(owner::remove_owner(owner))
}

/// A call that cancels the waiting change.
#[wasm_bindgen(js_name = callCancelOwnerChange)]
pub fn call_cancel_owner_change() -> String {
    owner::cancel()
}

/// A call that stakes MINE with no term.
#[wasm_bindgen(js_name = callStake)]
pub fn call_stake(amount: &str) -> Result<String, JsError> {
    js(owner::stake(amount))
}

/// A call that gives notice to unstake.
#[wasm_bindgen(js_name = callUnstake)]
pub fn call_unstake(amount: &str) -> Result<String, JsError> {
    js(owner::unstake(amount))
}

/// A call that sends MINE.
#[wasm_bindgen(js_name = callTransfer)]
pub fn call_transfer(to: &str, amount: &str) -> Result<String, JsError> {
    js(owner::transfer(to, amount))
}

/// A call that locks MINE or a drop token in unified vote-escrow (`VeLock`).
#[wasm_bindgen(js_name = callVeLock)]
pub fn call_ve_lock(
    token: &str,
    amount: &str,
    months: u8,
    auto_extend: bool,
) -> Result<String, JsError> {
    js(owner::ve_lock(token, amount, months, auto_extend))
}

/// A call that extends an existing vote-escrow lock (`VeExtend`).
#[wasm_bindgen(js_name = callVeExtend)]
pub fn call_ve_extend(token: &str, months: u8) -> Result<String, JsError> {
    js(owner::ve_extend(token, months))
}

/// A call that toggles `auto_extend` on a vote-escrow lock (`VeSetAutoExtend`).
#[wasm_bindgen(js_name = callVeSetAutoExtend)]
pub fn call_ve_set_auto_extend(token: &str, enabled: bool) -> Result<String, JsError> {
    js(owner::ve_set_auto_extend(token, enabled))
}

/// A call that withdraws principal from an expired vote-escrow lock (`VeWithdraw`).
#[wasm_bindgen(js_name = callVeWithdraw)]
pub fn call_ve_withdraw(token: &str) -> Result<String, JsError> {
    js(owner::ve_withdraw(token))
}

/// A call that claims accrued MINE fees from a vote-escrow lock (`VeClaim`).
#[wasm_bindgen(js_name = callVeClaim)]
pub fn call_ve_claim(token: &str) -> Result<String, JsError> {
    js(owner::ve_claim(token))
}

/// A call that opens a canonical `07 MEME` ticker auction (`MemeOpenAuction`).
#[wasm_bindgen(js_name = callMemeOpenAuction)]
pub fn call_meme_open_auction(ticker: &str, opening_bid_wei: &str) -> Result<String, JsError> {
    js(owner::meme_open_auction(ticker, opening_bid_wei))
}

/// A call that places a higher bid on a `07 MEME` ticker auction (`MemeBid`).
#[wasm_bindgen(js_name = callMemeBid)]
pub fn call_meme_bid(ticker: &str, bid_wei: &str) -> Result<String, JsError> {
    js(owner::meme_bid(ticker, bid_wei))
}

/// A call that finalizes an expired `07 MEME` ticker auction (`MemeFinalizeAuction`).
#[wasm_bindgen(js_name = callMemeFinalizeAuction)]
pub fn call_meme_finalize_auction(ticker: &str) -> String {
    owner::meme_finalize_auction(ticker)
}

/// A call that trades a canonical `07 MEME` ticker on its curve (`MemeTickerSwap`).
#[wasm_bindgen(js_name = callMemeTickerSwap)]
pub fn call_meme_ticker_swap(
    ticker: &str,
    way: &str,
    amount: &str,
    min_out: &str,
) -> Result<String, JsError> {
    js(owner::meme_ticker_swap(ticker, way, amount, min_out))
}

/// The account a passkey names by itself.
#[wasm_bindgen(js_name = passkeyAccount)]
pub fn passkey_account(pk: &str) -> Result<String, JsError> {
    js(owner::passkey_account(pk))
}

/// A passkey's compressed key from what the browser gave at its making.
#[wasm_bindgen(js_name = passkeyKey)]
pub fn passkey_key(from_browser: &str) -> Result<String, JsError> {
    js(owner::passkey_key(from_browser))
}

/// The keys an assertion could be a passkey's, as a JSON array.
#[wasm_bindgen(js_name = passkeyCandidates)]
pub fn passkey_candidates(
    auth_data: &str,
    client_data: &str,
    signature: &str,
) -> Result<String, JsError> {
    js(owner::passkey_candidates(auth_data, client_data, signature))
}

/// Twelve words for 16 bytes.
#[wasm_bindgen(js_name = phraseWords)]
pub fn phrase_words(entropy: &str) -> Result<String, JsError> {
    js(owner::phrase_words(entropy))
}

/// The plain key twelve words are.
#[wasm_bindgen(js_name = phraseKey)]
pub fn phrase_key(words: &str) -> Result<String, JsError> {
    js(owner::phrase_key(words))
}

/// The key of an account's leaf.
#[wasm_bindgen(js_name = accountLeafOf)]
pub fn account_leaf_of(account: &str) -> Result<String, JsError> {
    js(Page::account_leaf_of(account))
}

/// Whether a chain would take a transaction's owner's proof: empty, or the refusal's code.
#[wasm_bindgen(js_name = checkOwnerTx)]
pub fn check_owner_tx(anchor: &str, tx: &str, rp_id: &str, origin: &str) -> String {
    Page::check_owner_tx(anchor, tx, rp_id, origin)
}
