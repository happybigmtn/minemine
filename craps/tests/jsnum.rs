//! The whole-number product against the float the TypeScript computes, for every value an option
//! allows.
use mine_craps::jsnum::{floor, mul, round, POINT_SEVEN};

#[test]
fn round_of_a_float_product_matches_the_typescript_for_every_throw_time() {
    let mut differ = 0;
    for t in 0..=60_000i64 {
        let float = t as f64 * 0.7;
        assert_eq!(round(mul(t, POINT_SEVEN)), float.round() as i64, "{t}");
        assert_eq!(floor(mul(t, POINT_SEVEN)), float.floor() as i64, "{t}");
        differ += usize::from(round(mul(t, POINT_SEVEN)) != (7 * t + 5) / 10);
    }
    // Exact arithmetic would be wrong this often.
    assert_eq!(differ, 1170);
}
