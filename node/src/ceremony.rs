//! The key ceremony's private half: what one validator does while a ceremony is open, and how
//! the handoff's signatures are gathered (GDD 10.4).
//!
//! [`Party`] is one validator in one round: a dealer, a player or both. It makes the dealings it
//! must send, answers the dealings it receives, turns the acknowledgements it gathered into its
//! signed log, and at the end computes its own share from the logs the chain finalized.
//! [`HandoffBook`] collects the two kinds of signature a handoff needs and assembles it.
//!
//! Both are plain state machines with no network and no clock: the node feeds them messages and
//! finalized state, and tests drive them directly.
use crate::{
    codec::{Reader, Writer},
    dkg::{self, DkgInfo, DkgOutput, Pk},
    types::{dec, key_of, Key},
};
use bytes::Bytes;
use commonware_codec::{Decode, DecodeExt, Encode};
use commonware_cryptography::{
    bls12381::{
        dkg::feldman_desmedt::{Dealer, DealerPrivMsg, DealerPubMsg, Logs, Player, PlayerAck},
        primitives::{group::Share, sharing::Sharing, variant::MinSig},
    },
    ed25519, Signer as _,
};
use commonware_parallel::Sequential;
use commonware_utils::{N3f1, NZU32};
use mine_core::{keccak256, Hash};
use mine_registry::{handoff, Handoff};
use rand::{rngs::StdRng, SeedableRng};
use std::collections::BTreeMap;

/// A message between two validators during a ceremony. It travels over the encrypted,
/// authenticated peer-to-peer network and never enters a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wire {
    /// A dealer's commitment and the receiver's private dealing.
    Dealing {
        /// The ceremony's round.
        round: u64,
        /// The dealer's public commitment, encoded.
        public: Vec<u8>,
        /// The receiver's dealing, encoded. It is a secret of the receiver's.
        private: Vec<u8>,
    },
    /// A player's acknowledgement of a dealing.
    Ack {
        /// The ceremony's round.
        round: u64,
        /// The acknowledgement, encoded.
        ack: Vec<u8>,
    },
    /// A signature towards the handoff into `term`.
    HandoffSig {
        /// The new term.
        term: u64,
        /// The sender's partial signature with its share of the old key, if it holds one.
        partial: Vec<u8>,
        /// The sender's identity signature, if it is of the new set.
        identity: Vec<u8>,
    },
}

impl Wire {
    /// The message's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        match self {
            Wire::Dealing {
                round,
                public,
                private,
            } => {
                w.u8(0);
                w.u64(*round);
                w.bytes(public);
                w.bytes(private);
            }
            Wire::Ack { round, ack } => {
                w.u8(1);
                w.u64(*round);
                w.bytes(ack);
            }
            Wire::HandoffSig {
                term,
                partial,
                identity,
            } => {
                w.u8(2);
                w.u64(*term);
                w.bytes(partial);
                w.bytes(identity);
            }
        }
        w.0
    }

    /// A message from its bytes.
    pub fn decode(data: &[u8]) -> Option<Wire> {
        let mut r = Reader::new(data);
        let wire = match r.u8()? {
            0 => Wire::Dealing {
                round: r.u64()?,
                public: r.bytes()?.to_vec(),
                private: r.bytes()?.to_vec(),
            },
            1 => Wire::Ack {
                round: r.u64()?,
                ack: r.bytes()?.to_vec(),
            },
            2 => Wire::HandoffSig {
                term: r.u64()?,
                partial: r.bytes()?.to_vec(),
                identity: r.bytes()?.to_vec(),
            },
            _ => return None,
        };
        r.done().then_some(wire)
    }
}

/// One validator in one ceremony round.
pub struct Party {
    round: u64,
    info: DkgInfo,
    me: Key,
    dealer: Option<Dealer<MinSig, ed25519::PrivateKey>>,
    player: Option<Player<MinSig, ed25519::PrivateKey>>,
    /// What this dealer sends each player, kept so that it can be sent again.
    dealings: Vec<(Key, Wire)>,
    acks: usize,
    players: usize,
    log: Option<Vec<u8>>,
}

