//! What a device keeps for an hour it mines in: the outputs of the pieces it did. From
//! them it builds its claim, and later answers its lot.

use draupnir_entropy::hash::Hash;
use draupnir_entropy::merkle;
use draupnir_entropy::vdf::{Elem, Proved};

use crate::claim::{Check, Claim, Opening};
use crate::minute::{self, Proven};
use crate::params::MINUTES;
use crate::piece;

/// One hour's outputs on one device for one account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HourWork {
    hour: u64,
    outputs: [Option<Elem>; MINUTES as usize],
}

impl HourWork {
    /// An hour with nothing done yet.
    pub fn new(hour: u64) -> Self {
        HourWork {
            hour,
            outputs: [None; MINUTES as usize],
        }
    }

    /// The hour this is.
    pub fn hour(&self) -> u64 {
        self.hour
    }

    /// Keeps the output of the piece for the hour's minute `minute_in_hour` (0 to 59).
    /// Returns false, keeping nothing, if that is not a minute of an hour.
    pub fn record(&mut self, minute_in_hour: u8, output: Elem) -> bool {
        match self.outputs.get_mut(minute_in_hour as usize) {
            Some(slot) => {
                *slot = Some(output);
                true
            }
            None => false,
        }
    }

    /// How many pieces are done.
    pub fn done(&self) -> u32 {
        self.outputs.iter().filter(|o| o.is_some()).count() as u32
    }

    /// The claim for what has been done so far, with 32 bytes from the device's random
    /// source as its entropy. `None` if nothing has been done.
    pub fn claim(&self, entropy: Hash) -> Option<Claim> {
        let marks = self
            .outputs
            .iter()
            .enumerate()
            .fold(0u64, |m, (i, o)| m | (o.is_some() as u64) << i);
        if marks == 0 {
            return None;
        }
        Some(Claim {
            hour: self.hour,
            marks,
            outputs_root: piece::outputs_root(&self.outputs),
            entropy,
        })
    }

    /// The opening for one picked minute, given its proof. `None` if that piece was not
    /// done or the proof is of another output.
    pub fn opening(&self, minute_in_hour: u8, proved: &Proved) -> Option<Opening> {
        let output = (*self.outputs.get(minute_in_hour as usize)?)?;
        if proved.y != output {
            return None;
        }
        let path = merkle::path(&piece::leaves(&self.outputs), minute_in_hour as usize)?;
        Some(Opening {
            minute: minute_in_hour,
            output,
            proof: proved.proof,
            path,
        })
    }

    /// The commitment a claim for the hour's minute `minute_in_hour` carries on the chain:
    /// the hash of that piece's output. `None` if the piece was not done.
    pub fn commitment(&self, minute_in_hour: u8) -> Option<Hash> {
        let output = self.outputs.get(minute_in_hour as usize)?.as_ref()?;
        Some(minute::commitment(output))
    }

    /// The minutes done, as bits: what the chain holds of this account's hour once each
    /// minute's claim is in.
    pub fn marks(&self) -> u64 {
        self.outputs
            .iter()
            .enumerate()
            .fold(0u64, |m, (i, o)| m | (o.is_some() as u64) << i)
    }

    /// The answer to a lot on the chain: each picked minute's output with its proof, in the
    /// lot's order. `prove` does that minute's piece again with its proof. `None` if a picked
    /// piece was not done, or a proof is of another output.
    pub fn prove_lot(
        &self,
        lot: &[u8],
        mut prove: impl FnMut(u8) -> Proved,
    ) -> Option<Vec<Proven>> {
        let mut out = Vec::with_capacity(lot.len());
        for &m in lot {
            let output = (*self.outputs.get(m as usize)?)?;
            let proved = prove(m);
            if proved.y != output {
                return None;
            }
            out.push(Proven {
                minute: m,
                output,
                proof: proved.proof,
            });
        }
        Some(out)
    }

    /// The check that answers a lot. `prove` is called for each picked minute and must do
    /// that minute's piece again with its proof. `None` if a picked piece was not done.
    pub fn answer(&self, lot: &[u8], mut prove: impl FnMut(u8) -> Proved) -> Option<Check> {
        let mut openings = Vec::with_capacity(lot.len());
        for &m in lot {
            self.outputs.get(m as usize)?.as_ref()?;
            openings.push(self.opening(m, &prove(m))?);
        }
        Some(Check {
            hour: self.hour,
            openings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_claims_what_it_did_and_opens_only_that() {
        let mut w = HourWork::new(3);
        assert!(w.claim([0; 32]).is_none());
        let a = piece::work_with_proof(&[1; 32], 150, 1 << 16);
        let b = piece::work_with_proof(&[2; 32], 150, 1 << 16);
        assert!(w.record(0, a.y) && w.record(59, b.y));
        assert!(!w.record(60, a.y));
        assert_eq!(w.done(), 2);
        let c = w.claim([9; 32]).unwrap();
        assert_eq!((c.hour, c.marks, c.entropy), (3, 1 | 1 << 59, [9; 32]));
        assert!(w.opening(0, &a).is_some());
        assert!(w.opening(0, &b).is_none(), "a proof of another output");
        assert!(w.opening(1, &a).is_none(), "a minute not done");
        let check = w.answer(&[59, 0], |m| if m == 0 { a } else { b }).unwrap();
        assert_eq!(
            check.openings.iter().map(|o| o.minute).collect::<Vec<_>>(),
            vec![59, 0]
        );
        assert!(w.answer(&[5], |_| a).is_none());
    }
}
