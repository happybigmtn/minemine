//! An owner's proof: what the node checks before it tells the kernel which owner signed
//! (`docs/build/WALLET.md`; the kernel's `owners.rs`).
//!
//! An owner is a plain ed25519 key or a passkey. A plain key signs the owner's bytes under the
//! namespace `DRAUPNIR_OWNER`. A passkey signs what a browser's `navigator.credentials.get`
//! makes of them: a WebAuthn assertion whose challenge is the hash of the same bytes. All of
//! this is consensus code: two nodes must agree on every byte string anyone can craft, so there
//! is no parser here. `clientDataJSON` is compared with the bytes a browser must emit
//! ([`check_client_data`]).
use crate::types::{dec, Key};
use commonware_cryptography::{ed25519, Hasher, Sha256, Verifier as _};
use commonware_utils::union_unique;
use p256::ecdsa::{signature::hazmat::PrehashVerifier, Signature, VerifyingKey};

/// The namespace an owner signs under: never an ordinary transaction's.
pub const OWNER_NAMESPACE: &[u8] = b"DRAUPNIR_OWNER";
/// The namespace a passkey account's id is hashed under.
pub const PASSKEY_NAMESPACE: &[u8] = b"DRAUPNIR_PASSKEY";
/// The byte that says a transaction carries an owner's proof, where a call's tag would be. No
/// call has this tag, and it is not the session key's mark.
pub const OWNER_MARK: u8 = 0x21;
/// The tag of a plain key's proof.
pub const PROOF_KEY: u8 = 1;
/// The tag of a passkey's proof.
pub const PROOF_PASSKEY: u8 = 2;

/// The fewest bytes of authenticator data an assertion has: the rpId's hash, the flags and the
/// counter.
pub const AUTH_DATA_MIN: usize = 37;
/// The most bytes of authenticator data taken. Nothing the page asks for adds extension data.
pub const AUTH_DATA_MAX: usize = 256;
/// The most bytes of `clientDataJSON` taken.
pub const CLIENT_DATA_MAX: usize = 1024;
/// The most rpIds and the most origins a chain may list.
pub const LIST_MAX: usize = 16;

/// The passkey's P-256 public key in SEC1 compressed form.
pub type PasskeyKey = [u8; 33];

/// Which sites' passkeys may own an account, fixed at genesis and part of the hash of the
/// rules. An origin is compared byte for byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletRules {
    /// The rpIds whose passkeys are taken.
    pub rp_ids: Vec<String>,
    /// The origins an assertion may come from, each with the index of its rpId.
    pub origins: Vec<(u8, String)>,
    /// Whether the authenticator must have verified the user (a fingerprint, a face, a PIN).
    pub uv_required: bool,
}

impl WalletRules {
    /// The settled rules: passkeys of `prrp.fun`, signed for at `https://prrp.fun`, with the
    /// user verified.
    pub fn settled() -> WalletRules {
        WalletRules {
            rp_ids: vec!["prrp.fun".into()],
            origins: vec![(0, "https://prrp.fun".into())],
            uv_required: true,
        }
    }

    /// The rules from `rpId=origin` pairs such as `localhost=http://localhost:5173`, for a
    /// network that is not served from the settled site.
    pub fn parse(text: &str) -> Result<WalletRules, String> {
        let mut rules = WalletRules {
            rp_ids: Vec::new(),
            origins: Vec::new(),
            uv_required: true,
        };
        for part in text.split(',').filter(|p| !p.is_empty()) {
            let (rp, origin) = part
                .split_once('=')
                .ok_or(format!("no origin in {part}"))?;
            let index = match rules.rp_ids.iter().position(|known| known == rp) {
                Some(index) => index,
                None => {
                    rules.rp_ids.push(rp.to_string());
                    rules.rp_ids.len() - 1
                }
            };
            rules.origins.push((index as u8, origin.to_string()));
        }
        rules.check()?;
        Ok(rules)
    }