impl Party {
    /// Join a round. `share` is this validator's share of the current key, which a reshare's
    /// dealer deals from; a rekey's dealer passes none.
    ///
    /// The dealer's randomness is drawn from a seed derived from its identity key, the chain and
    /// the round, so that a dealer that restarts deals the same polynomial again and never signs
    /// two different logs for one round (which the registry removes an operator for).
    pub fn join(
        chain_id: &Hash,
        round: u64,
        info: DkgInfo,
        key: &ed25519::PrivateKey,
        share: Option<Share>,
        dealers: &[Key],
        players: &[Key],
    ) -> Party {
        let me = key_of(&key.public_key());
        let mut dealer = None;
        let mut dealings = Vec::new();
        if dealers.contains(&me) {
            let mut seed_input = chain_id.to_vec();
            seed_input.extend_from_slice(&round.to_be_bytes());
            let seed = keccak256(
                key.sign(b"DRAUPNIR_DKG_SEED", &seed_input)
                    .encode()
                    .as_ref(),
            );
            let rng = StdRng::from_seed(seed);
            if let Ok((d, public, private)) =
                Dealer::start::<N3f1>(rng, info.clone(), key.clone(), share)
            {
                let public = public.encode().to_vec();
                for (player, dealing) in private {
                    let wire = Wire::Dealing {
                        round,
                        public: public.clone(),
                        private: dealing.encode().to_vec(),
                    };
                    dealings.push((key_of(&player), wire));
                }
                dealer = Some(d);
            }
        }
        let player = players
            .contains(&me)
            .then(|| Player::new(info.clone(), key.clone()).ok())
            .flatten();
        Party {
            round,
            info,
            me,
            dealer,
            player,
            dealings,
            acks: 0,
            players: players.len(),
            log: None,
        }
    }

    /// The round.
    pub fn round(&self) -> u64 {
        self.round
    }

    /// What this validator must send, to whom, as a dealer. One of them is addressed to itself:
    /// pass it to [`Party::receive`] like any other.
    pub fn dealings(&self) -> &[(Key, Wire)] {
        &self.dealings
    }

    /// Take a message from another validator, or from itself. Returns the reply to send back to
    /// `from`, if there is one.
    pub fn receive(&mut self, from: &Key, wire: &Wire) -> Option<Wire> {
        let from_pk = dec::<Pk>(from)?;
        match wire {
            Wire::Dealing {
                round,
                public,
                private,
            } if *round == self.round => {
                let player = self.player.as_mut()?;
                let public = DealerPubMsg::<MinSig>::decode_cfg(
                    Bytes::copy_from_slice(public),
                    &NZU32!(dkg::MAX_PLAYERS),
                )
                .ok()?;
                let private = DealerPrivMsg::decode(Bytes::copy_from_slice(private)).ok()?;
                let ack = player
                    .dealer_message::<N3f1>(from_pk, public, private)
                    .ok()??;
                Some(Wire::Ack {
                    round: self.round,
                    ack: ack.encode().to_vec(),
                })
            }
            Wire::Ack { round, ack } if *round == self.round => {
                let dealer = self.dealer.as_mut()?;
                let ack = PlayerAck::<Pk>::decode(Bytes::copy_from_slice(ack)).ok()?;
                if dealer.receive_player_ack(from_pk, ack).is_ok() {
                    self.acks += 1;
                }
                None
            }
            _ => None,
        }
    }

    /// Whether every player has acknowledged this dealer's dealing.
    pub fn all_acked(&self) -> bool {
        self.dealer.is_some() && self.acks >= self.players
    }

    /// Close this dealer's part: its signed log, to be sent to the chain. A player that did not
    /// acknowledge has its dealing published in the log, which is what the library's protocol
    /// asks (GDD 10.4 says what that costs). The same bytes are returned on every later call.
    pub fn log(&mut self) -> Option<Vec<u8>> {
        if self.log.is_none() {
            let dealer = self.dealer.take()?;
            self.log = Some(dealer.finalize::<N3f1>().encode().to_vec());
        }
        self.log.clone()
    }

    /// Whether this validator is a dealer that has not yet closed its part.
    pub fn dealing(&self) -> bool {
        self.dealer.is_some()
    }

