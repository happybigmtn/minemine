//! Measures the delay function. The same program runs natively and, compiled for
//! `wasm32-wasip1`, in a browser or on a phone (`web/`).
//!
//! ```text
//! draupnir-bench squarings <count> [b28|b32|b64]   time <count> squarings
//! draupnir-bench piece <t> [memory-bytes]      one piece: the delay, the delay with its proof, and the check
//! draupnir-bench verify <t> <repeats>          the check alone, repeated
//! ```
//!
//! Every line it prints is `key=value` pairs, so a page or a script can read them. Times
//! are taken with the program's own monotonic clock; a caller that does not trust that
//! clock (a browser coarsens it) times the whole run from outside and uses the counts.

#![forbid(unsafe_code)]

use std::time::Instant;

use draupnir_entropy::hash::{hex, tagged};
use draupnir_entropy::mont::{b28, b32, b64, Backend};
use draupnir_entropy::vdf::{hash_to_group, vdf, ProofPlan, Vdf};

fn backend_name() -> &'static str {
    if cfg!(any(
        target_arch = "wasm32",
        not(target_pointer_width = "64")
    )) {
        "b28"
    } else {
        "b64"
    }
}

fn squarings<B: Backend>(name: &str, count: u64) {
    let f = Vdf::<B>::new();
    let x = hash_to_group(&tagged("draupnir/bench", &[b"squarings"]));
    let start = Instant::now();
    let y = f.evaluate(&x, count);
    let secs = start.elapsed().as_secs_f64();
    println!(
        "bench=squarings backend={name} count={count} seconds={secs:.6} per_second={:.0} check={}",
        count as f64 / secs,
        hex(&y.as_bytes()[..8]),
    );
}

fn piece(t: u64, memory: u64) {
    let f = vdf();
    let x = hash_to_group(&tagged("draupnir/bench", &[b"piece"]));
    let plan = ProofPlan::for_memory(t, memory);

    let start = Instant::now();
    let y = f.evaluate(&x, t);
    let eval = start.elapsed().as_secs_f64();

    let start = Instant::now();
    let p = f.prove(&x, t, plan);
    let prove = start.elapsed().as_secs_f64();
    assert_eq!(p.y, y);

    let start = Instant::now();
    let reps = 200;
    for _ in 0..reps {
        f.verify(&x, t, &p.y, &p.proof)
            .expect("an honest proof verifies");
    }
    let verify = start.elapsed().as_secs_f64() / reps as f64;

    println!(
        "bench=piece backend={} t={t} delay_seconds={eval:.6} delay_with_proof_seconds={prove:.6} \
         proof_extra_seconds={:.6} verify_seconds={verify:.9} window={} spacing={} proof_memory_bytes={} \
         output_bytes=256 proof_bytes=256 check={}",
        backend_name(),
        prove - eval,
        plan.window,
        plan.spacing,
        plan.memory(t),
        hex(&p.proof.as_bytes()[..8]),
    );
}

fn verify(t: u64, reps: u64) {
    let f = vdf();
    let x = hash_to_group(&tagged("draupnir/bench", &[b"verify"]));
    let p = f.prove(&x, t, ProofPlan::for_memory(t, 16 << 20));
    let start = Instant::now();
    for _ in 0..reps {
        f.verify(&x, t, &p.y, &p.proof)
            .expect("an honest proof verifies");
    }
    let secs = start.elapsed().as_secs_f64();
    println!(
        "bench=verify backend={} t={t} repeats={reps} seconds_each={:.9} per_second={:.0}",
        backend_name(),
        secs / reps as f64,
        reps as f64 / secs,
    );
}

fn usage() -> ! {
    eprintln!("usage: draupnir-bench squarings <count> [b28|b32|b64] | piece <t> [memory-bytes] | verify <t> <repeats>");
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let num = |i: usize| -> u64 {
        args.get(i)
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| usage())
    };
    match args.first().map(String::as_str) {
        Some("squarings") => match args.get(2).map(String::as_str) {
            Some("b28") => squarings::<b28::Ctx>("b28", num(1)),
            Some("b32") => squarings::<b32::Ctx>("b32", num(1)),
            Some("b64") => squarings::<b64::Ctx>("b64", num(1)),
            None if backend_name() == "b28" => squarings::<b28::Ctx>("b28", num(1)),
            None => squarings::<b64::Ctx>("b64", num(1)),
            Some(_) => usage(),
        },
        Some("piece") => piece(
            num(1),
            args.get(2).and_then(|s| s.parse().ok()).unwrap_or(16 << 20),
        ),
        Some("verify") => verify(num(1), num(2)),
        _ => usage(),
    }
}
