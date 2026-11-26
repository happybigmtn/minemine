//! A round's randomness from the seats' own secrets (GDD 10.5).
//!
//! **This module is a stand-in.** The entropy crate (`chain/entropy`) belongs to another lane and
//! was not on this lane's starting commit. What the table layer needs from it is exactly what is
//! here, and `docs/build/NODE.md` lists it as the interface asked of that lane:
//!
//! - a commitment a seat makes at buy-in to a chain of hashes of a secret, one link for each time
//!   the heat opens ([`Commit`], [`chain_root`], [`link_at`]);
//! - the check of one link against the last one seen ([`Links::open`]);
//! - the mix of every seat's link, or a fixed marker where one is missing, with the actions as
//!   they stood at the close and the chain's seed ([`mix`]);
//! - a legacy delay interface ([`Delay`], [`HashDelay`]) kept as a no-op for wire/node
//!   compatibility: active table rounds deliver directly from the `view + 1` threshold BLS VRF
//!   seed without stalling on non-succinct iterated Keccak.
use mine_core::{keccak256, Hash};

/// How many links a chain has. A heat may open at most this many times.
pub const MAX_LINKS: u32 = 48;

/// What stands in the mix for a link that was not opened.
pub const MISSING: &[u8] = b"draupnir/missing-link/v1";

/// A seat's commitment at buy-in: the root of the chain its rounds open from, and the root of a
/// second chain used only for cards (GDD 10.5, steps 1 and "Hidden cards").
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Commit {
    /// The secret hashed [`MAX_LINKS`] times.
    pub rounds: Hash,
    /// The same for the cards' chain. No launch game deals a card yet; it is carried so that the
    /// commitment does not change shape when one does.
    pub cards: Hash,
}

fn hashed(mut value: Hash, times: u32) -> Hash {
    for _ in 0..times {
        value = keccak256(&value);
    }
    value
}

/// The root a seat commits to for a secret: the secret hashed [`MAX_LINKS`] times.
pub fn chain_root(secret: &Hash) -> Hash {
    hashed(*secret, MAX_LINKS)
}

/// The link that opens opening number `index` (the first is zero): the secret hashed
/// `MAX_LINKS - 1 - index` times. Hashing it `index + 1` times gives the root.
pub fn link_at(secret: &Hash, index: u32) -> Option<Hash> {
    (index < MAX_LINKS).then(|| hashed(*secret, MAX_LINKS - 1 - index))
}

/// Why a link was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkRefusal {
    /// The opening's number is not after the last one this seat opened, or is past the chain.
    OutOfOrder,
    /// Hashing the link does not lead back to what the seat committed.
    NotOfTheChain,
}

/// One seat's chain as the table has seen it: the last link opened and its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Links {
    last: Hash,
    /// The number of the next opening the seat may open at the earliest.
    next: u32,
}

impl Links {
    /// A chain nobody has opened yet.
    pub fn new(root: Hash) -> Links {
        Links {
            last: root,
            next: 0,
        }
    }

    /// Check the link for opening `index` and remember it. A seat that missed an opening can
    /// still open a later one: the link is hashed once for each opening since the last it opened.
    pub fn open(&mut self, index: u32, link: &Hash) -> Result<(), LinkRefusal> {
        if index < self.next || index >= MAX_LINKS {
            return Err(LinkRefusal::OutOfOrder);
        }
        if hashed(*link, index - self.next + 1) != self.last {
            return Err(LinkRefusal::NotOfTheChain);
        }
        self.last = *link;
        self.next = index + 1;
        Ok(())
    }

    /// A chain as a snapshot holds it: the last link opened and the next opening's number.
    pub(crate) fn from_parts(last: Hash, next: u32) -> Links {
        Links { last, next }
    }

    /// The bytes the state root commits to for this chain.
    pub fn bytes(&self) -> [u8; 36] {
        let mut out = [0u8; 36];
        out[..32].copy_from_slice(&self.last);
        out[32..].copy_from_slice(&self.next.to_be_bytes());
        out
    }
}

/// The round's value (GDD 10.5, step 4): every seat's link in seat order, or the marker where one
/// is missing; the actions as they stood at the close; and the chain's seed. Nothing added or
/// reordered after the close can change it, because the actions' root was fixed at the close and
/// the links are fixed by the commitments.
pub fn mix(
    table: u64,
    round: u32,
    seed: &Hash,
    links: &[Option<Hash>],
    actions_root: &Hash,
) -> Hash {
    let mut data = Vec::with_capacity(64 + 40 + links.len() * 33 + 32);
    data.extend_from_slice(b"draupnir/round/v1");
    data.extend_from_slice(&table.to_be_bytes());
    data.extend_from_slice(&round.to_be_bytes());
    data.extend_from_slice(seed);
    data.extend_from_slice(&(links.len() as u32).to_be_bytes());
    let marker = keccak256(MISSING);
    for link in links {
        match link {
            Some(link) => {
                data.push(1);
                data.extend_from_slice(link);
            }
            None => {
                data.push(0);
                data.extend_from_slice(&marker);
            }
        }
    }
    data.extend_from_slice(actions_root);
    keccak256(&data)
}

/// The seed the engine is given for a round: the hash of the round's value, or of the delay's
/// output at the tiers that take one (GDD 10.5, steps 5 and 6).
pub fn round_seed(value: &Hash) -> Hash {
    let mut data = Vec::with_capacity(64);
    data.extend_from_slice(b"draupnir/round-seed/v1");
    data.extend_from_slice(value);
    keccak256(&data)
}

