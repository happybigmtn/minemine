mod common;
use common::*;

#[test]
fn eight_ordinary_seats_play_a_whole_heat_of_roulette_and_the_pool_is_divided() {
    let mut sim = Sim::new(8, |_| {});
    let before: Vec<u128> = (0..8).map(|i| sim.mine_of(&user(i))).collect();
    let sends = (0..8).map(|i| sim.enter(user(i), 0)).collect();
    sim.block(200, sends);
    let events = sim.block(200, Vec::new());
    let tables = seated(&events);
    assert_eq!(tables.len(), 1);
    let table = tables[0].0;
    let start = sim.tables.clock;
    let all = sim.play_out(
        table,
        |_, seat| Some((["dozen-1", "dozen-2", "dozen-3", "low"][seat % 4], 600)),
        |_, _| true,
    );
    let (scores, penalties, split) = settled(&all, table).expect("the heat settled");
    assert_eq!(scores.len(), 8);
    assert!(penalties.iter().all(|p| *p == 0));
    let pool = 8 * mine_kernel::MINE;
    assert_eq!(split.iter().sum::<u128>(), pool * 98 / 100);
    let after: Vec<u128> = (0..8).map(|i| sim.mine_of(&user(i))).collect();
    let net: i128 = after
        .iter()
        .zip(&before)
        .map(|(a, b)| *a as i128 - *b as i128)
        .sum();
    assert_eq!(net, -((pool * 2 / 100) as i128));
    let length = sim.tables.clock - start;
    assert!(
        (84_000..=84_400).contains(&length),
        "the heat took {length} ms"
    );
    assert!(sim.kernel.tables.is_empty() && sim.kernel.holds.is_empty());
}
