//! The whole-number doubles of `src/double.rs` against the machine's: each operation Dragon Tiger's
//! view makes (a whole number, divided by a whole count, summed, then halved and rounded as
//! `Math.round` does) gives the same double the TypeScript's floats give. The check that held the
//! same arithmetic went with `chain/dream-catcher` (`docs/build/REMOVED.md`); this one holds it here.
#![allow(clippy::float_arithmetic)]
use mine_core::Rng;
use mine_skill::double::Double;

fn value(d: Double) -> f64 {
    d.m as f64 * 2f64.powi(d.e)
}

/// JavaScript's `Math.round`: a half goes up.
fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 {
        f + 1.0
    } else {
        f
    }
}

#[test]
fn each_operation_gives_the_machines_double() {
    let mut rng = Rng::seeded(7);
    for _ in 0..200_000 {
        let n = rng.int(10_000);
        let c = 1 + rng.int(60);
        assert_eq!(value(Double::int(n)), n as f64);
        assert_eq!(
            value(Double::int(n).over(c)),
            n as f64 / c as f64,
            "{n} / {c}"
        );
        let k = rng.int(10_000);
        let d = 1 + rng.int(60);
        let sum = Double::int(n).over(c).plus(Double::int(k).over(d));
        assert_eq!(
            value(sum),
            n as f64 / c as f64 + k as f64 / d as f64,
            "{n} / {c} + {k} / {d}"
        );
    }
}

#[test]
fn a_running_sum_halved_and_rounded_is_the_typescripts() {
    let mut rng = Rng::seeded(11);
    for _ in 0..20_000 {
        let terms = 1 + rng.int(8);
        let (mut exact, mut float) = (Double::ZERO, 0f64);
        for _ in 0..terms {
            let (n, c) = (rng.int(5_000), 1 + rng.int(8));
            exact = exact.plus(Double::int(n).over(c));
            float += n as f64 / c as f64;
            assert_eq!(value(exact), float);
        }
        assert_eq!(
            exact.half_rounded() as f64,
            js_round(float / 2.0),
            "{float}"
        );
    }
}
