//! The house seats' strategy is the chain's own (`lane/fair`): the one-round equilibrium mix,
//! drawn per seat. These tests pin it; the TypeScript does not.
use mine_core::{GameModule, HeatConfig, Json, PhaseKind, Rng};
use mine_highlow::{equilibrium, high_odds, house, HighLow, MIX_PARTS, RANKS};

fn at_pick(seats: usize, seed: i32) -> mine_highlow::HighLowState {
    let config = HeatConfig {
        game: "highlow".into(),
        seats,
        buy_in: "1000".into(),
        payout_bps: vec![10_000],
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: Json::Obj(Default::default()),
    };
    let mut rng = Rng::seeded(seed);
    let mut s = HighLow.init(&config, &mut rng).unwrap();
    while HighLow.phase(&s).kind != PhaseKind::Act {
        s = HighLow.advance(&s, &mut rng).0;
    }
    s
}

#[test]
fn an_even_card_is_an_even_mix_and_an_ace_or_a_king_is_certain() {
    for seats in 2..=8 {
        assert!((equilibrium(6, 6, seats) - MIX_PARTS / 2).abs() <= 1);
        assert_eq!(equilibrium(12, 0, seats), MIX_PARTS);
    }
    // Nine ranks of twelve at eight seats: about three in four on the likely side.
    let x = equilibrium(9, 3, 8) as f64 / MIX_PARTS as f64;
    assert!((0.72..0.82).contains(&x), "{x}");
}

#[test]
fn seven_house_seats_draw_on_their_own_and_hit_the_mix() {
    let (mut likely, mut calls, mut all_same, mut want) = (0, 0, 0, 0.0);
    for seed in 0..400 {
        let s = at_pick(8, seed);
        let high = high_odds(s.card);
        let (side, odds) = if high * 2 >= RANKS - 1 {
            ("high", high)
        } else {
            ("low", RANKS - 1 - high)
        };
        want += equilibrium(odds, RANKS - 1 - odds, 8) as f64 / MIX_PARTS as f64;
        let picks: Vec<String> = (1..8)
            .map(|seat| {
                house(&s, seat, &mut Rng::seeded(seed * 8 + seat as i32))[0]
                    .kind
                    .clone()
            })
            .collect();
        likely += picks.iter().filter(|p| *p == side).count();
        calls += picks.len();
        all_same += usize::from(picks.iter().all(|p| *p == picks[0]));
    }
    let got = likely as f64 / calls as f64;
    let want = want / 400.0;
    assert!((got - want).abs() < 0.03, "{got} against {want}");
    assert!(all_same < 200, "{all_same}");
}
