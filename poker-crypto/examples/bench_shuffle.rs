//! Native benchmark for `mine-poker-crypto`'s real BLS12-381 Bayer-Groth shuffle backend,
//! PoP, DLEQ, and full 2-of-2 heads-up hand cryptographic workload.
//!
//! Run with:
//! `cargo run --release -p mine-poker-crypto --features prover --example bench_shuffle`
use mine_poker_crypto::{ctx, deck, group, key, reveal, shuffle};
use std::time::Instant;

fn median_ms(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    let n = samples.len();
    if n & 1 == 1 {
        samples[n / 2]
    } else {
        (samples[n / 2 - 1] + samples[n / 2]) / 2.0
    }
}

fn main() {
    let iters = 10usize;
    let h0 = ctx::hand_ctx(&[1u8; 32], &[2u8; 32], 42, 0, &[[0xa0; 32], [0xb0; 32]]);
    let (x0, y0) = key::share_from_seed(&[0x5e; 32], 0);
    let (x1, y1) = key::share_from_seed(&[0x5f; 32], 1);
    let joint = group::add(&y0, &y1);

    // Warm up OnceLock CommitmentKey (one-time per-process derivation, zero Box::leak).
    let t_ck = Instant::now();
    let _ = shuffle::commitment_generators();
    let ck_init_ms = t_ck.elapsed().as_secs_f64() * 1_000.0;

    let inn = deck::initial_deck(&h0, &joint);
    let hk = ctx::extend(&h0, "key", &[]);

    let mut pop_prove = Vec::with_capacity(iters);
    let mut pop_verify = Vec::with_capacity(iters);
    let mut shuffle_prove = Vec::with_capacity(iters);
    let mut shuffle_verify = Vec::with_capacity(iters);
    let mut dleq_prove = Vec::with_capacity(iters);
    let mut dleq_verify = Vec::with_capacity(iters);

    let mut last_out = inn;
    let mut last_proof = Vec::new();

    for i in 0..iters {
        let seed_p = ctx::keccak(&[&hk, b"bench-p", &(i as u64).to_be_bytes()]);
        let seed_m = ctx::keccak(&[&hk, b"bench-m", &(i as u64).to_be_bytes()]);
        let perm = shuffle::sample_perm(&seed_p);
        let masks = shuffle::sample_masks(&seed_m);

        let t0 = Instant::now();
        let pop = key::prove_pop(&h0, 0, &x0);
        pop_prove.push(t0.elapsed().as_secs_f64() * 1_000.0);

        let t0 = Instant::now();
        key::verify_pop(&h0, 0, &y0, &pop).expect("pop verifies");
        pop_verify.push(t0.elapsed().as_secs_f64() * 1_000.0);

        let t0 = Instant::now();
        let (out, proof) =
            shuffle::prove_shuffle(&hk, &inn, &perm, &masks, &joint).expect("shuffle proves");
        shuffle_prove.push(t0.elapsed().as_secs_f64() * 1_000.0);

        let t0 = Instant::now();
        shuffle::verify_shuffle(&hk, &inn, &out, &proof, &joint).expect("shuffle verifies");
        shuffle_verify.push(t0.elapsed().as_secs_f64() * 1_000.0);

        let t0 = Instant::now();
        let (tok, dleq) =
            reveal::prove_token(&hk, 0, 1, &y0, &out[1].u, &x0).expect("token proves");
        dleq_prove.push(t0.elapsed().as_secs_f64() * 1_000.0);

        let t0 = Instant::now();
        reveal::verify_dleq(&hk, 0, 1, &y0, &out[1].u, &tok, &dleq).expect("dleq verifies");
        dleq_verify.push(t0.elapsed().as_secs_f64() * 1_000.0);

        last_out = out;
        last_proof = proof;
    }

    // Verify 2-of-2 decode on position 0 after second shuffle.
    let hk2 = ctx::extend(&hk, "shuffle0", &[]);
    let perm1 = shuffle::sample_perm(&ctx::keccak(&[&hk2, b"p1"]));
    let masks1 = shuffle::sample_masks(&ctx::keccak(&[&hk2, b"m1"]));
    let (out2, proof2) = shuffle::prove_shuffle(&hk2, &last_out, &perm1, &masks1, &joint).unwrap();
    shuffle::verify_shuffle(&hk2, &last_out, &out2, &proof2, &joint).unwrap();
    let t0 = group::mul(&out2[0].u, &x0);
    let t1 = group::mul(&out2[0].u, &x1);
    let card0 = deck::card_index(&group::sub(&out2[0].v, &group::add(&t0, &t1)))
        .expect("decodes to valid card");

    // Calculate call sizes (JSON hex-encoded as sent in PlayCall::Act).
    let shuffle_json_bytes = 48 + (deck::DECK_BYTES * 2 + 2) + (last_proof.len() * 2 + 2);
    // Full showdown hand crypto calls: 2 keys + 2 shuffles + 2*(2 holes + 3 flop + 1 turn + 1 river + 2 showdown) tokens.
    let total_tokens_per_hand = 2 * (2 + 3 + 1 + 1 + 2); // 18 tokens total across both seats
    let hand_crypto_raw_bytes = 2 * (group::POINT_BYTES + key::POP_BYTES)
        + 2 * (deck::DECK_BYTES + last_proof.len())
        + total_tokens_per_hand * (group::POINT_BYTES + reveal::DLEQ_BYTES);

    println!("=== mine-poker-crypto Bayer-Groth BLS12-381 Native Benchmark ({iters} iters) ===");
    println!("TOY flag:               {}", shuffle::TOY);
    println!("CommitmentKey init:     {ck_init_ms:.2} ms (one-time OnceLock, 0 Box::leak)");
    println!(
        "PoP prove  (median):    {:.3} ms",
        median_ms(&mut pop_prove)
    );
    println!(
        "PoP verify (median):    {:.3} ms",
        median_ms(&mut pop_verify)
    );
    println!(
        "Shuffle prove (median): {:.2} ms",
        median_ms(&mut shuffle_prove)
    );
    println!(
        "Shuffle verify(median): {:.2} ms",
        median_ms(&mut shuffle_verify)
    );
    println!(
        "DLEQ prove (median):    {:.3} ms",
        median_ms(&mut dleq_prove)
    );
    println!(
        "DLEQ verify(median):    {:.3} ms",
        median_ms(&mut dleq_verify)
    );
    println!("Deck raw bytes:         {} B", deck::DECK_BYTES);
    println!(
        "Shuffle proof raw bytes:{} B (version=0x{:02x}, {} G1 + {} Fr)",
        last_proof.len(),
        shuffle::PROOF_VERSION,
        shuffle::PROOF_POINTS,
        shuffle::PROOF_SCALARS
    );
    println!("Shuffle call JSON bytes:~{shuffle_json_bytes} B (limit poker_call_max = 65536 B)");
    println!("PoP bytes:              {} B", key::POP_BYTES);
    println!("DLEQ bytes:             {} B", reveal::DLEQ_BYTES);
    println!(
        "Full showdown crypto:   {hand_crypto_raw_bytes} B raw (~{} B hex-JSON)",
        hand_crypto_raw_bytes * 2 + 1024
    );
    println!("Sanity decoded card[0]: {card0}");
}
