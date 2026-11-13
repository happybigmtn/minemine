//! What a client reads of the market from the kernel's globals leaf is the kernel's own state:
//! `kcodec::read_market` against `kcodec::globals`, with every part of the leaf that varies in
//! length before the market filled in, so that a reader that steps wrongly lands on other bytes.
use mine_kernel::{AccountId, GameId, State};
use mine_node::{
    exec::{globals_key, stake_key},
    kcodec,
    local::Local,
};

fn local() -> Local {
    Local {
        validators: 4,
        players: 4,
        base_port: 0,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
    }
}

fn agrees(s: &State) {
    let m = kcodec::read_market(&kcodec::globals(s)).expect("the leaf reads");
    assert_eq!(
        (m.height, m.time_ms, m.epoch, m.day),
        (s.height, s.time_ms, s.epoch, s.day)
    );
    assert_eq!(
        (m.genesis, m.mined, m.burned, m.unchecked),
        (
            s.supply.genesis,
            s.supply.mined,
            s.supply.burned,
            s.supply.unchecked
        )
    );
    assert_eq!(
        (m.embers, m.embers_destroyed),
        (s.supply.embers, s.supply.embers_destroyed)
    );
    assert_eq!(m.staking_open, s.opened.staking);
    assert_eq!((m.pool_embers, m.pool_mine), (s.pool.embers, s.pool.mine));
    assert_eq!(
        (m.bank_embers, m.bank_mine, m.bank_busy, m.bank_traded_epoch),
        (s.bank.embers, s.bank.mine, s.bank.busy, s.bank.traded_epoch)
    );
    assert_eq!(m.incentives, s.incentives);
}

#[test]
fn the_market_read_from_the_globals_leaf_is_the_kernels() {
    let chain = local().chain();
    let mut s = chain.kernel.clone();
    // The genesis: no Ember and no pool of them (decision 97); the leaf still carries the
    // fields, which a later lane removes with the Ember's state.
    agrees(&s);
    assert_eq!((s.pool.embers, s.pool.mine, s.bank.embers), (0, 0, 0));
    // Every field read, changed to a value of its own; and the two lists before the market
    // made longer, so the reader's steps are the writer's.
    s.mining.landed.push((7, 0b1011));
    s.mining.landed.push((8, 1));
    s.suspended.insert(GameId(3));
    s.suspended.insert(GameId(9));
    s.opened.staking = !s.opened.staking;
    s.supply.burned = 11;
    s.supply.unchecked = 12;
    s.supply.embers_destroyed = 13;
    s.pool.embers += 14;
    s.pool.mine += 15;
    s.bank.embers += 16;
    s.bank.mine = 17;
    s.bank.busy = !s.bank.busy;
    s.bank.traded_epoch = 18;
    s.incentives += 19;
    agrees(&s);
    // A leaf cut short is not a market.
    let leaf = kcodec::globals(&s);
    assert_eq!(kcodec::read_market(&leaf[..300]), None);
}

#[test]
fn the_stakes_and_the_globals_keys_are_the_ones_the_root_holds() {
    let chain = local().chain();
    let (leaf, _) = chain.prove(&globals_key());
    assert_eq!(leaf, Some(kcodec::globals(&chain.kernel)));
    // No stake at genesis: the key proves absence, and it is not the account's key.
    let any = AccountId([7; 32]);
    assert_eq!(chain.prove(&stake_key(&any.0)).0, None);
    assert_eq!(&stake_key(&any.0)[..2], b"ks");
}
