//! The committed result (`docs/build/par/span-solver.json`), whose cost the chain freezes
//! (`mine-house`, `games/span.rs`, held to the file by `tests/par_span.rs`), is this solver's:
//! the fresh eight-deck shoe solved again here gives exactly its fractions, residue by residue.

use span_solver::num::V;
use span_solver::{fresh, solve, total};

fn decimal(s: &str) -> V {
    let (neg, digits) = match s.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, s),
    };
    let v = digits
        .bytes()
        .fold(V::ZERO, |a, d| a.mul(V::int(10)).add(V::int(usize::from(d - b'0'))));
    if neg {
        v.neg()
    } else {
        v
    }
}

fn field(json: &str, key: &str, part: &str) -> String {
    let at = json.find(&format!("\"{key}\"")).expect(key);
    let rest = &json[at..];
    let p = rest.find(&format!("\"{part}\": \"")).expect(part) + part.len() + 5;
    let rest = &rest[p..];
    rest[..rest.find('"').expect("end")].to_string()
}

#[test]
fn the_committed_fractions_are_this_solver_s() {
    let json = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/build/par/span-solver.json"
    ))
    .expect("the committed result");
    let ups: Vec<u8> = (1..=10).collect();
    let (sum, _) = total(&solve(&fresh(8), &ups));
    let staked = sum.extra.add(V::int(1));
    let f = |k: &str, p: &str| decimal(&field(&json, k, p));
    // net = num / den  <=>  net · den = num, in every lane.
    assert!(sum.net.mul(f("net", "den")).same(&f("net", "num")));
    assert!(staked.mul(f("staked", "den")).same(&f("staked", "num")));
    // cost = -net / staked  <=>  cost · staked = -net.
    assert!(f("cost", "num")
        .mul(staked)
        .same(&f("cost", "den").mul(sum.net.neg())));
}
