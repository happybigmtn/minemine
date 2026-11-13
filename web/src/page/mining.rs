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

    /// A signed first check of minute `minute`: the piece's result and its proof (hex, 256 bytes
    /// each).
    pub fn first(&mut self, minute: u64, output: &str, proof: &str) -> Result<String, String> {
        let elem = |text: &str, what: &str| {
            draupnir_mining::entropy::vdf::Elem::from_slice(&bytes(text, what)?)
                .map_err(|_| format!("{what} is not an element of the group"))
        };
        let (output, proof) = (elem(output, "the result")?, elem(proof, "the proof")?);
        Ok(signed(self.0.first(minute, output, proof)))
    }

    /// The key (hex) of a mining leaf: `opened` (a minute's opening, by minute), `hour` (by hour)
    /// `claims` (this account's claims of an hour, by hour) or `share` (this account's shares of an hour
    /// not yet final, by hour).
    pub fn mining_key(&self, kind: &str, number: u64) -> Result<String, String> {
        Ok(hex(&self.key_of(kind, number)?))
    }

    fn key_of(&self, kind: &str, number: u64) -> Result<Vec<u8>, String> {
        Ok(match kind {
            "opened" => mining::minute_key(number),
            "hour" => mining::hour_leaf_key(number),
            "claims" => mining::account_claims_key(number, &self.0.address()),
            "share" => mining::account_share_key(number, &self.0.address()),
            _ => return Err(format!("no mining leaf {kind}")),
        })
    }

    /// A gateway's answer to `read` of the mining leaf `kind` `number`, held against the root
    /// this session verified at the answer's height. Returns `{"status":"proven","leaf":…}` with
    /// the leaf decoded (`null` when there is none), `{"status":"later"}` when that height is not
    /// verified yet, `{"status":"stale","height":…,"top":…}` when it is proven well behind the
    /// newest block this session verified, or `{"status":"bad","error":…}`.
    pub fn read_mining(&mut self, kind: &str, number: u64, reply: &str) -> String {
        let status = |s: &str| ("status", Json::from(s));
        let out = (|| -> Result<Json, String> {
            let key = self.key_of(kind, number)?;
            let reply = Json::parse(reply).map_err(|_| "not JSON".to_string())?;
            let reply = mine_light::mining::Reply::parse(&reply, &key)?;
            Ok(
                match self
                    .0
                    .read_mining(reply.height, &key, reply.leaf.as_deref(), &reply.proof)
                {
                    Read::Proven { leaf, height } => Json::obj([
                        status("proven"),
                        ("height", Json::Int(height as i64)),
                        ("leaf", mining::decode(kind, leaf.as_deref())?),
                    ]),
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
