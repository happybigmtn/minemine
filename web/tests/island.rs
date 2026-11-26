//! A page trades the forward against a chain driven in one process: what it signs the chain
//! takes, what it believes of the contract, its position and its stake is proven, and how a
//! trade fared is read from what the proven leaves show moved.
use commonware_cryptography::Signer as _;
use mine_core::{hex, parse_hex, Json};
use mine_gateway::hub::{block_message, Subscription};
use mine_kernel::{AccountId, MINE};
use mine_node::{
    exec::{forward_key, globals_key, position_key, stake_key},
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
        Self::from_world(World::new(local()))
    }

    fn from_world(world: World) -> Trader {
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
fn the_page_watches_the_market_its_stake_the_forward_and_its_position_beside_its_account() {
    let t = Trader::new();
    let watch = t.page.0.watch();
    assert_eq!(watch.len(), 5);
    assert!(watch.contains(&globals_key()) && watch.contains(&stake_key(&t.id.0)));
    assert!(watch.contains(&forward_key()) && watch.contains(&position_key(&t.id.0)));
}

#[test]
fn a_buy_and_a_close_are_in_by_proven_state_and_receive_what_the_page_quoted() {
    let mut t = Trader::new();
    let block = t.next(Vec::new(), |_| {});
    assert_eq!(field(&block, &["faults"]).as_arr().unwrap().len(), 0);
    // The forward of GDD 9.5 / D-304, proven: it opens at 0.001 USDC a MINE with its floor at
    // half, and 350,000 MINE of sets in the pool (0.35× of the 100M Trade pool).
    let f = t.world.sim.chain.kernel.forward.clone();
    assert_eq!(
        amount(&block, &["island", "forward", "price"]),
        1_000_000_000
    );
    assert_eq!(amount(&block, &["island", "forward", "floor"]), 500_000_000);
    assert_eq!(
        amount(&block, &["island", "forward", "poolBuy"]),
        f.pool_buy
    );
    assert_eq!(
        amount(&block, &["island", "forward", "poolIn"]),
        350_000 * MINE
    );
    assert_eq!(
        field(&block, &["island", "forward", "vaultStatus"]).as_str(),
        Some("active")
    );
    assert_eq!(
        amount(&block, &["island", "forward", "reservedExposure"]),
        350_000 * MINE
    );
    assert_eq!(amount(&block, &["island", "forward", "queueDebt"]), 0);
    assert_eq!(
        field(&block, &["island", "forward", "contract"]).as_int(),
        Some(1)
    );
    // No position: proven absent.
    assert_eq!(field(&block, &["island", "position"]), &Json::Null);
    // No Ember exists, and none is in the account.
    assert_eq!(amount(&block, &["island", "market", "embers"]), 0);
    assert_eq!(amount(&block, &["account", "embers"]), 0);
    let mine0 = amount(&block, &["account", "mine"]);
    // Half of the ordinary MINE player 0 holds, in whole MINE, on Buy. The quote is the kernel's.
    let posted = mine0 / 2 / MINE * MINE;
    assert!(posted >= 5 * MINE, "player 0 holds ordinary MINE: {mine0}");
    let quote = Json::parse(&t.page.fwd_quote("buy", &posted.to_string()).unwrap()).unwrap();
    let (shares, cost) = (amount(&quote, &["shares"]), amount(&quote, &["cost"]));
    // The fee is 0.25% of the sets' MINE, on top of it, and the two are within the offer.
    let fee = cost / 400;
    assert_eq!(amount(&quote, &["fee"]), fee);
    assert!(cost + fee <= posted && posted - cost - fee < MINE / 1_000);
    let least = shares / 100 * 99;
    let nonce = t.nonce();
    let signed = t
        .page
        .fwd_open("buy", &posted.to_string(), &least.to_string(), nonce)
        .unwrap();
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["kind"]).as_str(), Some("trade"));
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    // Whole sets and the fee left the account, and the position is exactly the quote.
    assert_eq!(amount(&block, &["account", "mine"]), mine0 - cost - fee);
    assert_eq!(amount(&block, &["island", "position", "buy"]), shares);
    assert_eq!(amount(&block, &["island", "position", "sell"]), 0);
    assert_eq!(
        field(&block, &["island", "position", "live"]).as_bool(),
        Some(true)
    );
    // The price moved up, proven, to what the quote said the pool would show.
    assert_eq!(
        amount(&block, &["island", "forward", "price"]),
        amount(&quote, &["price"])
    );
    // What the position is paid at a settlement price is the kernel's rule: nothing at the
    // floor, and at the price it was bought at a little under what was posted.
    let pay = |t: &Trader, price: u128| -> u128 {
        let text = t
            .page
            .fwd_pay("buy", &shares.to_string(), &price.to_string())
            .unwrap();
        Json::parse(&text)
            .unwrap()
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    };
    assert_eq!(pay(&t, 500_000_000), 0);
    assert!(pay(&t, 1_000_000_000) < cost && pay(&t, 1_000_000_000) > cost / 100 * 99);
    assert!(pay(&t, 1_000_000_000_000) > cost * 199 / 100);

    // And back: every share closed for MINE.
    let quote = Json::parse(&t.page.fwd_quote_close("buy", &shares.to_string()).unwrap()).unwrap();
    let back = amount(&quote, &["out"]);
    let nonce = t.nonce();
    let signed = t
        .page
        .fwd_close("buy", &shares.to_string(), &back.to_string(), nonce)
        .unwrap();
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["kind"]).as_str(), Some("close"));
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(field(&block, &["island", "position"]), &Json::Null);
    assert_eq!(
        amount(&block, &["account", "mine"]),
        mine0 - cost - fee + back
    );
    // Two fees of a quarter of a percent: the round trip cost just over half a percent.
    let lost = cost + fee - back;
    assert!(lost > posted / 201 && lost < posted / 195, "{lost}");
}

