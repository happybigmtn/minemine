//! Dedicated zero-bankroll integration test verifying `mine-web` light client `casino_limits_with_globals`
//! picks up `rules_version = 2` from the proven `kg` globals leaf with zero manual reload (PRRP-151).

use mine_core::{hex, parse_hex, Json};
use mine_gateway::hub::{block_message, Subscription};
use mine_web::{
    harness::{key_hex, local as base_local, World},
    page::Page,
};

fn field(answer: &str, path: &[&str]) -> Json {
    let mut j = Json::parse(answer).unwrap();
    for p in path {
        j = j.get(p).cloned().unwrap_or(Json::Null);
    }
    j
}

fn reply(world: &World, key: &str) -> String {
    let (leaf, proof) = world.sim.chain.prove(&parse_hex(key).unwrap());
    Json::obj([
        ("t", Json::from("read")),
        ("key", Json::from(key)),
        ("height", Json::Int(world.sim.chain.head.height as i64)),
        (
            "leaf",
            leaf.map(|l| Json::from(hex(&l))).unwrap_or(Json::Null),
        ),
        ("proof", Json::from(hex(&proof.encode()))),
    ])
    .canonical()
}

#[test]
fn casino_limits_tracks_rules_version_2_from_proven_globals_without_reload() {
    // Dedicated binary process: zero-bankroll settled mode (`house_mine: None` -> `allocation = 0`, `lp_target = 5M`).
    let mut world = World::new(base_local());
    assert_eq!(world.sim.chain.kernel.house.cash, 0);
    assert!(world.sim.chain.kernel.params.house.lp_target > 0);

    let key = world.sim.local.player_key(3);
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();

    let sub = Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    let msg = block_message(&world.step(Vec::new(), true), &sub);
    page.block(&msg.canonical());

    let bank_key = page.casino_key("bank", 0, "").unwrap();
    let exposure_key = page.casino_key("exposure", 100, "").unwrap();
    let globals_key = page.casino_key("globals", 0, "").unwrap();

    // Under rules_version = 1 at 0 cash: headroom = 100 MINE (2% of 5k), longHeadroom = 25 MINE (0.5% of 5k).
    let lim_v1 = page.casino_limits_with_globals(
        100,
        &reply(&world, &bank_key),
        &reply(&world, &exposure_key),
        Some(&reply(&world, &globals_key)),
    );
    assert_eq!(field(&lim_v1, &["status"]).as_str(), Some("proven"));
    assert_eq!(field(&lim_v1, &["rulesVersion"]).as_int(), Some(1));
    assert_eq!(
        field(&lim_v1, &["headroom"]).as_str(),
        Some((100 * mine_kernel::MINE).to_string().as_str())
    );
    assert_eq!(
        field(&lim_v1, &["longHeadroom"]).as_str(),
        Some((25 * mine_kernel::MINE).to_string().as_str())
    );

    // Activate rules_version = 2 on-chain via height-gated pending upgrade.
    let target = world.sim.chain.kernel.height + 1;
    world.sim.chain.kernel.pending_upgrade = Some(mine_kernel::PendingUpgrade {
        rules_version: 2,
        height: target,
        not_before_ms: 0,
    });
    let msg2 = block_message(&world.step(Vec::new(), true), &sub);
    page.block(&msg2.canonical());
    assert_eq!(world.sim.chain.kernel.rules_version, 2);

    // Without reloading the page/session, the very next limits proof with `kg` picks up
    // `rules_version = 2` and immediately exposes 50,000 MINE normal / 20,000 MINE long headroom
    // and 1,000,000 MINE capacity!
    let lim_v2 = page.casino_limits_with_globals(
        100,
        &reply(&world, &bank_key),
        &reply(&world, &exposure_key),
        Some(&reply(&world, &globals_key)),
    );
    assert_eq!(field(&lim_v2, &["status"]).as_str(), Some("proven"));
    assert_eq!(field(&lim_v2, &["rulesVersion"]).as_int(), Some(2));
    assert_eq!(
        field(&lim_v2, &["headroom"]).as_str(),
        Some((50_000 * mine_kernel::MINE).to_string().as_str())
    );
    assert_eq!(
        field(&lim_v2, &["longHeadroom"]).as_str(),
        Some((20_000 * mine_kernel::MINE).to_string().as_str())
    );
    assert_eq!(
        field(&lim_v2, &["load", "capacity"]).as_str(),
        Some((1_000_000 * mine_kernel::MINE).to_string().as_str())
    );
}
