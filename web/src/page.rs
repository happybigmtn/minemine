//! The session as a page calls it: every argument is text or a small number, every answer is
//! JSON as text. `wasm.rs` exports exactly this, so the native tests of this file are tests of
//! what the browser runs.
use crate::session::{Error, Sealing, Session, SignFn, Signed, Signer, Taken};
use mine_core::{hex, parse_hex, Json};
use mine_node::types::Key;

mod art;
mod casino;
mod island;
mod mining;

/// A session behind text.
pub struct Page(pub Session);

/// The browser's assertion, as hex.
#[derive(Clone, Copy, Debug)]
pub struct PasskeyAssertion<'a> {
    /// Authenticator data.
    pub auth_data: &'a str,
    /// Client data.
    pub client_data: &'a str,
    /// DER signature.
    pub signature: &'a str,
}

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

    /// Have every block's message prove the account's ring too (`ring` in each checked block).
    pub fn watch_ring(&mut self, on: bool) {
        self.0.watch_ring(on);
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

    /// A session for the account `address` (hex) that this device holds no key of: an account
    /// a passkey names, or one this device's passkey is an added owner of. `session_key` (hex,
    /// 32 bytes) signs play, mining and trades once an owner has authorised it.
    pub fn for_account(anchor: &str, address: &str, session_key: &str) -> Result<Page, String> {
        let anchor = parse_hex(anchor).ok_or_else(|| Error::BadAnchor.text())?;
        let secret = parse_hex(session_key).ok_or_else(|| Error::BadKey.text())?;
        Session::for_account(&anchor, key(address)?, &secret)
            .map(Page)
            .map_err(|e| e.text())
    }

    /// Whether this device holds no key of the account.
    pub fn detached(&self) -> bool {
        self.0.detached()
    }

    /// What an owner signs to send `call` (hex, from one of the `call_*` makers) at the
    /// account's `nonce`: `{"bytes": …, "challenge": …}`, both hex. A plain key signs the bytes
    /// under `DRAUPNIR_OWNER`; a passkey is asked for an assertion over the challenge.
    pub fn owner_message(&self, call: &str, nonce: u64) -> Result<String, String> {
        self.owner_message_until(call, nonce, self.0.valid_until())
    }

    /// The same challenge with an explicit last height, fixed across the owner's prompt.
    pub fn owner_message_until(
        &self,
        call: &str,
        nonce: u64,
        until: Option<u64>,
    ) -> Result<String, String> {
        let (bytes, challenge) = self.0.owner_message(nonce, &owner::call(call)?, until);
        Ok(Json::obj([
            ("bytes", Json::from(hex(&bytes))),
            ("challenge", Json::from(hex(&challenge))),
        ])
        .canonical())
    }

    /// The transaction a passkey's assertion makes of `call`: `pk` is the passkey's compressed
    /// key, `auth_data` and `client_data` what the browser returned, `signature` its DER
    /// signature, all hex. The signature is put in the chain's form, low `s`.
    pub fn owner_tx_passkey(
        &self,
        call: &str,
        nonce: u64,
        pk: &str,
        auth_data: &str,
        client_data: &str,
        signature: &str,
    ) -> Result<String, String> {
        self.owner_tx_passkey_until(
            call,
            nonce,
            pk,
            PasskeyAssertion {
                auth_data,
                client_data,
                signature,
            },
            self.0.valid_until(),
        )
    }

    /// The passkey transaction with the same last height used for its challenge.
    pub fn owner_tx_passkey_until(
        &self,
        call: &str,
        nonce: u64,
        pk: &str,
        assertion: PasskeyAssertion<'_>,
        until: Option<u64>,
    ) -> Result<String, String> {
        let parsed = owner::call(call)?;
        let bytes = |text: &str| parse_hex(text).ok_or_else(|| "not hex".to_string());
        let signature = mine_node::wallet::signature_from_der(&bytes(assertion.signature)?)
            .ok_or_else(|| "not a signature".to_string())?;
        let proof = mine_node::wallet::Proof::Passkey {
            pk: bytes(pk)?
                .try_into()
                .map_err(|_| "not a passkey's key".to_string())?,
            auth_data: bytes(assertion.auth_data)?,
            client_data: bytes(assertion.client_data)?,
        };
        let kind = owner::kind(&parsed);
        Ok(signed(self.0.owner_tx(
            nonce,
            parsed,
            proof,
            signature.to_vec(),
            kind,
            until,
        )))
    }

    /// The transaction a plain key that owns this account makes of `call`: `secret` is the
    /// key's 32 bytes, hex (a secret phrase's key, an exported key). It is used and not kept.
    pub fn owner_tx_key(&self, call: &str, nonce: u64, secret: &str) -> Result<String, String> {
        self.owner_tx_key_until(call, nonce, secret, self.0.valid_until())
    }

    /// A plain owner's transaction with an explicit last height.
    pub fn owner_tx_key_until(
        &self,
        call: &str,
        nonce: u64,
        secret: &str,
        until: Option<u64>,
    ) -> Result<String, String> {
        let parsed = owner::call(call)?;
        let secret = parse_hex(secret).ok_or_else(|| Error::BadKey.text())?;
        let kind = owner::kind(&parsed);
        self.0
            .owner_tx_by_key(nonce, parsed, &secret, kind, until)
            .map(signed)
            .map_err(|e| e.text())
    }

    /// The transaction the account's own key makes of `call`, in the ordinary form: for an
    /// account that is a key on this device or behind the app's bridge.
    pub fn owner_tx_own(&self, call: &str, nonce: u64) -> Result<String, String> {
        self.owner_tx_own_until(call, nonce, self.0.valid_until())
    }

    /// The account key's transaction with an explicit last height.
    pub fn owner_tx_own_until(
        &self,
        call: &str,
        nonce: u64,
        until: Option<u64>,
    ) -> Result<String, String> {
        let parsed = owner::call(call)?;
        let kind = owner::kind(&parsed);
        Ok(signed(self.0.sign_as_owner(nonce, parsed, kind, until)))
    }

    /// The call that adds the plain key whose 32 bytes are `secret` (hex) as an owner of this
    /// account, with that key's agreement, which only its holder can give
    /// (`mine_node::wallet::Accept`) and which holds for a request carried by the height
    /// `expires`. The key is used and not kept.
    pub fn add_owner_by_key(&self, secret: &str, expires: u64) -> Result<String, String> {
        let secret = parse_hex(secret)
            .filter(|s| s.len() == 32)
            .and_then(|s| mine_node::types::dec::<commonware_cryptography::ed25519::PrivateKey>(&s))
            .ok_or_else(|| Error::BadKey.text())?;
        let chain = self.0.light().chain_id();
        let account = self.0.address();
        let public = {
            use commonware_cryptography::Signer as _;
            mine_node::types::key_of(&secret.public_key())
        };
        Ok(hex(&mine_node::types::Call::AddOwner {
            owner: mine_kernel::Owner::Key(public),
            expires,
            accept: mine_node::wallet::accept_by_key(&chain, &account, expires, &secret),
        }
        .encode()))
    }

    /// The WebAuthn challenge a passkey signs to agree to be an owner of this account, if asked
    /// for by the height `expires`, hex.
    pub fn accept_challenge(&self, expires: u64) -> String {
        hex(&mine_node::wallet::accept_challenge(
            &self.0.light().chain_id(),
            &self.0.address(),
            expires,
        ))
    }

    /// The call that adds a passkey as an owner of this account, with its agreement: the
    /// assertion the browser returned over [`Page::accept_challenge`], all hex.
    pub fn add_owner_passkey(
        &self,
        pk: &str,
        expires: u64,
        auth_data: &str,
        client_data: &str,
        signature: &str,
    ) -> Result<String, String> {
        let bytes = |text: &str| parse_hex(text).ok_or_else(|| "not hex".to_string());
        let pk: [u8; 33] = bytes(pk)?
            .try_into()
            .map_err(|_| "not a passkey's key".to_string())?;
        let signature = mine_node::wallet::signature_from_der(&bytes(signature)?)
            .ok_or_else(|| "not a signature".to_string())?;
        Ok(hex(&mine_node::types::Call::AddOwner {
            owner: mine_kernel::Owner::Passkey(pk),
            expires,
            accept: mine_node::wallet::Accept::Passkey {
                auth_data: bytes(auth_data)?,
                client_data: bytes(client_data)?,
                signature: signature.to_vec(),
            },
        }
        .encode()))
    }

    /// Whether `account` (hex) exists, with its nonce, from a gateway's `read` of its leaf,
    /// proven under a root this session verified: `{"status":"proven","height":…,"exists":…,
    /// "nonce":…}`, or `later`, `stale` or `bad` as [`Page::read_keys`] answers.
    pub fn read_account(&mut self, account: &str, reply: &str) -> String {
        let status = |s: &str| ("status", Json::from(s));
        let out = (|| -> Result<Json, String> {
            let leaf_key = mine_node::exec::account_key(&key(account)?);
            let reply = Json::parse(reply).map_err(|_| "not JSON".to_string())?;
            let reply = mine_light::mining::Reply::parse(&reply, &leaf_key)?;
            use crate::session::mining::Read;
            Ok(
                match self.0.read_mining(
                    reply.height,
                    &leaf_key,
                    reply.leaf.as_deref(),
                    &reply.proof,
                ) {
                    Read::Proven { leaf, height } => {
                        let nonce = match &leaf {
                            None => 0,
                            Some(bytes) => {
                                mine_node::kcodec::read_account(bytes)
                                    .ok_or_else(|| "the leaf is not an account".to_string())?
                                    .nonce
                            }
                        };
                        Json::obj([
                            status("proven"),
                            ("height", Json::Int(height as i64)),
                            ("exists", Json::Bool(leaf.is_some())),
                            ("nonce", Json::Int(nonce as i64)),
                        ])
                    }
                    Read::Later => Json::obj([status("later")]),
                    Read::Stale { height, top } => Json::obj([
                        status("stale"),
                        ("height", Json::Int(height as i64)),
                        ("top", Json::Int(top as i64)),
                    ]),
                    Read::Bad(e) => Json::obj([status("bad"), ("error", Json::from(e))]),
                },
            )
        })();
        out.unwrap_or_else(|e| Json::obj([status("bad"), ("error", Json::from(e))]))
            .canonical()
    }

    /// Whether a transaction with an owner's proof (hex) would be taken by a chain whose anchor
    /// is `anchor` and that lists `origin` for the rpId `rp_id`: the node's own check of the
    /// proof, run in the page. Empty if it would; otherwise the refusal's code. A page runs it
    /// on the first assertion a new passkey makes, before the account is used for anything, so
    /// that a browser or a password manager that writes `clientDataJSON` in another shape is
    /// found before an account is made that nothing could ever sign for.
    pub fn check_owner_tx(anchor: &str, tx: &str, rp_id: &str, origin: &str) -> String {
        let checked = (|| -> Result<(), &'static str> {
            let anchor = parse_hex(anchor)
                .and_then(|bytes| mine_light::light::Anchor::decode(&bytes))
                .ok_or("wallet/BadProof")?;
            let tx = parse_hex(tx)
                .as_deref()
                .and_then(mine_node::types::Tx::decode)
                .ok_or("wallet/BadProof")?;
            let rules = mine_node::wallet::WalletRules {
                rp_ids: vec![rp_id.to_string()],
                origins: vec![(0, origin.to_string())],
                uv_required: true,
            };
            tx.check(&anchor.chain_id, &rules)
        })();
        checked.err().unwrap_or_default().to_string()
    }

    /// The key of the leaf of `account` (hex), hex.
    pub fn account_leaf_of(account: &str) -> Result<String, String> {
        Ok(hex(&mine_node::exec::account_key(&key(account)?)))
    }

    /// The key of the leaf that holds the owners and session keys of `account` (hex), hex.
    pub fn keys_leaf_of(account: &str) -> Result<String, String> {
        Ok(hex(&mine_node::exec::keys_key(&key(account)?)))
    }

    /// The owners and session keys of `account`, from a gateway's `read` of its ring's leaf,
    /// proven under a root this session verified. The answer's `status` is `proven` with
    /// `height`, `exists` (whether the account has a ring), `owners` (as a gateway's `account`
    /// answer gives them) and `keys`; `later`; `stale`; or `bad` with `error`.
    pub fn read_keys(&mut self, account: &str, reply: &str) -> String {
        let status = |s: &str| ("status", Json::from(s));
        let out = (|| -> Result<Json, String> {
            let leaf_key = mine_node::exec::keys_key(&key(account)?);
            let reply = Json::parse(reply).map_err(|_| "not JSON".to_string())?;
            let reply = mine_light::mining::Reply::parse(&reply, &leaf_key)?;
            use crate::session::mining::Read;
            Ok(
                match self.0.read_mining(
                    reply.height,
                    &leaf_key,
                    reply.leaf.as_deref(),
                    &reply.proof,
                ) {
                    Read::Proven { leaf, height } => {
                        let ring = crate::session::ring_json(leaf.as_deref())
                            .ok_or_else(|| "the leaf is not a ring".to_string())?;
                        let field = |k: &str| ring.get(k).cloned().unwrap_or(Json::Null);
                        Json::obj([
                            status("proven"),
                            ("height", Json::Int(height as i64)),
                            ("exists", field("exists")),
                            ("keys", field("keys")),
                            ("owners", field("owners")),
                        ])
                    }
                    Read::Later => Json::obj([status("later")]),
                    Read::Stale { height, top } => Json::obj([
                        status("stale"),
                        ("height", Json::Int(height as i64)),
                        ("top", Json::Int(top as i64)),
                    ]),
                    Read::Bad(e) => Json::obj([status("bad"), ("error", Json::from(e))]),
                },
            )
        })();
        out.unwrap_or_else(|e| Json::obj([status("bad"), ("error", Json::from(e))]))
            .canonical()
    }
}