#[test]
fn a_trade_whose_least_is_not_met_is_refused_by_proven_state() {
    let mut t = Trader::new();
    let before = t.next(Vec::new(), |_| {});
    let posted = 100 * MINE;
    // It asks for ten times the shares the pool gives.
    let quote = Json::parse(&t.page.fwd_quote("sell", &posted.to_string()).unwrap()).unwrap();
    let least = amount(&quote, &["shares"]) * 10;
    let nonce = t.nonce();
    let signed = t
        .page
        .fwd_open("sell", &posted.to_string(), &least.to_string(), nonce)
        .unwrap();
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["kind"]).as_str(), Some("trade"));
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(false));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(field(verdict, &["why"]).as_str(), Some("kernel/FwdUnmet"));
    assert_eq!(
        amount(&block, &["account", "mine"]),
        amount(&before, &["account", "mine"])
    );
    assert_eq!(field(&block, &["island", "position"]), &Json::Null);
}

#[test]
fn a_trade_of_more_than_the_account_holds_is_refused_and_a_grants_mine_cannot_be_posted() {
    let mut t = Trader::new();
    let before = t.next(Vec::new(), |_| {});
    let all = amount(&before, &["account", "mine"]);
    let nonce = t.nonce();
    let signed = t
        .page
        .fwd_open("buy", &(all * 2).to_string(), "1", nonce)
        .unwrap();
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(false));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(
        field(verdict, &["why"]).as_str(),
        Some("kernel/Insufficient")
    );

    // A newcomer with only the faucet's one-time 10 MINE starter grant (PRRP-44 / PRRP-69):
    // starter grants credit unrestricted ordinary MINE (`mine == first_grant`, `bound == 0`), so
    // trading more than the grant is refused while the proven leaf still holds the exact grant.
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
    let expected_grant = world.sim.chain.kernel.params.first_grant;
    assert_eq!(amount(&block, &["account", "mine"]), expected_grant);
    assert_eq!(amount(&block, &["account", "grant"]), 0);
    assert_eq!(amount(&block, &["account", "bound"]), 0);
    let too_much = expected_grant + 5 * MINE;
    let signed = page
        .fwd_open("buy", &too_much.to_string(), "1", 0)
        .unwrap();
    let block = take(world, &mut page, vec![Trader::tx(&signed)]);
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(false));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    assert_eq!(amount(&block, &["account", "mine"]), expected_grant);
    assert_eq!(amount(&block, &["account", "embers"]), 0);
}

