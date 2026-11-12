//! A page trades at the island's pool against a chain driven in one process: what it signs the
//! chain takes, what it believes of the pool, its Embers and its stake is proven, and how a
//! swap fared is read from what the proven leaves show moved.
use commonware_cryptography::Signer as _;
use mine_core::{hex, parse_hex, Json};
use mine_gateway::hub::{block_message, Subscription};
use mine_kernel::{AccountId, MINE};
use mine_node::{
    exec::{globals_key, stake_key},
    types::{key_of, Tx},
};
use mine_web::{
    harness::{key_hex, local, World},
    page::Page,
};

fn field<'a>(json: &'a Json, path: &[&str]) -> &'a Json {
    path.iter()
        .fold(json, |at, key| at.get(key).unwrap_or(&Json::Null))
}

fn amount(json: &Json, path: &[&str]) -> u128 {
    field(json, path).as_str().unwrap().parse().unwrap()
}

struct Trader {
    world: World,
    page: Page,
    id: AccountId,
}

impl Trader {
    /// Player 0 of a local network holds ordinary MINE, sent by the treasury at genesis.
    fn new() -> Trader {
        let world = World::new(local());
        let key = world.sim.local.player_key(0);
        let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
        page.describe(&world.description().canonical()).unwrap();
        page.market(true);
        let id = AccountId(key_of(&key.public_key()));
        let mut t = Trader { world, page, id };
        // Two blocks: the second is proven with the first as the block before it.
        t.next(Vec::new(), |_| {});
        t.next(Vec::new(), |_| {});
        t
    }

    fn nonce(&self) -> u64 {
        self.world.sim.chain.kernel.accounts[&self.id].nonce
    }

    fn tx(signed: &str) -> Tx {
        let signed = Json::parse(signed).unwrap();
        Tx::decode(&parse_hex(field(&signed, &["tx"]).as_str().unwrap()).unwrap()).unwrap()
    }

    /// The next block with `txs`, as the page takes it; `bend` may alter the gateway's message.
    fn next(&mut self, txs: Vec<Tx>, bend: impl FnOnce(&mut Json)) -> Json {
        let sub = Subscription {
            on: true,
            full: true,
            watch: self.page.0.watch(),
            ..Subscription::default()
        };
        let mut message = block_message(&self.world.step(txs, true), &sub);
        bend(&mut message);
        let answer = Json::parse(&self.page.block(&message.canonical())).unwrap();
        assert_eq!(field(&answer, &["status"]).as_str(), Some("final"));
        field(&answer, &["blocks"]).as_arr().unwrap()[0].clone()
    }
}

#[test]
fn the_page_watches_the_market_and_its_stake_beside_its_account() {
    let t = Trader::new();
    let watch = t.page.0.watch();
    assert_eq!(watch.len(), 3);
    assert!(watch.contains(&globals_key()) && watch.contains(&stake_key(&t.id.0)));
}

#[test]
fn a_swap_each_way_is_in_by_proven_state_and_receives_what_the_page_quoted() {
    let mut t = Trader::new();
    let block = t.next(Vec::new(), |_| {});
    assert_eq!(field(&block, &["faults"]).as_arr().unwrap().len(), 0);
    // The pool of GDD 9.5, proven: 100,000 Embers against 100 million MINE.
    let pool = t.world.sim.chain.kernel.pool;
    assert_eq!(
        amount(&block, &["island", "market", "poolEmbers"]),
        pool.embers
    );
    assert_eq!(amount(&block, &["island", "market", "poolMine"]), pool.mine);
    assert_eq!(pool.mine / pool.embers, 1000);
    // No stake: proven absent, read as a stake of nothing.
    assert_eq!(amount(&block, &["island", "stake", "staked"]), 0);
    let mine0 = amount(&block, &["account", "mine"]);
    assert_eq!(amount(&block, &["account", "embers"]), 0);
    // Half of the ordinary MINE player 0 holds, in whole MINE, for Embers. The fee is 0.25% of
    // what is sold; the quote is the kernel's.
    let sold = mine0 / 2 / MINE * MINE;
    assert!(sold >= 10 * MINE, "player 0 holds ordinary MINE: {mine0}");
    let quote = Json::parse(&t.page.quote("mine", &sold.to_string()).unwrap()).unwrap();
    let fee = sold / 400;
    assert_eq!(amount(&quote, &["fee"]), fee);
    let out = amount(&quote, &["out"]);
    let least = out / 100 * 99;
    let nonce = t.nonce();
    let signed = t
        .page
        .swap("mine", &sold.to_string(), &least.to_string(), nonce)
        .unwrap();
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["kind"]).as_str(), Some("swap"));
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(amount(&block, &["account", "mine"]), mine0 - sold);
    // Alone in its batch, the swap received exactly the quote.
    let embers = amount(&block, &["account", "embers"]);
    assert_eq!(embers, out);
    assert!(embers > sold / 1000 / 100 * 99 && embers < sold / 1000);
    // The pool moved, proven: its MINE rose by what was sold less the fee.
    assert_eq!(
        amount(&block, &["island", "market", "poolMine"]),
        pool.mine + sold - fee
    );

    // And back: all the Embers for MINE.
    let quote = Json::parse(&t.page.quote("ember", &embers.to_string()).unwrap()).unwrap();
    let back = amount(&quote, &["out"]);
    let nonce = t.nonce();
    let signed = t
        .page
        .swap("ember", &embers.to_string(), &back.to_string(), nonce)
        .unwrap();
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(amount(&block, &["account", "embers"]), 0);
    assert_eq!(amount(&block, &["account", "mine"]), mine0 - sold + back);
    // Two fees of a quarter of a percent, the second on what the first left: the round trip
    // cost just under half a percent.
    let cost = sold - back;
    assert!(cost > sold / 201 && cost < sold / 199, "{cost}");
}

