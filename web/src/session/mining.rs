//! Mining from a browser tab (`docs/build/WEBMINE.md`): the two transactions a miner sends, signed
//! by the session that already holds the account's key (or its outside signer), and the mining
//! leaves a miner reads, checked under a certified root.
//!
//! The work itself is not here: a Web Worker does the piece with the chain's own arithmetic
//! (`client/webmine`) and hands back only the result's commitment, or the picked results and their
//! proofs. The worker never sees the key.
//!
//! A miner reads a leaf with a gateway's one-shot `read`, which carries a proof at the gateway's
//! head. [`Session::read_mining`] holds that proof against the root this session verified at the
//! same height, so a minute's opening, an hour's beacon and the account's claims are proven, not
//! a gateway's word. A read from a height the session has not yet verified is answered `later`.
use super::{Session, Signed};
use draupnir_mining::{entropy::vdf::Elem, minute::Proven};
use mine_core::{hex, Hash, Json};
use mine_gateway::light::LightError;
use mine_node::{
    mining::{claims_key, hour_key, opened_key, Claims, Hour, Opened},
    types::Call,
};

/// What a proven read gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// The leaf, or none, proven under the root this session verified at the read's height.
    Proven(Option<Vec<u8>>),
    /// The session has not yet verified the read's height: ask again after the next block.
    Later,
    /// The proof does not hold, or the read is of a height the session no longer keeps.
    Bad(String),
}

/// One account's mining leaf, as JSON for the page.
fn hour_json(h: &Hour) -> Json {
    Json::obj([
        ("closed", Json::Bool(h.closed.is_some())),
        (
            "beacon",
            h.beacon.map_or(Json::Null, |b| Json::from(hex(&b.value))),
        ),
        (
            "beaconAtMs",
            h.beacon.map_or(Json::Null, |b| Json::Int(b.at_ms as i64)),
        ),
        ("done", Json::Bool(h.done)),
    ])
}

fn claims_json(c: &Claims) -> Json {
    Json::obj([
        // A u64 of bits: as a decimal, which JavaScript reads exactly with BigInt.
        ("marks", Json::from(c.marks.to_string())),
        ("minutes", Json::Int(i64::from(c.marks.count_ones()))),
        ("passed", Json::Bool(c.passed)),
    ])
}

impl Session {
    /// The claim that this account did minute `minute`'s piece, whose result hashes to
    /// `commitment`. Claims are not counted: nonce zero.
    pub fn claim(&mut self, minute: u64, commitment: Hash) -> Signed {
        self.sign(0, Call::Claim { minute, commitment }, "claim", minute)
    }

    /// This account's answer to its lot for `hour`: each picked minute, in the lot's order, with
    /// the piece's result and its proof.
    pub fn answer(&mut self, hour: u64, proven: Vec<Proven>) -> Signed {
        let call = Call::Answer {
            hour,
            account: self.address,
            proven,
        };
        self.sign(0, call, "answer", hour)
    }

    /// A leaf a gateway's `read` gave at `height`, held against the root verified there.
    pub fn read_mining(
        &mut self,
        height: u64,
        key: &[u8],
        leaf: Option<&[u8]>,
        proof: &[u8],
    ) -> Read {
        match self.light.read(height, key, leaf, proof) {
            Ok(()) => {
                self.proofs += 1;
                Read::Proven(leaf.map(<[u8]>::to_vec))
            }
            Err(LightError::NoRootAt(h)) if self.light.height().is_none_or(|top| h > top) => {
                Read::Later
            }
            Err(LightError::NoRootAt(h)) => Read::Bad(format!("no verified root kept at {h}")),
            Err(e) => {
                self.bad += 1;
                Read::Bad(format!("{e:?}"))
            }
        }
    }
}

/// The key of a minute's opening leaf.
pub fn minute_key(minute: u64) -> Vec<u8> {
    opened_key(minute)
}

/// The key of an hour's leaf.
pub fn hour_leaf_key(hour: u64) -> Vec<u8> {
    hour_key(hour)
}

/// The key of an account's claims of an hour.
pub fn account_claims_key(hour: u64, account: &[u8; 32]) -> Vec<u8> {
    claims_key(hour, account)
}

/// A mining leaf read as JSON: `opened` gives `{seed, beacon}`, `hour` gives `{closed, beacon,
/// beaconAtMs, done}`, `claims` gives `{marks, minutes, passed}`. `null` for no leaf; an error
/// for bytes that are not such a leaf.
pub fn decode(kind: &str, leaf: Option<&[u8]>) -> Result<Json, String> {
    let Some(bytes) = leaf else {
        return Ok(Json::Null);
    };
    let bad = || format!("not a {kind} leaf");
    Ok(match kind {
        "opened" => {
            let o = Opened::decode(bytes).ok_or_else(bad)?;
            Json::obj([
                ("seed", Json::from(hex(&o.seed))),
                ("beacon", Json::from(hex(&o.beacon))),
            ])
        }
        "hour" => hour_json(&Hour::decode(bytes).ok_or_else(bad)?),
        "claims" => claims_json(&Claims::decode(bytes).ok_or_else(bad)?),
        _ => return Err(format!("no leaf kind {kind}")),
    })
}

/// The proven minutes of an answer from the page's bytes: `minutes` in the lot's order, and the
/// results and the proofs, 256 bytes each, in the same order.
pub fn proven(minutes: &[u8], outputs: &[u8], proofs: &[u8]) -> Result<Vec<Proven>, String> {
    if outputs.len() != minutes.len() * 256 || proofs.len() != minutes.len() * 256 {
        return Err("a result and a proof of 256 bytes for each minute".into());
    }
    minutes
        .iter()
        .enumerate()
        .map(|(i, &minute)| {
            let at = i * 256..(i + 1) * 256;
            let elem = |b: &[u8]| Elem::from_slice(b).map_err(|_| "not an element".to_string());
            Ok(Proven {
                minute,
                output: elem(&outputs[at.clone()])?,
                proof: elem(&proofs[at])?,
            })
        })
        .collect()
}