#[test]
fn a_stake_while_staking_is_shut_is_refused_by_proven_state() {
    // V3 opens staking at day 0 by default; override staking_after_days = 7 to verify the
    // proven StakingShut refusal path explicitly.
    let mut t = Trader::from_world(World::with_staking_after_days(local(), 7));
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
    use mine_gateway::hub::Quotas;
    world
        .hub
        .answer(
            &Json::obj([("t", Json::from(kind))]),
            &std::sync::Mutex::new(Subscription::default()),
            &mut Quotas::new(now),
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
fn a_buy_in_waiting_for_a_seat_or_refused_still_leaves_the_market_proven() {
    let mut t = Trader::new();
    // A buy-in the chain refuses: signed at a nonce that is not the account's. The hold's
    // leaf is proven absent in the block that carried it, so nothing waits for a seat.
    let signed = t.page.enter(0, t.nonce() + 1);
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["kind"]).as_str(), Some("enter"));
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(false));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    // The market was proven in that same block, and the buy-in is done waiting.
    assert!(
        field(&block, &["island", "forward", "price"])
            .as_str()
            .is_some(),
        "{block:?}"
    );
    assert_eq!(t.page.0.watch().len(), 5);

    // A buy-in that waits for a seat: alone in its lobby it holds until released. While it
    // waits the market's leaves are still watched and proven, so the Trade page is not blind.
    let signed = t.page.enter(0, t.nonce());
    let block = t.next(vec![Trader::tx(&signed)], |_| {});
    let verdict = &field(&block, &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    let watch = t.page.0.watch();
    assert_eq!(
        watch.len(),
        7,
        "account, hold, counters, and the market's four"
    );
    assert!(watch.contains(&forward_key()) && watch.contains(&globals_key()));
    for _ in 0..3 {
        let block = t.next(Vec::new(), |_| {});
        assert!(
            field(&block, &["island", "forward", "price"])
                .as_str()
                .is_some(),
            "{block:?}"
        );
    }
}

#[test]
fn the_gateways_market_read_keeps_the_forwards_path_and_the_banks_trades_as_blocks_arrive() {
    let mut t = Trader::new();
    let before = ask(&t.world, "market", std::time::Instant::now());
    let path = field(&before, &["path"]).as_arr().unwrap().len();
    assert_eq!(path, 1, "the price as the first block seen left it");
    // A trade moves the price; a sample is kept once the last is half a minute old.
    let block = t.next(Vec::new(), |_| {});
    let posted = amount(&block, &["account", "mine"]) / 4;
    let nonce = t.nonce();
    let signed = t
        .page
        .fwd_open("buy", &posted.to_string(), "1", nonce)
        .unwrap();
    t.next(vec![Trader::tx(&signed)], |_| {});
    for _ in 0..160 {
        t.world.step(Vec::new(), true);
    }
    let after = ask(&t.world, "market", std::time::Instant::now());
    let path = field(&after, &["path"]).as_arr().unwrap();
    assert!(path.len() >= 2);
    let last = path[path.len() - 1].as_arr().unwrap();
    assert_eq!(
        last[3].as_str().unwrap().parse::<u128>().unwrap(),
        t.world.sim.chain.kernel.forward_price()
    );
    assert_eq!(last[2].as_int(), Some(1));
    // The bank traded in those blocks, at its fixed heights: each trade is listed with its
    // side, and the last is what the kernel's bank last did.
    let trades = field(&after, &["bankTrades"]).as_arr().unwrap();
    assert!(!trades.is_empty());
    let bank = t.world.sim.chain.kernel.forward.bank;
    let last = &trades[trades.len() - 1];
    assert_eq!(field(last, &["height"]).as_int(), Some(bank.traded as i64));
    assert!(matches!(
        field(last, &["side"]).as_str(),
        Some("buy") | Some("sell")
    ));
    assert_eq!(field(&after, &["bankTrade"]), last);
}