    /// Why these rules cannot begin a chain, if they cannot. An origin is written into
    /// `clientDataJSON` between quotes, so one that would need escaping there is not allowed:
    /// the comparison is of bytes.
    pub fn check(&self) -> Result<(), String> {
        if self.rp_ids.len() > LIST_MAX || self.origins.len() > LIST_MAX {
            return Err("too many rpIds or origins".into());
        }
        for (i, rp) in self.rp_ids.iter().enumerate() {
            if rp.is_empty() || self.rp_ids[..i].contains(rp) {
                return Err(format!("the rpId {rp:?} is empty or listed twice"));
            }
        }
        for (i, (rp, origin)) in self.origins.iter().enumerate() {
            let plain = origin
                .bytes()
                .all(|b| (0x21..0x7f).contains(&b) && b != b'"' && b != b'\\');
            if *rp as usize >= self.rp_ids.len()
                || origin.is_empty()
                || !plain
                || self.origins[..i].iter().any(|(_, known)| known == origin)
            {
                return Err(format!(
                    "the origin {origin:?} names no rpId, is not plain ASCII or is listed twice"
                ));
            }
        }
        Ok(())
    }
}

/// An owner's proof, as a transaction carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proof {
    /// A plain key: the transaction's 64-byte signature is its ed25519 signature under
    /// `DRAUPNIR_OWNER`.
    Key {
        /// The key.
        pk: Key,
    },
    /// A passkey: the transaction's 64-byte signature is the assertion's ECDSA signature as
    /// `r ‖ s`, with `s` in the lower half.
    Passkey {
        /// The passkey's public key.
        pk: PasskeyKey,
        /// The assertion's authenticator data.
        auth_data: Vec<u8>,
        /// The assertion's `clientDataJSON`.
        client_data: Vec<u8>,
    },
}

/// Why an owner's proof was not taken. Each is a code a gateway answers with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The proof's sizes are out of range, or its key is not a key.
    BadProof,
    /// The authenticator data is for an rpId the chain does not list.
    WrongRp,
    /// The authenticator did not say the user was present.
    NoPresence,
    /// The authenticator did not say it verified the user.
    NoVerification,
    /// `clientDataJSON` is not in the form a browser emits for an assertion.
    BadClientData,
    /// The challenge is not the hash of this transaction's bytes.
    BadChallenge,
    /// The assertion was made at an origin the chain does not list for the rpId, or from a
    /// frame embedded in another site.
    BadOrigin,
    /// The signature's `s` is in the upper half.
    HighS,
    /// The signature does not verify.
    BadSignature,
}

impl Refused {
    /// The refusal's code.
    pub fn code(self) -> &'static str {
        match self {
            Refused::BadProof => "wallet/BadProof",
            Refused::WrongRp => "wallet/WrongRp",
            Refused::NoPresence => "wallet/NoPresence",
            Refused::NoVerification => "wallet/NoVerification",
            Refused::BadClientData => "wallet/BadClientData",
            Refused::BadChallenge => "wallet/BadChallenge",
            Refused::BadOrigin => "wallet/BadOrigin",
            Refused::HighS => "wallet/HighS",
            Refused::BadSignature => "wallet/BadSignature",
        }
    }

    /// Every refusal with what it means.
    pub const ALL: [(Refused, &'static str); 9] = [
        (Refused::BadProof, "An owner's proof is out of range: the authenticator data is not 37 to 256 bytes, clientDataJSON is empty or over 1,024 bytes, or the key is not a key."),
        (Refused::WrongRp, "The assertion is for an rpId the chain does not list."),
        (Refused::NoPresence, "The authenticator did not say the user was present."),
        (Refused::NoVerification, "The authenticator did not say it verified the user."),
        (Refused::BadClientData, "clientDataJSON is not in the form a browser emits for an assertion."),
        (Refused::BadChallenge, "The assertion's challenge is not the hash of this transaction's bytes: it was made for another call, nonce, account or chain."),
        (Refused::BadOrigin, "The assertion was made at an origin the chain does not list for its rpId, or in a frame embedded in another site."),
        (Refused::HighS, "The signature's s is in the upper half of the curve's order."),
        (Refused::BadSignature, "The owner's signature does not verify."),
    ];
}

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(Sha256::hash(parts).as_ref());
    out
}