/// A delay: work that takes a known time however many machines do it, with a way to check the
/// answer. The entropy crate's is sequential squaring with a proof.
pub trait Delay: Send + Sync {
    /// Do the work. Slow by design.
    fn eval(&self, input: &Hash) -> DelayOutput;
    /// Whether `output` is the answer for `input`.
    fn verify(&self, input: &Hash, output: &DelayOutput) -> bool;
    /// A name for the chain's description.
    fn name(&self) -> &'static str;
}

/// A delay's answer and its proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelayOutput {
    /// The answer.
    pub value: Hash,
    /// The proof. Empty for the stand-in.
    pub proof: Vec<u8>,
}

/// Deprecated no-op stand-in delay kept for API compatibility. Active table rounds no longer
/// stall on non-succinct iterated Keccak (`view + 1` threshold BLS VRF seed eliminates
/// last-revealer bias without per-validator CPU DoS).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HashDelay {
    /// Retained for config compatibility; ignored (no Keccak loop is executed).
    pub steps: u32,
}

impl Delay for HashDelay {
    fn eval(&self, input: &Hash) -> DelayOutput {
        DelayOutput {
            value: *input,
            proof: Vec::new(),
        }
    }

    fn verify(&self, input: &Hash, output: &DelayOutput) -> bool {
        output.proof.is_empty() && output.value == *input
    }

    fn name(&self) -> &'static str {
        "no-op: delay removed; view + 1 threshold BLS VRF seed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(n: u8) -> Hash {
        keccak256(&[n])
    }

    #[test]
    fn every_link_of_a_chain_opens_in_order() {
        let s = secret(1);
        let mut links = Links::new(chain_root(&s));
        for i in 0..MAX_LINKS {
            links.open(i, &link_at(&s, i).unwrap()).unwrap();
        }
        assert_eq!(link_at(&s, MAX_LINKS), None);
    }

    #[test]
    fn a_seat_that_missed_an_opening_can_open_a_later_one() {
        let s = secret(2);
        let mut links = Links::new(chain_root(&s));
        links.open(0, &link_at(&s, 0).unwrap()).unwrap();
        links.open(3, &link_at(&s, 3).unwrap()).unwrap();
        links.open(4, &link_at(&s, 4).unwrap()).unwrap();
    }

    #[test]
    fn a_link_is_refused_twice_and_out_of_order() {
        let s = secret(3);
        let mut links = Links::new(chain_root(&s));
        links.open(2, &link_at(&s, 2).unwrap()).unwrap();
        assert_eq!(
            links.open(2, &link_at(&s, 2).unwrap()),
            Err(LinkRefusal::OutOfOrder)
        );
        assert_eq!(
            links.open(1, &link_at(&s, 1).unwrap()),
            Err(LinkRefusal::OutOfOrder)
        );
        assert_eq!(links.open(MAX_LINKS, &s), Err(LinkRefusal::OutOfOrder));
    }

    #[test]
    fn a_link_of_another_chain_or_another_opening_is_refused() {
        let (a, b) = (secret(4), secret(5));
        let mut links = Links::new(chain_root(&a));
        assert_eq!(
            links.open(0, &link_at(&b, 0).unwrap()),
            Err(LinkRefusal::NotOfTheChain)
        );
        // The right chain, the wrong opening: a later link passed off as an earlier one.
        assert_eq!(
            links.open(0, &link_at(&a, 1).unwrap()),
            Err(LinkRefusal::NotOfTheChain)
        );
        // A refusal leaves the chain as it was.
        links.open(0, &link_at(&a, 0).unwrap()).unwrap();
    }

    #[test]
    fn the_mix_changes_with_each_of_its_parts() {
        let seed = secret(9);
        let acts = secret(10);
        let links = vec![Some(secret(11)), Some(secret(12)), None];
        let base = mix(7, 2, &seed, &links, &acts);
        assert_ne!(base, mix(8, 2, &seed, &links, &acts));
        assert_ne!(base, mix(7, 3, &seed, &links, &acts));
        assert_ne!(base, mix(7, 2, &secret(13), &links, &acts));
        assert_ne!(base, mix(7, 2, &seed, &links, &secret(14)));
        let mut dropped = links.clone();
        dropped[0] = None;
        assert_ne!(base, mix(7, 2, &seed, &dropped, &acts));
        let mut swapped = links.clone();
        swapped.swap(0, 1);
        assert_ne!(base, mix(7, 2, &seed, &swapped, &acts));
        // A missing link is not the same as a link that happens to equal the marker's place.
        let mut forged = links;
        forged[2] = Some(keccak256(MISSING));
        assert_ne!(base, mix(7, 2, &seed, &forged, &acts));
    }

    #[test]
    fn the_stand_in_delay_checks_only_its_own_answer() {
        // Even with a large `steps` count, HashDelay is a zero-work no-op (no 200k-Keccak DoS).
        let delay = HashDelay { steps: 200_000 };
        let x = secret(20);
        let out = delay.eval(&x);
        assert_eq!(out.value, x);
        assert!(delay.verify(&x, &out));
        assert!(!delay.verify(&secret(21), &out));
        let mut wrong = out.clone();
        wrong.value[0] ^= 1;
        assert!(!delay.verify(&x, &wrong));
        let mut padded = out;
        padded.proof.push(0);
        assert!(!delay.verify(&x, &padded));
    }
}