/// The calls only an owner may send, as hex for a page to have signed, and what a passkey and a
/// secret phrase are in bytes. Nothing here touches a session.
pub mod owner {
    use super::key;
    use mine_core::{hex, parse_hex, Json};
    use mine_kernel::{AccountId, Authority, KeyGrant, TxBody};
    use mine_node::{types::Call, wallet};

    /// A call from its hex.
    pub fn call(text: &str) -> Result<Call, String> {
        parse_hex(text)
            .as_deref()
            .and_then(Call::decode)
            .ok_or_else(|| "not a call".to_string())
    }

    /// What a tracked transaction of this call is named.
    pub fn kind(call: &Call) -> &'static str {
        match call {
            Call::Kernel(TxBody::Authorise { .. }) => "authorise",
            Call::Kernel(TxBody::RevokeKey { .. }) => "revoke",
            Call::Kernel(TxBody::Stake { .. }) => "stake",
            Call::Kernel(TxBody::Unstake { .. }) => "unstake",
            Call::Kernel(TxBody::Transfer { .. }) => "transfer",
            Call::Kernel(TxBody::ArtMint { .. }) => "artMint",
            Call::Kernel(TxBody::ArtBurn { .. }) => "artBurn",
            Call::Kernel(TxBody::ArtList { .. }) => "artList",
            Call::Kernel(TxBody::ArtListCurvePlus { .. }) => "artListCurvePlus",
            Call::Kernel(TxBody::ArtUnlist { .. }) => "artUnlist",
            Call::Kernel(TxBody::ArtBuy { .. }) => "artBuy",
            _ => "owner",
        }
    }

    fn kernel(body: TxBody) -> String {
        hex(&Call::Kernel(body).encode())
    }

    fn grant(
        session: &str,
        scope: u8,
        limit: &str,
        tips: &str,
        expires: u64,
    ) -> Result<KeyGrant, String> {
        Ok(KeyGrant {
            key: AccountId(key(session)?),
            scope,
            limit: limit.parse().map_err(|_| "not an amount".to_string())?,
            tips: tips.parse().map_err(|_| "not an amount".to_string())?,
            expires,
        })
    }

    fn owner_of(text: &str) -> Result<mine_kernel::Owner, String> {
        parse_hex(text)
            .as_deref()
            .and_then(wallet::owner_of)
            .ok_or_else(|| "an owner is 32 bytes (a plain key) or 33 (a passkey)".to_string())
    }

    /// Authorise a session key at once.
    pub fn authorise(
        session: &str,
        scope: u8,
        limit: &str,
        tips: &str,
        expires: u64,
    ) -> Result<String, String> {
        Ok(kernel(TxBody::Authorise {
            by: Authority::AccountKey,
            grant: grant(session, scope, limit, tips, expires)?,
        }))
    }

    /// Authorise a session key after the wait, on any terms.
    pub fn authorise_later(
        session: &str,
        scope: u8,
        limit: &str,
        tips: &str,
        expires: u64,
    ) -> Result<String, String> {
        Ok(kernel(TxBody::AuthoriseLater {
            grant: grant(session, scope, limit, tips, expires)?,
        }))
    }

    /// Revoke a session key.
    pub fn revoke(session: &str) -> Result<String, String> {
        Ok(kernel(TxBody::RevokeKey {
            by: Authority::AccountKey,
            key: AccountId(key(session)?),
        }))
    }

    /// Ask for an owner to be removed.
    pub fn remove_owner(owner: &str) -> Result<String, String> {
        Ok(kernel(TxBody::RemoveOwner {
            owner: owner_of(owner)?,
        }))
    }

    /// Cancel the waiting change.
    pub fn cancel() -> String {
        kernel(TxBody::CancelOwnerChange)
    }

    /// Stake MINE with no term.
    pub fn stake(amount: &str) -> Result<String, String> {
        Ok(kernel(TxBody::Stake {
            amount: amount.parse().map_err(|_| "not an amount".to_string())?,
            months: 0,
        }))
    }

    /// Give notice to unstake.
    pub fn unstake(amount: &str) -> Result<String, String> {
        Ok(kernel(TxBody::Unstake {
            amount: amount.parse().map_err(|_| "not an amount".to_string())?,
        }))
    }

    /// Send MINE. Only a plain key may.
    pub fn transfer(to: &str, amount: &str) -> Result<String, String> {
        Ok(kernel(TxBody::Transfer {
            to: AccountId(key(to)?),
            asset: mine_kernel::Asset::Mine,
            amount: amount.parse().map_err(|_| "not an amount".to_string())?,
            tag: 0,
        }))
    }

    /// Blind-mint `count` editions on curated ART release `release`.
    pub fn art_mint(release: u32, count: u8, max_cost: &str) -> Result<String, String> {
        Ok(kernel(TxBody::ArtMint {
            release,
            count,
            max_cost: max_cost.trim().parse().map_err(|_| "not an amount".to_string())?,
        }))
    }

    /// Burn an owned ART edition back to the curve reserve.
    pub fn art_burn(release: u32, serial: u32, min_proceeds: &str) -> Result<String, String> {
        Ok(kernel(TxBody::ArtBurn {
            release,
            serial,
            min_proceeds: min_proceeds
                .trim()
                .parse()
                .map_err(|_| "not an amount".to_string())?,
        }))
    }

    /// List an owned ART edition at a fixed MINE ask.
    pub fn art_list_fixed(release: u32, serial: u32, ask: &str) -> Result<String, String> {
        Ok(kernel(TxBody::ArtList {
            release,
            serial,
            ask: ask.trim().parse().map_err(|_| "not an amount".to_string())?,
        }))
    }

    /// List an owned ART edition at `current_curve_sell_bid + premium`.
    pub fn art_list_curve_plus(
        release: u32,
        serial: u32,
        premium: &str,
    ) -> Result<String, String> {
        Ok(kernel(TxBody::ArtListCurvePlus {
            release,
            serial,
            premium: premium.trim().parse().map_err(|_| "not an amount".to_string())?,
        }))
    }

    /// Cancel an active ART P2P listing.
    pub fn art_unlist(release: u32, serial: u32) -> String {
        kernel(TxBody::ArtUnlist { release, serial })
    }

    /// Submit a secondary P2P buy bid on a listed ART edition.
    pub fn art_buy(release: u32, serial: u32, max_price: &str) -> Result<String, String> {
        Ok(kernel(TxBody::ArtBuy {
            release,
            serial,
            max_price: max_price
                .trim()
                .parse()
                .map_err(|_| "not an amount".to_string())?,
        }))
    }

    fn stake_token(text: &str) -> Result<mine_kernel::StakeToken, String> {
        match text.trim().to_ascii_uppercase().as_str() {
            "MINE" => Ok(mine_kernel::StakeToken::Mine),
            "EDGE" => Ok(mine_kernel::StakeToken::Edge),
            "SWAP" | "PERP" => Ok(mine_kernel::StakeToken::Perp),
            "RAKE" => Ok(mine_kernel::StakeToken::Rake),
            "MYTH" => Ok(mine_kernel::StakeToken::Myth),
            "ART" => Ok(mine_kernel::StakeToken::Art),
            "MEME" => Ok(mine_kernel::StakeToken::Meme),
            "ODDS" => Ok(mine_kernel::StakeToken::Odds),
            _ => Err("unknown stake token".to_string()),
        }
    }

    fn side(text: &str) -> Result<mine_kernel::Side, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "buy" => Ok(mine_kernel::Side::Buy),
            "sell" => Ok(mine_kernel::Side::Sell),
            _ => Err("not a side: buy or sell".to_string()),
        }
    }

    /// Lock MINE or a drop token in unified vote-escrow (`VeLock`).
    pub fn ve_lock(
        token: &str,
        amount: &str,
        months: u8,
        auto_extend: bool,
    ) -> Result<String, String> {
        Ok(kernel(TxBody::VeLock {
            token: stake_token(token)?,
            amount: amount.trim().parse().map_err(|_| "not an amount".to_string())?,
            months,
            auto_extend,
        }))
    }

    /// Extend an existing vote-escrow lock (`VeExtend`).
    pub fn ve_extend(token: &str, months: u8) -> Result<String, String> {
        Ok(kernel(TxBody::VeExtend {
            token: stake_token(token)?,
            months,
        }))
    }

    /// Toggle `auto_extend` on an existing vote-escrow lock (`VeSetAutoExtend`).
    pub fn ve_set_auto_extend(token: &str, enabled: bool) -> Result<String, String> {
        Ok(kernel(TxBody::VeSetAutoExtend {
            token: stake_token(token)?,
            enabled,
        }))
    }

    /// Withdraw principal from an expired vote-escrow lock (`VeWithdraw`).
    pub fn ve_withdraw(token: &str) -> Result<String, String> {
        Ok(kernel(TxBody::VeWithdraw {
            token: stake_token(token)?,
        }))
    }

    /// Claim accrued MINE fees from a vote-escrow lock (`VeClaim`).
    pub fn ve_claim(token: &str) -> Result<String, String> {
        Ok(kernel(TxBody::VeClaim {
            token: stake_token(token)?,
        }))
    }

    /// Open a canonical `07 MEME` English ticker auction (`MemeOpenAuction`).
    pub fn meme_open_auction(ticker: &str, opening_bid_wei: &str) -> Result<String, String> {
        Ok(kernel(TxBody::MemeOpenAuction {
            ticker: ticker.trim().to_string(),
            opening_bid_wei: opening_bid_wei
                .trim()
                .parse()
                .map_err(|_| "not an amount".to_string())?,
        }))
    }

    /// Place a higher bid on an open canonical `07 MEME` ticker auction (`MemeBid`).
    pub fn meme_bid(ticker: &str, bid_wei: &str) -> Result<String, String> {
        Ok(kernel(TxBody::MemeBid {
            ticker: ticker.trim().to_string(),
            bid_wei: bid_wei
                .trim()
                .parse()
                .map_err(|_| "not an amount".to_string())?,
        }))
    }

    /// Permissionlessly finalize an expired `07 MEME` ticker auction (`MemeFinalizeAuction`).
    pub fn meme_finalize_auction(ticker: &str) -> String {
        kernel(TxBody::MemeFinalizeAuction {
            ticker: ticker.trim().to_string(),
        })
    }

    /// Buy or sell a canonical `07 MEME` ticker on its locked bonding curve (`MemeTickerSwap`).
    pub fn meme_ticker_swap(
        ticker: &str,
        way: &str,
        amount: &str,
        min_out: &str,
    ) -> Result<String, String> {
        Ok(kernel(TxBody::MemeTickerSwap {
            ticker: ticker.trim().to_string(),
            side: side(way)?,
            amount: amount.trim().parse().map_err(|_| "not an amount".to_string())?,
            min_out: min_out
                .trim()
                .parse()
                .map_err(|_| "not an amount".to_string())?,
        }))
    }

    fn passkey(pk: &str) -> Result<wallet::PasskeyKey, String> {
        parse_hex(pk)
            .and_then(|b| b.try_into().ok())
            .filter(|pk| wallet::passkey_key(pk).is_some())
            .ok_or_else(|| "not a passkey's key".to_string())
    }

    /// The account a passkey names by itself, hex.
    pub fn passkey_account(pk: &str) -> Result<String, String> {
        Ok(hex(&wallet::passkey_account(&passkey(pk)?)))
    }

    /// A passkey's compressed key, hex, from what the browser gave at its making:
    /// `getPublicKey()`'s bytes or the attestation object.
    pub fn passkey_key(from_browser: &str) -> Result<String, String> {
        parse_hex(from_browser)
            .as_deref()
            .and_then(wallet::passkey_from_browser)
            .map(|pk| hex(&pk))
            .ok_or_else(|| "no P-256 key in what the browser gave".to_string())
    }

    /// The keys an assertion could be a passkey's, as a JSON array of hex: at most two.
    pub fn passkey_candidates(
        auth_data: &str,
        client_data: &str,
        signature: &str,
    ) -> Result<String, String> {
        let bytes = |text: &str| parse_hex(text).ok_or_else(|| "not hex".to_string());
        let signature = wallet::signature_from_der(&bytes(signature)?)
            .ok_or_else(|| "not a signature".to_string())?;
        let keys = wallet::recover(&bytes(auth_data)?, &bytes(client_data)?, &signature);
        Ok(Json::Arr(keys.iter().map(|k| Json::from(hex(k))).collect()).canonical())
    }

    /// Twelve words for 16 bytes, hex.
    pub fn phrase_words(entropy: &str) -> Result<String, String> {
        let entropy: [u8; 16] = parse_hex(entropy)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| "a phrase is made of 16 bytes".to_string())?;
        Ok(crate::phrase::words(&entropy))
    }

    /// The 32 bytes of the plain key twelve words are, hex, or why they are not a phrase.
    pub fn phrase_key(words: &str) -> Result<String, String> {
        crate::phrase::key(words)
            .map(|k| hex(&k))
            .map_err(str::to_string)
    }
}
