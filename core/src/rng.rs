//! Randomness. One generator (sfc32), seeded from a number for local play or from a 32-byte seed
//! for a round. Only whole-number draws exist here; the float draw lives with the off-chain bots.
use crate::hash::{hex, keccak256, word_i64, Hash};

pub type Seed = Hash;

/// The round number the init seed is derived with, out of reach of any real round.
pub const INIT_ROUND: u32 = 0xffff_ffff;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rng {
    a: u32,
    b: u32,
    c: u32,
    d: u32,
}

impl Rng {
    fn warmed(a: u32, b: u32, c: u32, d: u32) -> Rng {
        let mut r = Rng { a, b, c, d };
        for _ in 0..12 {
            r.next_u32();
        }
        r
    }

    /// The four words of state, to store a heat between blocks.
    pub fn state(&self) -> [u32; 4] {
        [self.a, self.b, self.c, self.d]
    }

    pub fn from_state(s: [u32; 4]) -> Rng {
        Rng {
            a: s[0],
            b: s[1],
            c: s[2],
            d: s[3],
        }
    }

    pub fn next_u32(&mut self) -> u32 {
        let t = self.a.wrapping_add(self.b).wrapping_add(self.d);
        self.d = self.d.wrapping_add(1);
        self.a = self.b ^ (self.b >> 9);
        self.b = self.c.wrapping_add(self.c << 3);
        self.c = self.c.rotate_left(21).wrapping_add(t);
        t
    }

    /// A whole number in [0, n), every value equally likely. `n` is from 1 to 2^32.
    pub fn int(&mut self, n: u64) -> u64 {
        assert!(
            (1..=1 << 32).contains(&n),
            "int(n) needs 1 <= n <= 2^32, got {n}"
        );
        let limit = (1u64 << 32) - ((1u64 << 32) % n);
        loop {
            let x = self.next_u32() as u64;
            if x < limit {
                return x % n;
            }
        }
    }

    /// A generator from a plain number, for local play, bots and simulation.
    pub fn seeded(seed: i32) -> Rng {
        let mut s = seed as u32;
        let mut mix = || {
            s = s.wrapping_add(0x9e37_79b9);
            let mut z = s;
            z = (z ^ (z >> 16)).wrapping_mul(0x85eb_ca6b);
            z = (z ^ (z >> 13)).wrapping_mul(0xc2b2_ae35);
            z ^ (z >> 16)
        };
        let (a, b, c, d) = (mix(), mix(), mix(), mix());
        Rng::warmed(a, b, c, d)
    }

    /// The generator a game is handed for a seed. Every machine builds the same one.
    pub fn from_seed(seed: &Seed) -> Rng {
        let w = |i: usize| {
            u32::from_be_bytes([seed[i], seed[i + 1], seed[i + 2], seed[i + 3]])
                ^ u32::from_be_bytes([seed[i + 16], seed[i + 17], seed[i + 18], seed[i + 19]])
        };
        Rng::warmed(w(0), w(4), w(8), w(12))
    }
}

/// A Fisher-Yates shuffle in place.
pub fn shuffle<T>(items: &mut [T], rng: &mut Rng) {
    for i in (1..items.len()).rev() {
        let j = rng.int(i as u64 + 1) as usize;
        items.swap(i, j);
    }
}

pub fn pick<'a, T>(items: &'a [T], rng: &mut Rng) -> &'a T {
    assert!(!items.is_empty(), "pick from an empty list");
    &items[rng.int(items.len() as u64) as usize]
}

/// keccak256(abi.encode(bytes32 secret, uint256 round, bytes32 blockHash)): the EVM platform's round seed.
pub fn derive_round_seed(secret: &Hash, round: u32, block_hash: &Hash) -> Seed {
    let mut data = Vec::with_capacity(96);
    data.extend_from_slice(secret);
    data.extend_from_slice(&word_i64(round as i64));
    data.extend_from_slice(block_hash);
    keccak256(&data)
}

/// A practice heat's seed for `round`, or its init seed for None.
pub fn local_seed(master: &str, round: Option<u32>) -> Seed {
    let text = match round {
        None => format!("mine/local/{master}/init"),
        Some(r) => format!("mine/local/{master}/{r}"),
    };
    keccak256(text.as_bytes())
}

/// Where a heat gets its seeds. A `Fixed` round that is still None makes the heat wait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeedSource {
    /// Practice play and simulation: every seed from one master string.
    Local(String),
    /// Seeds handed in: read back from a log, or set by the chain as consensus fixes them.
    Fixed {
        init: Seed,
        rounds: Vec<Option<Seed>>,
    },
}

impl SeedSource {
    pub fn init(&self) -> Seed {
        match self {
            SeedSource::Local(master) => local_seed(master, None),
            SeedSource::Fixed { init, .. } => *init,
        }
    }

    pub fn round(&self, round: u32) -> Option<Seed> {
        match self {
            SeedSource::Local(master) => Some(local_seed(master, Some(round))),
            SeedSource::Fixed { rounds, .. } => rounds.get(round as usize).copied().flatten(),
        }
    }

    /// Set a round's seed. Returns false for a `Local` source or a round that already has one.
    pub fn set_round(&mut self, round: u32, seed: Seed) -> bool {
        let SeedSource::Fixed { rounds, .. } = self else {
            return false;
        };
        let i = round as usize;
        if rounds.len() <= i {
            rounds.resize(i + 1, None);
        }
        if rounds[i].is_some() {
            return false;
        }
        rounds[i] = Some(seed);
        true
    }
}

pub fn seed_hex(seed: &Seed) -> String {
    hex(seed)
}
