//! The cryptographic surface of the heads-up Hold'em privacy harness (POKER-HEADSUP §4.0).
//!
//! What lands here is real BLS12-381 over `commonware-cryptography`'s audited primitives:
//! canonical G1/Fr encodings with subgroup and infinity checks, key shares with a Schnorr proof
//! of possession, the canonical deck, decryption tokens with a Chaum-Pedersen DLEQ, and the
//! transcript binding `h0`/`h_k`. The one part that is not real is the shuffle proof: the
//! permutation-plus-rerandomisation backend is behind the spec's §3 qualification gates, so
//! `shuffle.rs` verifies a disclosed-witness relation under `toy` and refuses every proof in a
//! build without it. `toy` exists only with the feature, debug assertions and a dev-derived
//! profile together — a release-derived binary holds no symbol for it.
//!
//! Nothing here holds a card secret: every `verify_*` is deterministic, bounded and safe to run
//! in consensus. Every `prove_*` is behind the `prover` feature — a validator never links one.
#![forbid(unsafe_code)]

pub mod ctx;
pub mod deck;
pub mod group;
pub mod key;
pub mod reveal;
pub mod shuffle;
