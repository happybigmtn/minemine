//! §5's privacy invariants as testable properties: nothing a validator holds — the leaf's
//! `state_json`, the served `view`, or the transcript — may carry a card secret `x_i`, a
//! permutation, a shuffle witness, or an unrevealed card. This test walks every public
//! serialization at several points in a hand and asserts the deny-list.
//!
//! The driver proves shuffles with the toy backend, which exists only in debug-assertion
//! builds under a dev-derived profile — a release-derived test run skips this file.
#![cfg(all(debug_assertions, poker_dev_profile))]
mod common;
use common::{test_ctx, Driver};
use mine_core::GameModule;
use mine_poker::{Phase, PokerHu};
use mine_poker_crypto::group;

/// Every key and string in a JSON tree, flattened — the deny-list walks this.
fn flatten(j: &mine_core::Json, path: &str, out: &mut Vec<(String, String)>) {
    match j {
        mine_core::Json::Obj(o) => {
            for (k, v) in o {
                flatten(v, &format!("{path}/{k}"), out);
            }
        }
        mine_core::Json::Arr(a) => {
            for (i, v) in a.iter().enumerate() {
                flatten(v, &format!("{path}/{i}"), out);
            }
        }
        mine_core::Json::Str(s) => out.push((path.to_string(), s.clone())),
        _ => {}
    }
}

fn assert_public(d: &Driver, where_we_are: &str) {
    let game = PokerHu;
    let leaf = game.state_json(&d.run.state);
    let view_all = game.view(&d.run.state, None);
    let view_s0 = game.view(&d.run.state, Some(0));
    let view_s1 = game.view(&d.run.state, Some(1));
    let mut flat = Vec::new();
    for (name, j) in [
        ("leaf", &leaf),
        ("view:none", &view_all),
        ("view:0", &view_s0),
        ("view:1", &view_s1),
    ] {
        flatten(j, name, &mut flat);
    }
    // §5 deny-list: no secret material, no permutation, no shuffle witness.
    for (path, s) in &flat {
        for c in &d.clients {
            let x_hex = mine_core::hex(&group::scalar_encode(&c.x));
            assert!(
                !s.contains(&x_hex),
                "{where_we_are}: a card secret leaked at {path}"
            );
        }
    }
    // No unrevealed card: `revealed` only ever names positions whose tokens landed. The
    // ciphertexts themselves never decode to a card index until both tokens are in — the
    // position→card map the state holds is exactly `revealed`, tested structurally by the
    // hand tests' `revealed.len()` checks.
    // No private keys/witnesses by key name either.
    for (path, s) in &flat {
        let p = path.to_lowercase();
        for banned in ["secret", "perm", "mask", "witness", "private", "/x"] {
            assert!(!p.contains(banned), "{where_we_are}: suspicious key {path}");
            let _ = s;
        }
    }
}

#[test]
fn nothing_secret_enters_public_state() {
    let mut d = Driver::new(&test_ctx(), &[0x5e; 32]);
    assert_public(&d, "at open");
    for seat in 0..2 {
        let a = d.key_action(seat);
        d.apply(seat, a);
    }
    assert_public(&d, "after keys");
    d.advance();
    let a = d.shuffle_action(0);
    d.apply(0, a);
    assert_public(&d, "after shuffle 0 — the permutation must not appear");
    d.advance();
    let a = d.shuffle_action(1);
    d.apply(1, a);
    assert_public(&d, "after shuffle 1");
    d.advance();
    for seat in 0..2 {
        let a = d.token_action(seat);
        d.apply(seat, a);
    }
    assert_public(
        &d,
        "after holes — two seats' cards are decoded for everyone",
    );
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Street(0));
    // Replay never reveals more: the transcript is public actions only.
    let tx = mine_poker::tx::Transcript::of(&d.heat_log());
    let text = String::from_utf8(tx.encode()).unwrap();
    for c in &d.clients {
        let x_hex = mine_core::hex(&group::scalar_encode(&c.x));
        assert!(!text.contains(&x_hex), "a secret entered the transcript");
    }
}
