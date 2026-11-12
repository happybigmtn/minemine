//! The session as a page calls it: every argument is text or a small number, every answer is
//! JSON as text. `wasm.rs` exports exactly this, so the native tests of this file are tests of
//! what the browser runs.
use crate::session::{Error, Sealing, Session, SignFn, Signed, Signer, Taken};
use mine_core::{hex, parse_hex, Json};
use mine_node::types::Key;

mod island;
mod mining;

/// A session behind text.
pub struct Page(pub Session);

fn key(text: &str) -> Result<Key, String> {
    parse_hex(text)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| "not 32 bytes of hex".to_string())
}

fn signed(tx: Signed) -> String {
    tx.to_json().canonical()
}

impl Page {
    /// A session from the anchor and the account's key, both hex.
    pub fn new(anchor: &str, secret_key: &str) -> Result<Page, String> {
        let anchor = parse_hex(anchor).ok_or_else(|| Error::BadAnchor.text())?;
        let secret_key = parse_hex(secret_key).ok_or_else(|| Error::BadKey.text())?;
        Session::new(&anchor, &secret_key)
            .map(Page)
            .map_err(|e| e.text())
    }

    /// A session for the account `address` (hex) whose key is held outside the page: `sign` signs
    /// a message under a namespace with it (the Android app's bridge, `docs/build/ANDROID.md`).
    pub fn external(anchor: &str, address: &str, sign: SignFn) -> Result<Page, String> {
        let anchor = parse_hex(anchor).ok_or_else(|| Error::BadAnchor.text())?;
        Session::external(&anchor, key(address)?, Signer::External(sign))
            .map(Page)
            .map_err(|e| e.text())
    }

    /// The account's address: its ed25519 public key, hex.
    pub fn address(&self) -> String {
        hex(&self.0.address())
    }

    /// The chain's id, hex.
    pub fn chain_id(&self) -> String {
        hex(&self.0.light().chain_id())
    }

    /// The leaves a subscription should watch, as a JSON array of hex keys.
    pub fn watch(&self) -> String {
        Json::Arr(self.0.watch().iter().map(|k| Json::from(hex(k))).collect()).canonical()
    }

    /// Check a gateway's description. Returns the rules it proves, as JSON.
    pub fn describe(&mut self, description: &str) -> Result<String, String> {
        let description = Json::parse(description).map_err(|_| "not JSON".to_string())?;
        self.0
            .describe(&description)
            .map(Json::canonical)
            .map_err(|e| e.text())
    }

    /// Take a gateway's `handoffs` answer. Returns the term the client now holds the key of.
    pub fn handoffs(&mut self, reply: &str) -> Result<u64, String> {
        let reply = Json::parse(reply).map_err(|_| "not JSON".to_string())?;
        let mut term = self.0.light().term();
        for h in reply.get("list").and_then(Json::as_arr).unwrap_or(&[]) {
            let bytes = h
                .as_str()
                .and_then(parse_hex)
                .ok_or_else(|| "a handoff is not hex".to_string())?;
            term = self.0.handoff(&bytes).map_err(|e| e.text())?;
        }
        Ok(term)
    }

    /// The buy-in of a tier in the smallest unit, as a decimal, once the description is checked.
    pub fn buy_in(&self, tier: u8) -> Option<String> {
        self.0.buy_in(tier).map(|b| b.to_string())
    }

    /// A signed buy-in.
    pub fn enter(&mut self, tier: u8, nonce: u64) -> String {
        signed(self.0.enter(tier, nonce))
    }

    /// A signed buy-in that asks for game `game` of the catalogue.
    pub fn enter_game(&mut self, tier: u8, nonce: u64, game: u32) -> String {
        signed(
            self.0
                .enter_game(tier, nonce, Some(mine_kernel::GameId(game))),
        )
    }

    /// What this account sealed in the sealed phase in play and has not seen revealed, as JSON
    /// for the device to keep through a reload; `null` when nothing.
    pub fn sealing(&self) -> String {
        self.0
            .sealing()
            .map_or(Json::Null, |s| s.to_json())
            .canonical()
    }

    /// Take up what `sealing` returned before a reload. False if it does not read, or is for
    /// another table than the one followed.
    pub fn restore_sealing(&mut self, sealing: &str) -> bool {
        let Some(s) = Json::parse(sealing)
            .ok()
            .as_ref()
            .and_then(Sealing::from_json)
        else {
            return false;
        };
        let table = s.table;
        self.0.restore_sealing(s);
        self.0.sealing().is_some_and(|s| s.table == table)
    }

    /// Take up a heat bought into before the page loaded.
    pub fn resume(&mut self, tier: u8, heat: u64) {
        self.0.resume(tier, heat)
    }

    /// A signed leaving of a lobby.
    pub fn leave(&mut self, tier: u8, nonce: u64) -> String {
        signed(self.0.leave(tier, nonce))
    }

    /// A signed transfer of MINE: `to` is hex, `amount` a decimal in the smallest unit.
    pub fn transfer(&mut self, to: &str, amount: &str, nonce: u64) -> Result<String, String> {
        let amount = amount.parse().map_err(|_| "not an amount".to_string())?;
        Ok(signed(self.0.transfer(key(to)?, amount, nonce)))
    }

