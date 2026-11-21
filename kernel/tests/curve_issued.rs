use mine_kernel::biz::{IssuanceCurve, SCALE};

#[test]
fn cumulative_curve_does_not_drop_when_basis_grows() {
    let curve = IssuanceCurve {
        r: 2 * SCALE,
        f: 1,
        s: 1,
    };
    // Policy values are fixtures only. For C > 1 the exact curve is
    // 2 + 2*(C-1)/C, whose whole-unit floor is 3 for both points.
    assert_eq!(curve.issued(2), 3);
    assert_eq!(
        curve.issued(2 * SCALE + 1),
        3,
        "dividing the scaled rate before multiplying the tail must not erase issuance"
    );
}

#[test]
fn curve_matches_independent_integer_vectors() {
    let mut count = 0;
    for line in include_str!("data/curve-issued.tsv").lines() {
        let values: Vec<u128> = line
            .split('\t')
            .map(|value| value.parse().expect("unsigned integer vector"))
            .collect();
        let [r, f, s, cum, expected]: [u128; 5] = values.try_into().expect("five vector fields");
        assert_eq!(
            IssuanceCurve { r, f, s }.issued(cum),
            expected,
            "r={r}, f={f}, s={s}, cum={cum}"
        );
        count += 1;
    }
    assert_eq!(
        count, 2132,
        "the frozen independent vector set is incomplete"
    );
}
