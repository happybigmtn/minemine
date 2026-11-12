//! The house seats' strategy is the chain's own (`lane/fair`): the one-round equilibrium mix,
//! drawn per seat. These tests pin it; the TypeScript does not.
use mine_core::{GameModule, HeatConfig, Json, PhaseKind, Rng};
use mine_dragon_tiger::{equilibrium, house, odds_for, DragonTiger, MIX_PARTS};

fn config(seats: usize) -> HeatConfig {
    HeatConfig {
        game: "dragon-tiger".into(),
        seats,
        buy_in: "1000".into(),
        payout_bps: vec![10_000],
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: Json::Obj(Default::default()),
    }
}

/// A heat at its first pick.
fn at_pick(seats: usize, seed: i32) -> mine_dragon_tiger::DtState {
    let game = DragonTiger;
    let mut rng = Rng::seeded(seed);
    let mut s = game.init(&config(seats), &mut rng).unwrap();
    while game.phase(&s).kind != PhaseKind::Act {
        s = game.advance(&s, &mut rng).0;
    }
    s
}

#[test]
fn a_level_shoe_is_an_even_mix_and_a_sure_side_is_certain() {
    for seats in 2..=8 {
        assert!((equilibrium((10, 1), (10, 1), seats) - MIX_PARTS / 2).abs() <= 1);
        assert_eq!(equilibrium((10, 1), (0, 1), seats), MIX_PARTS);
    }
}

#[test]
fn at_the_mix_either_side_is_worth_the_same() {
    // The favourite at 24 of 40 against 16, eight seats: check the expected share by summing the
    // binomial, in floats, on either side of the chance found.
    let (pf, pd, n) = (24.0f64, 16.0f64, 8);
    let x = equilibrium((24, 1), (16, 1), n) as f64 / MIX_PARTS as f64;
    let share = |q: f64| -> f64 { (1.0 - (1.0 - q).powi(n as i32)) / (n as f64 * q) };
    let edge = |q: f64| pf * share(q) - pd * share(1.0 - q);
    assert!(edge(x - 2.0 / MIX_PARTS as f64) > 0.0 && edge(x + 2.0 / MIX_PARTS as f64) < 0.0);
    assert!(x > 0.5 && x < 0.8, "{x}");
}

#[test]
fn seven_house_seats_draw_on_their_own_and_hit_the_mix() {
    let mut fav = 0;
    let mut all_same = 0;
    let mut calls = 0;
    let mut want = 0.0;
    let mut agree = 0.0;
    for seed in 0..400 {
        let s = at_pick(8, seed);
        let odds = odds_for(&s.shoe, s.dragon.rank);
        let favourite = odds.favourite().as_str();
        let (f, d) = if favourite == "dragon" {
            (odds.below, odds.above)
        } else {
            (odds.above, odds.below)
        };
        let q = equilibrium((f, 1), (d, 1), 8) as f64 / MIX_PARTS as f64;
        want += q;
        agree += q.powi(7) + (1.0 - q).powi(7);
        let picks: Vec<String> = (1..8)
            .map(|seat| {
                let mut rng = Rng::seeded(seed * 8 + seat as i32);
                house(&s, seat, &mut rng)[0].kind.clone()
            })
            .collect();
        fav += picks.iter().filter(|p| *p == favourite).count();
        calls += picks.len();
        all_same += usize::from(picks.iter().all(|p| *p == picks[0]));
    }
    let got = fav as f64 / calls as f64;
    let want = want / 400.0;
    assert!((got - want).abs() < 0.03, "{got} against {want}");
    // Seven independent draws all agree as often as the mix says they should (a few heats in a
    // hundred), not always, as seven `chalk` seats did.
    assert!(
        (all_same as f64 - agree).abs() < 3.0 * agree.sqrt() + 3.0,
        "{all_same} against {agree}"
    );
}

#[test]
fn the_house_draw_is_pinned() {
    let s = at_pick(8, 7);
    let calls: Vec<String> = (0..8)
        .map(|seat| {
            house(&s, seat, &mut Rng::seeded(seat as i32))[0]
                .kind
                .clone()
        })
        .collect();
    assert_eq!(
        calls,
        ["dragon", "tiger", "dragon", "tiger", "tiger", "tiger", "dragon", "tiger"]
    );
}