    /// From here on the session key whose 32 bytes are `secret` (hex) signs play, mining and
    /// trades. Returns its public half, hex.
    pub fn use_session_key(&mut self, secret: &str) -> Result<String, String> {
        let secret = parse_hex(secret).ok_or_else(|| Error::BadKey.text())?;
        self.0
            .use_session_key(&secret)
            .map(|k| hex(&k))
            .map_err(|e| e.text())
    }

    /// The account's own key signs everything again. False if no session key was in use.
    pub fn use_account_key(&mut self) -> bool {
        self.0.use_account_key()
    }

    /// The public half of a key's 32 bytes, both hex.
    pub fn public_of(secret: &str) -> Result<String, String> {
        parse_hex(secret)
            .and_then(|s| crate::session::public_of(&s))
            .map(|k| hex(&k))
            .ok_or_else(|| Error::BadKey.text())
    }

    /// The session key that signs play, hex; empty if the account's own key does.
    pub fn session_key(&self) -> String {
        self.0.session_key().map(|k| hex(&k)).unwrap_or_default()
    }

    /// The key of the leaf that holds this account's session keys, hex.
    pub fn keys_leaf(&self) -> String {
        hex(&mine_node::exec::keys_key(&self.0.address()))
    }

    /// A signed authorisation of the session key `session` (hex): `scope` as bits, `limit` and
    /// `tips` decimals in the smallest unit a day, `expires` the last height it may sign at.
    /// Signed by the account's own key, with the account's nonce.
    pub fn authorise(
        &self,
        session: &str,
        scope: u8,
        limit: &str,
        tips: &str,
        expires: u64,
        nonce: u64,
    ) -> Result<String, String> {
        let grant = mine_kernel::KeyGrant {
            key: mine_kernel::AccountId(key(session)?),
            scope,
            limit: limit.parse().map_err(|_| "not an amount".to_string())?,
            tips: tips.parse().map_err(|_| "not an amount".to_string())?,
            expires,
        };
        Ok(signed(self.0.authorise(grant, nonce)))
    }

    /// A signed revocation of the session key `session` (hex), by the account's own key.
    pub fn revoke_key(&self, session: &str, nonce: u64) -> Result<String, String> {
        Ok(signed(self.0.revoke_key(key(session)?, nonce)))
    }

    /// A signed tip: `to` hex, `amount` a decimal, `heat` the table's number as a decimal.
    /// `nonce` is that of the key that signs play.
    pub fn tip(
        &mut self,
        to: &str,
        amount: &str,
        heat: &str,
        nonce: u64,
    ) -> Result<String, String> {
        let amount = amount.parse().map_err(|_| "not an amount".to_string())?;
        let heat = heat.parse().map_err(|_| "not a heat".to_string())?;
        Ok(signed(self.0.tip(key(to)?, amount, heat, nonce)))
    }

    /// Follow a table, named by its number as a decimal. False: the session is proven seated
    /// at another table whose heat has not ended, and stays there.
    pub fn follow(&mut self, table: &str) -> Result<bool, String> {
        Ok(self.0.follow(
            table
                .parse()
                .map_err(|_| "not a table's number".to_string())?,
        ))
    }

    /// How the pool is split by place at a table of `game` (its number in the catalogue) with
    /// `seats`, in basis points, as JSON: the game's own split. Empty for a game this binary does
    /// not have or a seat count it does not allow.
    pub fn payout_bps(game: u32, seats: usize) -> String {
        let split = mine_table::games::game(mine_kernel::GameId(game))
            .and_then(|g| (g.payout)(seats).ok())
            .unwrap_or_default();
        Json::arr(split).canonical()
    }

    /// A signed action at the followed table.
    pub fn act(&mut self, action: &str) -> Result<String, String> {
        self.0.act(action).map(signed).map_err(|e| e.text())
    }

    /// Take a block message. The answer's `status` is `final` with `blocks`, `held`, or `bad`
    /// with `error`.
    pub fn block(&mut self, message: &str) -> String {
        let status = |s: &str| ("status", Json::from(s));
        let taken = Json::parse(message)
            .map_err(|_| "not JSON".to_string())
            .and_then(|m| self.0.block(&m).map_err(|e| e.text()));
        match taken {
            Ok(Taken::Held) => Json::obj([status("held")]),
            Ok(Taken::Final(blocks)) => Json::obj([
                status("final"),
                (
                    "blocks",
                    Json::Arr(blocks.iter().map(|b| b.to_json()).collect()),
                ),
            ]),
            Err(error) => Json::obj([status("bad"), ("error", Json::from(error))]),
        }
        .canonical()
    }

    /// What the session has checked so far.
    pub fn stats(&self) -> String {
        let light = self.0.light();
        let n = |v: u64| Json::Int(v as i64);
        Json::obj([
            ("certificates", n(light.certificates)),
            ("proofs", n(self.0.proofs)),
            ("bad", n(self.0.bad)),
            ("term", n(light.term())),
            ("height", light.height().map(n).unwrap_or(Json::Null)),
        ])
        .canonical()
    }
}
