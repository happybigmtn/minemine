//! Holds the Rust delay function to `vectors/vdf.txt`, which `tools/vectors.py` wrote with
//! Python's own integers and hashlib.

use draupnir_entropy::hash::{unhex, Hash};
use draupnir_entropy::mont::{b28, b32, b64};
use draupnir_entropy::vdf::{challenge, hash_to_group, vdf, Elem, ProofPlan, Vdf};

struct Vector {
    seed: Hash,
    t: u64,
    x: Elem,
    y: Elem,
    l: u128,
    proof: Elem,
}

fn vectors() -> Vec<Vector> {
    let text = include_str!("../vectors/vdf.txt");
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|line| {
            let f: Vec<&str> = line.split(' ').collect();
            assert_eq!(f.len(), 6, "six fields a line");
            let elem = |s: &str| Elem::from_slice(&unhex(s).unwrap()).unwrap();
            Vector {
                seed: unhex(f[0]).unwrap().try_into().unwrap(),
                t: f[1].parse().unwrap(),
                x: elem(f[2]),
                y: elem(f[3]),
                l: u128::from_str_radix(f[4], 16).unwrap(),
                proof: elem(f[5]),
            }
        })
        .collect()
}

#[test]
fn there_are_vectors_at_the_sizes_the_design_names() {
    let v = vectors();
    assert_eq!(v.len(), 17);
    assert!(v.iter().any(|v| v.t == 900_000) && v.iter().any(|v| v.t == 3_370_000));
}

#[test]
fn inputs_and_challenges_match_python() {
    for v in vectors() {
        assert_eq!(hash_to_group(&v.seed), v.x, "t = {}", v.t);
        assert_eq!(challenge(&v.x, &v.y, v.t), v.l, "t = {}", v.t);
    }
}

#[test]
fn every_python_proof_verifies_and_no_other_does() {
    let all = vectors();
    for v in &all {
        assert!(
            vdf().verify(&v.x, v.t, &v.y, &v.proof).is_ok(),
            "t = {}",
            v.t
        );
    }
    // A proof moved to another vector's statement is refused.
    for pair in all.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if a.proof == b.proof {
            // Up to 127 squarings 2^t is below every challenge, so the proof is the identity.
            assert!(a.t < 128 && b.t < 128);
            continue;
        }
        assert!(vdf().verify(&a.x, a.t, &a.y, &b.proof).is_err());
        assert!(vdf().verify(&a.x, a.t, &b.y, &a.proof).is_err());
        if a.x != b.x {
            assert!(vdf().verify(&b.x, a.t, &a.y, &a.proof).is_err());
        }
    }
}

/// Runs the delay and makes the proof on one backend, three ways, and compares each with
/// Python's.
fn outputs_match<B: draupnir_entropy::mont::Backend>(longest: u64) {
    let f = Vdf::<B>::new();
    for v in vectors().iter().filter(|v| v.t <= longest) {
        assert_eq!(f.evaluate(&v.x, v.t), v.y, "t = {}", v.t);
        let p = f.prove(&v.x, v.t, ProofPlan::for_memory(v.t, 8 << 20));
        assert_eq!((p.y, p.proof), (v.y, v.proof), "t = {}", v.t);
        if v.t <= 65_536 {
            assert_eq!(f.prove_low_memory(&v.x, v.t, &v.y), v.proof, "t = {}", v.t);
        }
    }
}

#[test]
fn outputs_and_proofs_match_python_with_64_bit_limbs() {
    outputs_match::<b64::Ctx>(900_000);
}

#[test]
fn outputs_and_proofs_match_python_with_32_bit_limbs() {
    outputs_match::<b32::Ctx>(900_000);
}

#[test]
fn outputs_and_proofs_match_python_with_28_bit_limbs() {
    outputs_match::<b28::Ctx>(900_000);
}

/// The staked round's delay, 3.37 million squarings: a few seconds on each backend.
#[test]
#[ignore = "about ten seconds; run with --ignored"]
fn the_round_delay_matches_python() {
    outputs_match::<b64::Ctx>(3_370_000);
    outputs_match::<b32::Ctx>(3_370_000);
    outputs_match::<b28::Ctx>(3_370_000);
}
