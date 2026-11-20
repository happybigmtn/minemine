//! The cryptographic surface of the heads-up Hold'em privacy backend (POKER-HEADSUP §4.0).
//!
//! Everything here is real BLS12-381 over `commonware-cryptography` 2026.10.0 (`blst` 0.3.17):
//! canonical G1/Fr encodings with curve, prime-order subgroup and infinity checks, key shares
//! with a Schnorr proof of possession, the canonical deck, decryption tokens with a
//! Chaum-Pedersen DLEQ, transcript context binding `h0`/`h_k`, and a non-interactive
//! Bayer-Groth (2012) zero-knowledge argument for permutation-plus-ElGamal-rerandomisation of
//! the 52-card deck.
//!
//! Nothing here uses `unsafe`, floating-point arithmetic, I/O, or `Box::leak`. Every `verify_*`
//! is deterministic, bounded, and consensus-safe. Every `prove_*` is gated behind the `prover`
//! feature — a validator never links prover code. The legacy `toy` flag remains structurally
//! `false` in release-derived profiles (`PS09` / `check-poker-release.sh`) and `verify_shuffle`
//! never accepts disclosed-witness toy proofs.
#![forbid(unsafe_code)]

pub mod ctx;
pub mod deck;
pub mod group;
pub mod key;
pub mod reveal;
pub mod shuffle;