    /// This player's share of the new key and the round's public output, from the logs the chain
    /// finalized. None if the logs give no key or this validator is not a player.
    pub fn finish(self, logs: &BTreeMap<Key, Vec<u8>>) -> Option<(DkgOutput, Share)> {
        let player = self.player?;
        let mut all = Logs::<MinSig, Pk, N3f1>::new(self.info.clone());
        for bytes in logs.values() {
            if let Some((dealer, log)) =
                dkg::decode_log(bytes).and_then(|signed| signed.check(&self.info))
            {
                all.record(dealer, log);
            }
        }
        let mut rng = StdRng::seed_from_u64(u64::from_be_bytes(
            self.me[..8].try_into().expect("eight bytes"),
        ));
        player.finalize::<N3f1>(&mut rng, all, &Sequential).ok()
    }
}

/// The signatures gathered towards one handoff.
pub struct HandoffBook {
    chain_id: Hash,
    /// The handoff, with no signatures yet.
    draft: Handoff,
    old: Sharing<MinSig>,
    partials: BTreeMap<u32, Vec<u8>>,
    identities: BTreeMap<u32, Vec<u8>>,
}

impl HandoffBook {
    /// Start gathering for the handoff into `term`, out of a term whose key has the public
    /// polynomial `old`.
    pub fn new(
        chain_id: Hash,
        term: u64,
        takeover_height: u64,
        new_key: Vec<u8>,
        new_set: Vec<Key>,
        old: Sharing<MinSig>,
    ) -> HandoffBook {
        let draft = Handoff {
            term,
            takeover_height,
            new_key,
            new_set,
            old_signature: Vec::new(),
            identity_signatures: Vec::new(),
        };
        HandoffBook {
            chain_id,
            draft,
            old,
            partials: BTreeMap::new(),
            identities: BTreeMap::new(),
        }
    }

    /// The new term's number.
    pub fn term(&self) -> u64 {
        self.draft.term
    }

    /// This validator's own signatures: a partial if it holds a share of the old key, an identity
    /// signature if it is of the new set.
    pub fn sign(&self, key: &ed25519::PrivateKey, old_share: Option<&Share>) -> Wire {
        let msg = self.draft.message(&self.chain_id);
        let me = key_of(&key.public_key());
        Wire::HandoffSig {
            term: self.draft.term,
            partial: old_share
                .map(|share| handoff::sign_partial(share, &msg))
                .unwrap_or_default(),
            identity: if self.draft.new_set.contains(&me) {
                handoff::sign_identity(key, &msg)
            } else {
                Vec::new()
            },
        }
    }

    /// Take a validator's signatures. Each is checked before it is kept.
    pub fn receive(&mut self, from: &Key, wire: &Wire) {
        let Wire::HandoffSig {
            term,
            partial,
            identity,
        } = wire
        else {
            return;
        };
        if *term != self.draft.term {
            return;
        }
        let msg = self.draft.message(&self.chain_id);
        if !partial.is_empty() {
            if let Some(index) = handoff::verify_partial(&self.old, partial, &msg) {
                self.partials.insert(index, partial.clone());
            }
        }
        if !identity.is_empty() {
            let index = self.draft.new_set.iter().position(|k| k == from);
            let valid = dec::<Pk>(from)
                .zip(dec::<ed25519::Signature>(identity))
                .is_some_and(|(key, signature)| {
                    use commonware_cryptography::Verifier as _;
                    key.verify(handoff::HANDOFF_NAMESPACE, &msg, &signature)
                });
            if let (Some(index), true) = (index, valid) {
                self.identities.insert(index as u32, identity.clone());
            }
        }
    }

    /// The handoff, once a quorum of the old key's shares and a quorum of the new set have
    /// signed. It is checked the way every client will check it before it is returned.
    pub fn assemble(&self, old_term: u64, old_key: &[u8]) -> Option<Handoff> {
        let need_old = self.old.required() as usize;
        if self.partials.len() < need_old {
            return None;
        }
        let partials: Vec<Vec<u8>> = self.partials.values().take(need_old).cloned().collect();
        let mut done = self.draft.clone();
        done.old_signature = handoff::recover(&self.old, &partials).ok()?;
        done.identity_signatures = self
            .identities
            .iter()
            .map(|(i, s)| (*i, s.clone()))
            .collect();
        handoff::verify(&done, &self.chain_id, old_term, old_key).ok()?;
        Some(done)
    }
}
