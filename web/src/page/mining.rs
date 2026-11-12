//! Mining from a browser tab as a page calls it (`session::mining`): text in, JSON as text out.
use super::{signed, Page};
use crate::session::mining::{self, Read};
use mine_core::{hex, parse_hex, Json};

fn bytes(text: &str, what: &str) -> Result<Vec<u8>, String> {
    parse_hex(text).ok_or_else(|| format!("{what} is not hex"))
}

impl Page {
    /// A signed claim of minute `minute` with the commitment (hex) to the piece's result.
    pub fn claim(&mut self, minute: u64, commitment: &str) -> Result<String, String> {
        let commitment = bytes(commitment, "the commitment")?
            .try_into()
            .map_err(|_| "the commitment is not 32 bytes".to_string())?;
        Ok(signed(self.0.claim(minute, commitment)))
    }

    /// A signed answer to the lot of `hour`: the picked minutes (hex, one byte each, in the lot's
    /// order), and their results and proofs (hex, 256 bytes each, in the same order).
    pub fn answer(
        &mut self,
        hour: u64,
        minutes: &str,
        outputs: &str,
        proofs: &str,
    ) -> Result<String, String> {
        let proven = mining::proven(
            &bytes(minutes, "the minutes")?,
            &bytes(outputs, "the results")?,
            &bytes(proofs, "the proofs")?,
        )?;
        Ok(signed(self.0.answer(hour, proven)))
    }

    /// The key (hex) of a mining leaf: `opened` (a minute's opening, by minute), `hour` (by hour)
    /// or `claims` (this account's claims of an hour, by hour).
    pub fn mining_key(&self, kind: &str, number: u64) -> Result<String, String> {
        Ok(hex(&self.key_of(kind, number)?))
    }

    fn key_of(&self, kind: &str, number: u64) -> Result<Vec<u8>, String> {
        Ok(match kind {
            "opened" => mining::minute_key(number),
            "hour" => mining::hour_leaf_key(number),
            "claims" => mining::account_claims_key(number, &self.0.address()),
            _ => return Err(format!("no mining leaf {kind}")),
        })
    }

    /// A gateway's answer to `read` of the mining leaf `kind` `number`, held against the root
    /// this session verified at the answer's height. Returns `{"status":"proven","leaf":…}` with
    /// the leaf decoded (`null` when there is none), `{"status":"later"}` when that height is not
    /// verified yet, or `{"status":"bad","error":…}`.
    pub fn read_mining(&mut self, kind: &str, number: u64, reply: &str) -> String {
        let status = |s: &str| ("status", Json::from(s));
        let out = (|| -> Result<Json, String> {
            let key = self.key_of(kind, number)?;
            let reply = Json::parse(reply).map_err(|_| "not JSON".to_string())?;
            if reply.get("key").and_then(Json::as_str).and_then(parse_hex) != Some(key.clone()) {
                return Err("the answer is for another leaf".into());
            }
            let height = reply
                .get("height")
                .and_then(Json::as_int)
                .ok_or("the answer has no height")? as u64;
            let leaf = match reply.get("leaf") {
                None | Some(Json::Null) => None,
                Some(l) => Some(bytes(l.as_str().unwrap_or(""), "the leaf")?),
            };
            let proof = bytes(
                reply.get("proof").and_then(Json::as_str).unwrap_or(""),
                "the proof",
            )?;
            Ok(
                match self.0.read_mining(height, &key, leaf.as_deref(), &proof) {
                    Read::Proven(leaf) => Json::obj([
                        status("proven"),
                        ("height", Json::Int(height as i64)),
                        ("leaf", mining::decode(kind, leaf.as_deref())?),
                    ]),
                    Read::Later => Json::obj([status("later")]),
                    Read::Bad(e) => Json::obj([status("bad"), ("error", Json::from(e))]),
                },
            )
        })();
        out.unwrap_or_else(|e| Json::obj([status("bad"), ("error", Json::from(e))]))
            .canonical()
    }
}
