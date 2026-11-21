//! §5's privacy invariants as testable properties with real Bayer-Groth ZK shuffle proofs:
//! nothing a validator holds — the leaf's `state_json`, the served `view`, a snapshot
//! round-trip, or the transcript — may carry a card secret `x_i`, a permutation, a shuffle
//! witness, or an unrevealed card. Runs in both debug and `--release` profiles with no `toy`
//! feature.
mod common;
use common::{test_ctx, Driver};
use mine_core::{Action, GameModule};
use mine_poker::{state_from_json, Cause, Phase, PokerHu};
use mine_poker_crypto::{deck, group, shuffle};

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
    // §5 invariant 4: `view(seat)` and `view(None)` return identical public table state.
    assert_eq!(
        view_all, view_s0,
        "{where_we_are}: view(0) diverged from view(None)"
    );
    assert_eq!(
        view_all, view_s1,
        "{where_we_are}: view(1) diverged from view(None)"
    );

    // §5 invariant 3: snapshot round-trip restores identical public state.
    let restored = state_from_json(&leaf).expect("state_json round-trips cleanly");
    assert_eq!(
        game.state_json(&restored),
        leaf,
        "{where_we_are}: snapshot round-trip diverged"
    );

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
    // No private keys/witnesses by key name either.
    for (path, _) in &flat {
        let p = path.to_lowercase();
        for banned in ["secret", "perm", "mask", "witness", "private", "/x"] {
            assert!(!p.contains(banned), "{where_we_are}: suspicious key {path}");
        }
    }
}

#[test]
fn nothing_secret_enters_public_state_and_holes_decode_locally_only() {
    let mut d = Driver::new(&test_ctx(), &[0x5e; 32]);
    assert_public(&d, "at open");
    for seat in 0..2 {
        let a = d.key_action(seat);
        assert!(d.apply(seat, a).is_none());
    }
    assert_public(&d, "after keys");
    d.advance();

    let h_s0 = d.run.state.h;
    let perm0 = shuffle::sample_perm(&mine_poker_crypto::ctx::keccak(&[
        &h_s0,
        b"test-perm",
        &[0],
    ]));
    let masks0 = shuffle::sample_masks(&mine_poker_crypto::ctx::keccak(&[
        &h_s0,
        b"test-masks",
        &[0],
    ]));
    let a0 = d.shuffle_action(0);
    assert!(d.apply(0, a0).is_none());
    assert_public(&d, "after shuffle 0");
    d.advance();

    let a1 = d.shuffle_action(1);
    assert!(d.apply(1, a1).is_none());
    assert_public(&d, "after shuffle 1");
    d.advance();

    for seat in 0..2 {
        let a = d.token_action(seat);
        assert!(d.apply(seat, a).is_none());
    }
    assert_public(&d, "after holes");
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Street(0));

    // §5 invariant 1: public revealed map is empty after Holes, yet each player locally decodes
    // its own two distinct hole cards using only its own `x_i` + opponent's Holes tokens.
    assert!(d.run.state.revealed.is_empty());
    let h0_cards = d
        .local_hole_cards(0)
        .expect("seat 0 decodes its own holes locally");
    let h1_cards = d
        .local_hole_cards(1)
        .expect("seat 1 decodes its own holes locally");
    let mut all_four = std::collections::BTreeSet::new();
    for c in [h0_cards[0], h0_cards[1], h1_cards[0], h1_cards[1]] {
        assert!(c < deck::CARDS as u8);
        assert!(all_four.insert(c), "all four hole cards must be distinct");
    }

    // §5 invariant 1: neither seat can decode opponent's holes or future board positions (4..=8)
    // using only public state + its own secret share `x_i`.
    let deck_ = *d.run.state.deck.as_deref().unwrap();
    for seat in 0..2 {
        let opp = 1 - seat;
        for pos in [opp as u8, (opp + 2) as u8, 4, 5, 6, 7, 8] {
            // Public tokens contain no opponent token for `opp`'s holes or for board positions.
            assert!(!d.run.state.tokens.contains_key(&(opp, pos)));
            // Attempting single-share decryption `V - x_seat·U` yields a random group element,
            // never a valid card point (probability 52 / r ≈ 2^-249).
            let c = &deck_[pos as usize];
            let partial = group::sub(&c.v, &group::mul(&c.u, &d.clients[seat].x));
            assert!(
                deck::card_index(&partial).is_none(),
                "single share must not decode position {pos}"
            );
        }
    }

    // §5 invariant 6 & 8 (folded-hand secrecy): button folds preflop; the transcript + winner's
    // secret share cannot decode the folder's holes, while the folder's own share still can.
    let folder = d.run.state.bets.as_ref().unwrap().to_act.unwrap();
    let winner = 1 - folder;
    d.bet(folder, Action::new("fold"));
    assert_eq!(d.run.state.terminal.as_ref().unwrap().cause, Cause::Fold);
    d.advance();
    assert!(d.run.over);
    assert!(
        d.run.state.revealed.is_empty(),
        "a preflop fold reveals zero cards publicly"
    );

    // Winner lacks folder's decryption tokens for folder's hole positions.
    for pos in [folder as u8, (folder + 2) as u8] {
        assert!(!d.run.state.tokens.contains_key(&(folder, pos)));
        // Winner's own token + winner's secret cannot decode folder's card.
        let c = &deck_[pos as usize];
        let t_winner = d.run.state.tokens.get(&(winner, pos)).unwrap();
        let attempt = group::sub(&c.v, &group::add(t_winner, t_winner));
        assert!(deck::card_index(&attempt).is_none());
    }
    // Folder with its own x_folder still decodes its own folded cards (invariant 8).
    assert!(d.local_hole_cards(folder).is_some());

    // Transcript privacy: no card secrets, no permutation hex, no mask scalars appear in transcript.
    let tx = mine_poker::tx::Transcript::of(&d.heat_log());
    let text = String::from_utf8(tx.encode()).unwrap();
    for c in &d.clients {
        let x_hex = mine_core::hex(&group::scalar_encode(&c.x));
        assert!(!text.contains(&x_hex), "a secret entered the transcript");
    }
    let perm0_hex = mine_core::hex(&perm0);
    assert!(
        !text.contains(&perm0_hex[2..]),
        "shuffle permutation entered the transcript"
    );
    for m in &masks0 {
        let m_hex = mine_core::hex(&group::scalar_encode(m));
        assert!(
            !text.contains(&m_hex[2..]),
            "shuffle mask scalar entered the transcript"
        );
    }
}