/// The account a passkey names by itself: the hash of its public key under a namespace of its
/// own. Nobody holds an ed25519 key for it, and nothing but the key is in it: no credential id,
/// no rpId. So nobody can make this account's first owner anything but this passkey.
pub fn passkey_account(pk: &PasskeyKey) -> Key {
    sha256(&[&union_unique(PASSKEY_NAMESPACE, pk)])
}

/// The WebAuthn challenge for an owner's bytes: the hash of those bytes under the owner's
/// namespace, which is what a plain key signs.
pub fn challenge(owner_bytes: &[u8]) -> [u8; 32] {
    sha256(&[&union_unique(OWNER_NAMESPACE, owner_bytes)])
}

/// 32 bytes as base64url without padding (RFC 4648, section 5): 43 characters.
pub fn base64url(bytes: &[u8; 32]) -> [u8; 43] {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = [0u8; 43];
    let mut at = 0;
    for chunk in bytes.chunks(3) {
        let n = match chunk {
            [a, b, c] => u32::from(*a) << 16 | u32::from(*b) << 8 | u32::from(*c),
            [a, b] => u32::from(*a) << 16 | u32::from(*b) << 8,
            [a] => u32::from(*a) << 16,
            _ => 0,
        };
        for i in 0..=chunk.len() {
            out[at] = ALPHABET[(n >> (18 - 6 * i) & 63) as usize];
            at += 1;
        }
    }
    out
}

/// Takes `prefix` off the front of `rest`, or says it is not there.
fn eat<'a>(rest: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    rest.strip_prefix(prefix)
}

/// Whether `clientDataJSON` is what a browser emits for an assertion over `challenge` made at
/// one of `origins`, from a page that is not embedded in another site.
///
/// WebAuthn fixes the serialisation (Level 3, 5.8.1.1): the members `type`, `challenge`,
/// `origin` and `crossOrigin` first and in that order, with no whitespace. So nothing is
/// parsed. The grammar, in full:
///
/// ```text
/// clientDataJSON = head ( "}" / cross ( "}" / "," rest ) )
/// head  = %s"{\"type\":\"webauthn.get\",\"challenge\":\"" challenge %s"\",\"origin\":\"" origin %s"\""
/// cross = %s",\"crossOrigin\":false"
/// rest  = 1*OCTET            ; does not begin %s"\"topOrigin\"", and its last octet is "}"
/// ```
///
/// `challenge` is exactly the 43 characters of base64url for the expected 32 bytes, and
/// `origin` is exactly one of the listed origins. Whatever follows `cross` is the browser's
/// (Chromium adds a member there) and decides nothing: the signature covers every byte, and
/// nothing a page controls is written after the origin. A form with no `crossOrigin` ends at
/// once, so no later member can say it was true.
pub fn check_client_data<'a>(
    client_data: &[u8],
    challenge: &[u8; 32],
    origins: impl Iterator<Item = &'a str>,
) -> Result<(), Refused> {
    let rest = eat(client_data, b"{\"type\":\"webauthn.get\",\"challenge\":\"")
        .ok_or(Refused::BadClientData)?;
    let (given, rest) = rest.split_at_checked(43).ok_or(Refused::BadClientData)?;
    let rest = eat(rest, b"\",\"origin\":\"").ok_or(Refused::BadClientData)?;
    if given != base64url(challenge) {
        return Err(Refused::BadChallenge);
    }
    // An origin holds no quote, so at most one listed origin is followed by the closing one.
    let rest = origins
        .filter_map(|origin| eat(eat(rest, origin.as_bytes())?, b"\""))
        .next()
        .ok_or(Refused::BadOrigin)?;
    if rest == b"}" {
        return Ok(());
    }
    if rest.starts_with(b",\"crossOrigin\":true") {
        return Err(Refused::BadOrigin);
    }
    let rest = eat(rest, b",\"crossOrigin\":false").ok_or(Refused::BadClientData)?;
    if rest == b"}" {
        return Ok(());
    }
    let rest = eat(rest, b",").ok_or(Refused::BadClientData)?;
    if rest.starts_with(b"\"topOrigin\"") {
        return Err(Refused::BadOrigin);
    }
    if rest.len() < 2 || rest.last() != Some(&b'}') {
        return Err(Refused::BadClientData);
    }
    Ok(())
}

