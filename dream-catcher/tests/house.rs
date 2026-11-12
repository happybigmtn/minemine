//! The house seats' strategy is the chain's own (`lane/fair`): the wheel's one-round equilibrium,
//! drawn per seat. These tests pin it; the TypeScript does not.
use mine_core::{GameModule, HeatConfig, Json, PhaseKind, Rng};
use mine_dream_catcher::{equilibrium, house, prizes, DreamCatcher, MIX_PARTS};

fn at_pick(seats: usize, seed: i32) -> mine_dream_catcher::State {
    let config = HeatConfig {
        game: "dream-catcher".into(),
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
    let mut s = DreamCatcher.init(&config, &mut rng).unwrap();
    while DreamCatcher.phase(&s).kind != PhaseKind::Act {
        s = DreamCatcher.advance(&s, &mut rng).0;
    }
    s
}

/// What a seat expects on a number when the others pick with `q`, in floats: worth times the
/// mean share of the split.
fn expect(worth: f64, q: f64, n: i32) -> f64 {
    worth
        * if q == 0.0 {
            1.0
        } else {
            (1.0 - (1.0 - q).powi(n)) / (n as f64 * q)
        }
}

#[test]
fn every_number_picked_is_worth_the_same_and_one_left_out_is_worth_less() {
    for seats in [2usize, 4, 8] {
        let s = at_pick(seats, 3);
        let chances = equilibrium(&s);
        let sum: i128 = chances.iter().sum();
        assert!(
            (sum - MIX_PARTS).abs() <= chances.len() as i128,
            "{chances:?}"
        );
        let prize = prizes(&s);
        let worth: Vec<f64> = (0..prize.len())
            .map(|f| (s.o.panes[f] * prize[f]) as f64)
            .collect();
        let n = seats as i32;
        let values: Vec<f64> = (0..worth.len())
            .map(|f| expect(worth[f], chances[f] as f64 / MIX_PARTS as f64, n))
            .collect();
        let level = values
            .iter()
            .zip(&chances)
            .filter(|(_, &c)| c > 0)
            .map(|(v, _)| *v)
            .fold(f64::MAX, f64::min);
        for (f, &c) in chances.iter().enumerate() {
            if c > 0 {
                assert!(
                    (values[f] - level).abs() / level < 0.02,
                    "{seats}: {values:?} {chances:?}"
                );
            } else {
                assert!(worth[f] <= level * 1.02, "{seats}: {values:?} {chances:?}");
            }
        }
    }
}

#[test]
fn seven_house_seats_draw_on_their_own() {
    let mut all_same = 0;
    for seed in 0..200 {
        let s = at_pick(8, seed);
        let picks: Vec<String> = (1..8)
            .map(|seat| {
                house(&s, seat, &mut Rng::seeded(seed * 8 + seat as i32))[0]
                    .kind
                    .clone()
            })
            .collect();
        all_same += usize::from(picks.iter().all(|p| *p == picks[0]));
    }
    assert_eq!(all_same, 0);
}
