//! The house seats' strategy is the chain's own (`lane/fair`): a draw over the settled table's
//! plays. These tests pin it; the TypeScript does not.
use mine_core::{GameModule, HeatConfig, Json, PhaseKind, Rng};
use mine_craps::house::{draw, house, playing, Play, MIX};
use mine_craps::Craps;

#[test]
fn the_plays_are_drawn_by_the_settled_tables_weights() {
    let mut rng = Rng::seeded(11);
    let n = 8_000;
    let mut counts = [0usize; 4];
    for _ in 0..n {
        let play = draw(&mut rng);
        let i = MIX.iter().position(|(p, _)| *p == play).unwrap();
        counts[i] += 1;
    }
    for (i, (_, w)) in MIX.iter().enumerate() {
        let want = n as f64 * *w as f64 / 8.0;
        assert!(
            (counts[i] as f64 - want).abs() < 4.0 * want.sqrt(),
            "{counts:?}"
        );
    }
}

#[test]
fn every_play_places_every_chip_and_seven_house_seats_spread() {
    let config = HeatConfig {
        game: "craps".into(),
        seats: 8,
        buy_in: "1000".into(),
        payout_bps: vec![6_500, 3_500],
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: Json::Obj(Default::default()),
    };
    let mut rng = Rng::seeded(5);
    let mut s = Craps.init(&config, &mut rng).unwrap();
    while Craps.phase(&s).kind != PhaseKind::Act {
        s = Craps.advance(&s, &mut rng).0;
    }
    for play in [Play::Cover, Play::Value, Play::Shark, Play::Sixes] {
        let actions = playing(&s, 0, play, &mut Rng::seeded(1));
        assert_eq!(actions.len() as i64, s.left[0], "{play:?}");
    }
    // Seven house seats in turn, each seeing the ones before: they do not all stand together.
    let mut spots = std::collections::BTreeSet::new();
    let mut state = s.clone();
    for seat in 1..8 {
        for a in house(&state, seat, &mut Rng::seeded(seat as i32)) {
            state = Craps.apply(&state, seat, &a, 0).unwrap();
            spots.insert(a.kind);
        }
    }
    assert!(spots.len() >= 4, "{spots:?}");
}