#[test]
fn a_swap_whose_least_is_not_met_is_refused_by_proven_state_whatever_the_receipt_says() {
    let mut t = Trader::new();
    let before = t.next(Vec::new(), |_| {});
    let sold = 100 * MINE;
    // It asks for ten times what the pool gives.
    let nonce = t.nonce();
    let signed = t
        .page
        .swap("mine", &sold.to_string(), &MINE.to_string(), nonce)
        .unwrap();
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["kind"]).as_str(), Some("swap"));
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(false));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(
        field(verdict, &["why"]).as_str(),
        Some("market/least-not-met")
    );
    assert_eq!(
        amount(&block, &["account", "mine"]),
        amount(&before, &["account", "mine"])
    );
    assert_eq!(amount(&block, &["account", "embers"]), 0);
}

#[test]
fn a_swap_of_more_than_the_account_holds_is_refused_and_a_grants_mine_cannot_be_sold() {
    let mut t = Trader::new();
    let before = t.next(Vec::new(), |_| {});
    let all = amount(&before, &["account", "mine"]);
    let nonce = t.nonce();
    let signed = t
        .page
        .swap("mine", &(all + 1).to_string(), "1", nonce)
        .unwrap();
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(false));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(
        field(verdict, &["why"]).as_str(),
        Some("kernel/Insufficient")
    );

    // A newcomer with only the faucet's grant: 20 MINE that buys seats. The proven leaf shows
    // it as the grant's, with no ordinary MINE, and the kernel will not sell it.
    let world = &mut t.world;
    let newcomer = world.sim.local.newcomer_key(0);
    let id = AccountId(key_of(&newcomer.public_key()));
    let faucet = world.sim.local.faucet_key();
    let grant = world.sim.sign(vec![(
        &faucet,
        mine_node::types::Call::Kernel(mine_kernel::TxBody::FaucetGrant {
            to: id,
            daily: false,
        }),
    )]);
    let mut page = Page::new(&world.anchor(), &key_hex(&newcomer)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    page.market(true);
    let take = |world: &mut World, page: &mut Page, txs: Vec<Tx>| {
        let sub = Subscription {
            on: true,
            full: true,
            watch: page.0.watch(),
            ..Subscription::default()
        };
        let message = block_message(&world.step(txs, true), &sub);
        let answer = Json::parse(&page.block(&message.canonical())).unwrap();
        field(&answer, &["blocks"]).as_arr().unwrap()[0].clone()
    };
    take(world, &mut page, grant);
    let block = take(world, &mut page, Vec::new());
    assert_eq!(amount(&block, &["account", "mine"]), 0);
    assert_eq!(amount(&block, &["account", "grant"]), 20 * MINE);
    assert_eq!(amount(&block, &["account", "bound"]), 20 * MINE);
    let signed = page.swap("mine", &(5 * MINE).to_string(), "1", 0).unwrap();
    let block = take(world, &mut page, vec![Trader::tx(&signed)]);
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(false));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(amount(&block, &["account", "grant"]), 20 * MINE);
    assert_eq!(amount(&block, &["account", "embers"]), 0);
}

#[test]
fn a_stake_while_staking_is_shut_is_refused_by_proven_state() {
    let mut t = Trader::new();
    let block = t.next(Vec::new(), |_| {});
    // A local network's tables opened in its bootstrap; staking opens seven days after.
    assert_eq!(
        field(&block, &["island", "market", "stakingOpen"]).as_bool(),
        Some(false)
    );
    let nonce = t.nonce();
    let signed = t.page.stake(&(10 * MINE).to_string(), nonce).unwrap();
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["kind"]).as_str(), Some("stake"));
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(false));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(
        field(verdict, &["why"]).as_str(),
        Some("kernel/StakingShut")
    );
    assert_eq!(amount(&block, &["island", "stake", "staked"]), 0);
}

