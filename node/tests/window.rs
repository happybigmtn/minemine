//! The opening and reveal window as a setting of a network's genesis (`--window-ms`,
//! `Local::window_ms`; docs/build/PHONE.md). The table layer's tests of the window itself are in
//! chain/table/tests/window.rs.
use mine_node::local::Local;

fn local(window_ms: Option<i64>) -> Local {
    Local {
        validators: 4,
        players: 8,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: true,
        window_ms,
    }
}

#[test]
fn a_network_started_with_another_window_has_it_in_its_rules_and_another_rules_hash() {
    let settled = local(None).chain();
    let wide = local(Some(1_500)).chain();
    assert_eq!(
        local(None).table_rules().window_ms,
        750,
        "the default stands"
    );
    assert_eq!(local(Some(1_500)).table_rules().window_ms, 1_500);
    assert_eq!(wide.tables.rules.window_ms, 1_500);
    // The window is a rule a buy-in pins: a table built for one window does not take a buy-in
    // pinned to the other. It is not in the chain id, which names only what genesis fixes: a
    // rules version may move the window on the same chain (`docs/build/UPGRADES.md`).
    assert_ne!(settled.config.rules_hash, wide.config.rules_hash);
    assert_eq!(settled.config.chain_id, wide.config.chain_id);
    assert_eq!(
        local(Some(750)).chain().config.rules_hash,
        settled.config.rules_hash
    );
}
