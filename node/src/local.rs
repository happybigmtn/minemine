//! The local network's keys and genesis, all derived from small numbers so that every process
//! builds the same ones. A dealer hands out the threshold shares. None of this is for production:
//! a real network runs a key ceremony and keeps its keys on disk.
use crate::{
    state::{Params, State},
    types::{Address, MINE},
};
use commonware_cryptography::{
    bls12381::{
        dkg::feldman_desmedt::deal_anonymous,
        primitives::{
            group::Share,
            sharing::{Mode, Sharing},
            variant::MinSig,
        },
    },
    ed25519, Signer as _,
};
use commonware_utils::{ordered::Set, N3f1, TryCollect, NZU32};
use rand::{rngs::StdRng, SeedableRng};

#[derive(Clone)]
pub struct Local {
    pub validators: usize,
    pub bots: usize,
    pub base_port: u16,
    pub seed_delay: u64,
    pub view_ms: u64,
}

fn address(key: &ed25519::PrivateKey) -> Address {
    key.public_key().as_ref().try_into().expect("an ed25519 key is 32 bytes")
}

impl Local {
    pub fn validator_key(&self, index: usize) -> ed25519::PrivateKey {
        ed25519::PrivateKey::from_seed(1000 + index as u64)
    }

    pub fn bot_key(&self, index: usize) -> ed25519::PrivateKey {
        ed25519::PrivateKey::from_seed(5000 + index as u64)
    }

    pub fn house(&self) -> Address {
        address(&ed25519::PrivateKey::from_seed(9999))
    }

    pub fn validators(&self) -> Set<ed25519::PublicKey> {
        (0..self.validators).map(|i| self.validator_key(i).public_key()).try_collect().expect("validator keys are distinct")
    }

    /// The group's public polynomial and validator `index`'s share of the key.
    pub fn share(&self, index: usize) -> (Sharing<MinSig>, Share) {
        let (sharing, shares) = self.deal();
        let me = self.validator_key(index).public_key();
        let position = self.validators().iter().position(|k| *k == me).expect("the validator is in the set");
        let share = shares.into_iter().find(|s| usize::from(s.index) == position).expect("every validator has a share");
        (sharing, share)
    }

    pub fn deal(&self) -> (Sharing<MinSig>, Vec<Share>) {
        let rng = StdRng::seed_from_u64(42);
        deal_anonymous::<MinSig, N3f1>(rng, Mode::NonZeroCounter, NZU32!(self.validators as u32))
    }

    pub fn p2p_port(&self, index: usize) -> u16 {
        self.base_port + index as u16
    }

    pub fn gateway_port(&self, index: usize) -> u16 {
        self.base_port + 100 + index as u16
    }

    pub fn params(&self) -> Params {
        Params { seed_delay: self.seed_delay, view_ms: self.view_ms, max_step_ms: 1000, house: self.house() }
    }

    pub fn genesis(&self) -> State {
        let balances: Vec<(Address, u128)> = (0..self.bots).map(|i| (address(&self.bot_key(i)), 1000 * MINE)).collect();
        State::genesis(&balances)
    }
}