#[test]
fn a_market_the_gateway_made_up_is_not_shown() {
    let mut t = Trader::new();
    // The gateway sends another leaf under the globals' key: a pool ten times as deep.
    let key = hex(&globals_key());
    let block = t.next(Vec::new(), |message| {
        let Json::Obj(map) = message else { panic!() };
        let Some(Json::Arr(watched)) = map.get_mut("watched") else {
            panic!()
        };
        for entry in watched {
            if field(entry, &["key"]).as_str() == Some(key.as_str()) {
                let Json::Obj(entry) = entry else { panic!() };
                let leaf = entry["leaf"].as_str().unwrap().to_string();
                // Change one digit of the leaf.
                let mut bytes = leaf.into_bytes();
                let at = bytes.len() / 2;
                bytes[at] = if bytes[at] == b'0' { b'1' } else { b'0' };
                entry.insert("leaf".into(), Json::from(String::from_utf8(bytes).unwrap()));
            }
        }
    });
    assert!(field(&block, &["island", "market"]).is_null());
    let faults = field(&block, &["faults"]).as_arr().unwrap();
    assert!(
        faults
            .iter()
            .any(|f| f.as_str() == Some("the market's proof does not hold")),
        "{faults:?}"
    );
    // And a swap in that block is not called proven either way.
    let stats = Json::parse(&t.page.stats()).unwrap();
    assert_eq!(field(&stats, &["bad"]).as_int(), Some(1));
}

fn ask(world: &World, kind: &str, now: std::time::Instant) -> Json {
    use mine_gateway::hub::Allowance;
    world
        .hub
        .answer(
            &Json::obj([("t", Json::from(kind))]),
            &std::sync::Mutex::new(Subscription::default()),
            &mut Allowance::new(now),
            now,
        )
        .expect("the gateway answers")
}

#[test]
fn the_gateways_standing_names_no_account_counts_only_players_and_is_worked_out_twice_a_minute() {
    let mut t = Trader::new();
    let start = std::time::Instant::now();
    let first = ask(&t.world, "standing", start);
    assert_eq!(field(&first, &["t"]).as_str(), Some("standing"));
    // A local network's 24 players, and none of the project's keys: the treasury, the bots,
    // the fleet and the faucet's operator hold MINE and are not players.
    let kernel = &t.world.sim.chain.kernel;
    let project = kernel
        .accounts
        .keys()
        .filter(|id| kernel.is_project_key(id))
        .count();
    assert!(project > 10);
    assert_eq!(field(&first, &["players"]).as_int(), Some(24));
    assert_eq!(field(&first, &["mine", "holders"]).as_int(), Some(24));
    assert_eq!(field(&first, &["embers", "holders"]).as_int(), Some(0));
    // Nothing in it is an account: no 32-byte hex anywhere in the answer.
    let text = first.canonical();
    for id in kernel.accounts.keys() {
        assert!(!text.contains(&hex(&id.0)[2..]));
    }
    // Every bucket holds at least five accounts.
    for bucket in field(&first, &["mine", "buckets"]).as_arr().unwrap() {
        assert!(bucket.as_arr().unwrap()[1].as_int().unwrap() >= 5);
    }
    // Asked again after more blocks, inside the half minute: the same answer, not worked out
    // again. After it, a new one.
    for _ in 0..3 {
        t.next(Vec::new(), |_| {});
    }
    let again = ask(
        &t.world,
        "standing",
        start + std::time::Duration::from_secs(29),
    );
    assert_eq!(again, first);
    let later = ask(
        &t.world,
        "standing",
        start + std::time::Duration::from_secs(31),
    );
    assert!(field(&later, &["height"]).as_int() > field(&first, &["height"]).as_int());
}

#[test]
fn the_gateways_market_read_keeps_the_pools_path_as_blocks_arrive() {
    let mut t = Trader::new();
    let before = ask(&t.world, "market", std::time::Instant::now());
    let path = field(&before, &["path"]).as_arr().unwrap().len();
    assert_eq!(path, 1, "the pool as the first block seen left it");
    assert!(field(&before, &["bankTrade"]).is_null());
    // A swap moves the pool; a sample is kept once the last is half a minute old.
    let block = t.next(Vec::new(), |_| {});
    let sold = amount(&block, &["account", "mine"]) / 4;
    let nonce = t.nonce();
    let signed = t.page.swap("mine", &sold.to_string(), "1", nonce).unwrap();
    t.next(vec![Trader::tx(&signed)], |_| {});
    for _ in 0..160 {
        t.world.step(Vec::new(), true);
    }
    let after = ask(&t.world, "market", std::time::Instant::now());
    let path = field(&after, &["path"]).as_arr().unwrap();
    assert_eq!(path.len(), 2);
    let last = path[1].as_arr().unwrap();
    assert_eq!(
        last[3].as_str().unwrap().parse::<u128>().unwrap(),
        t.world.sim.chain.kernel.pool.mine
    );
}