/// Whether a passkey's public key is one: 33 bytes that are the compressed form of a point on
/// P-256.
pub fn passkey_key(pk: &PasskeyKey) -> Option<VerifyingKey> {
    if pk[0] != 2 && pk[0] != 3 {
        return None;
    }
    VerifyingKey::from_sec1_bytes(pk).ok()
}

/// Checks a WebAuthn assertion by the passkey `pk` over `challenge`. The checks, in order; the
/// first that fails refuses.
///
/// 1. The sizes; `pk` is a point on the curve.
/// 2. The authenticator data begins with the hash of a listed rpId.
/// 3. The user was present (flag bit 0), and verified (bit 2) if the rules ask.
/// 4. `clientDataJSON` is an assertion's, over this challenge, from a listed origin of that
///    rpId, not embedded ([`check_client_data`]).
/// 5. `r` and `s` are in range and `s` is in the lower half, so a signature has one encoding.
/// 6. ECDSA over P-256 with SHA-256 verifies over `authData ‖ SHA-256(clientDataJSON)`.
///
/// Not checked, on purpose: the counter (synced passkeys report 0), the flags BE, BS, AT and
/// ED, attestation (never asked for), and the user handle.
pub fn check_assertion(
    rules: &WalletRules,
    pk: &PasskeyKey,
    challenge: &[u8; 32],
    auth_data: &[u8],
    client_data: &[u8],
    signature: &[u8],
) -> Result<(), Refused> {
    if !(AUTH_DATA_MIN..=AUTH_DATA_MAX).contains(&auth_data.len())
        || client_data.is_empty()
        || client_data.len() > CLIENT_DATA_MAX
    {
        return Err(Refused::BadProof);
    }
    let key = passkey_key(pk).ok_or(Refused::BadProof)?;
    let rp = rules
        .rp_ids
        .iter()
        .position(|rp| sha256(&[rp.as_bytes()]) == auth_data[..32])
        .ok_or(Refused::WrongRp)?;
    let flags = auth_data[32];
    if flags & 1 == 0 {
        return Err(Refused::NoPresence);
    }
    if rules.uv_required && flags & 4 == 0 {
        return Err(Refused::NoVerification);
    }
    let origins = rules
        .origins
        .iter()
        .filter(|(index, _)| *index as usize == rp)
        .map(|(_, origin)| origin.as_str());
    check_client_data(client_data, challenge, origins)?;
    let signature = Signature::from_slice(signature).map_err(|_| Refused::BadSignature)?;
    if signature.normalize_s() != signature {
        return Err(Refused::HighS);
    }
    let signed = sha256(&[auth_data, &sha256(&[client_data])]);
    key.verify_prehash(&signed, &signature)
        .map_err(|_| Refused::BadSignature)
}

/// Checks a plain key's signature over an owner's bytes.
pub fn check_key(pk: &Key, owner_bytes: &[u8], signature: &[u8]) -> Result<(), Refused> {
    let key = dec::<ed25519::PublicKey>(pk).ok_or(Refused::BadProof)?;
    let signature = dec::<ed25519::Signature>(signature).ok_or(Refused::BadSignature)?;
    if key.verify(OWNER_NAMESPACE, owner_bytes, &signature) {
        Ok(())
    } else {
        Err(Refused::BadSignature)
    }
}
