//! Genesis, the clock, accounts and transfers, invitations, the faucet and bound MINE, the lanes
//! and allowances that stand in for fees, evidence, and validators' places (GDD 9.1 to 9.3, 9.9;
//! invariants 1, 4 and 12), one rule a test.

mod common;

use common::*;
use mine_kernel::invariants::{total_embers, total_mine};
use mine_kernel::state::Hold;
use mine_kernel::{
    Asset, BlockInputs, ChainInput, Effect, Instructions, Item, Payee, PlaceHolder, Refusal,
    RuleAccount, Tx, TxBody, EMBER, MINE,
};

// ---- Genesis and the clock ----

#[test]
fn genesis_is_the_pool_the_bank_and_the_unpaid_embers_and_nothing_else() {
    let c = Chain::settled();
    let s = &c.s;
    assert_eq!(s.pool.mine, 100_000_000 * MINE);
    assert_eq!(s.pool.embers, 100_000 * EMBER);
    assert_eq!((s.bank.embers, s.bank.mine), (20_000 * EMBER, 0));
    assert!(!s.bank.busy);
    assert_eq!(s.incentives, 80_000 * EMBER);
    // Nothing else: the only accounts are the project's named keys, and they are empty.
    assert_eq!(s.accounts.len(), 2 + 3 + 2);
    for account in s.accounts.values() {
        assert_eq!(
            (account.mine, account.bound, account.embers, account.credits),
            (0, 0, 0, 0)
        );
    }
    assert_eq!(s.rule, [0; 17]);
    assert!(s.holds.is_empty() && s.tables.is_empty() && s.sessions.is_empty());
    assert!(s.stakes.is_empty() && s.waiting.is_empty() && s.batch.is_empty());
    assert_eq!((s.revenue.mine_today, s.revenue.embers_today), (0, 0));
    assert_eq!(total_mine(s), 100_000_000 * MINE);
    assert_eq!(total_embers(s), 200_000 * EMBER);
    assert_eq!(
        (s.supply.genesis, s.supply.mined, s.supply.treasury_credit),
        (100_000_000 * MINE, 0, 0)
    );
    assert_eq!((s.supply.burned, s.supply.embers_destroyed), (0, 0));
    assert_eq!(s.supply.embers, 200_000 * EMBER);
    assert_eq!((s.height, s.time_ms, s.epoch, s.day), (0, GENESIS_MS, 0, 0));
    assert!(!s.opened.faucet && s.opened.tables_day == 0 && !s.opened.staking);
    assert_eq!(s.places, vec![PlaceHolder::Empty; 31]);
}

#[test]
fn an_empty_block_moves_only_the_clock() {
    let mut c = Chain::settled();
    let before = c.s.clone();
    let effects = c.after(5 * HOUR + 7, vec![]);
    assert_eq!(effects, vec![]);
    assert_eq!(
        (c.s.height, c.s.time_ms, c.s.epoch, c.s.day),
        (1, GENESIS_MS + 5 * HOUR + 7, 5, 0)
    );
    assert_eq!(c.s.accounts, before.accounts);
    assert_eq!((c.s.pool, c.s.bank), (before.pool, before.bank));
    assert_eq!(c.s.supply, before.supply);
}

#[test]
fn a_block_with_the_wrong_height_is_refused_whole() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    let item = c.tx(u(1), transfer(u(2), MINE));
    for height in [0, c.s.height, c.s.height + 2, u64::MAX] {
        c.refuse_block(
            &BlockInputs {
                height,
                time_ms: c.s.time_ms + 1,
                beacon: Some(beacon(0, 0)),
                seed: [0; 32],
                items: vec![item.clone()],
            },
            Refusal::WrongHeight,
        );
    }
}

#[test]
fn a_block_whose_time_went_back_is_refused_whole() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    let item = c.tx(u(1), transfer(u(2), MINE));
    c.refuse_block(
        &BlockInputs {
            height: c.s.height + 1,
            time_ms: c.s.time_ms - 1,
            beacon: None,
            seed: [0; 32],
            items: vec![item],
        },
        Refusal::TimeWentBack,
    );
    // The same time as the last block is not "before" it.
    assert_eq!(c.block(vec![]), vec![]);
}

// ---- Accounts and transfers ----

#[test]
fn a_transfer_moves_exactly_what_it_names_and_makes_the_receivers_account() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    c.after(DAY, vec![]);
    let effects = c.run(u(1), transfer(u(2), 100 * MINE));
    assert_eq!(effects, vec![]);
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(2))), (150 * MINE, 100 * MINE));
    assert_eq!((c.nonce_of(u(1)), c.nonce_of(u(2))), (1, 0));
    let made = &c.s.accounts[&u(2)];
    assert_eq!((made.born_day, made.inviter, made.bound), (1, None, 0));
    // A new account may be made with exactly 1 MINE.
    c.run(u(1), transfer(u(3), MINE));
    assert_eq!(c.mine_of(u(3)), MINE);
    // To an account that exists, any amount above zero moves: here one unit.
    c.run(u(2), transfer(u(1), 1));
    assert_eq!(
        (c.mine_of(u(1)), c.mine_of(u(2))),
        (149 * MINE + 1, 100 * MINE - 1)
    );
    // The treasury is an account like another for MINE.
    c.run(u(1), transfer(treasury(), 9 * MINE));
    let had = c.mine_of(treasury());
    c.run(treasury(), transfer(u(1), 4 * MINE));
    assert_eq!(c.mine_of(treasury()), had - 4 * MINE);
    assert_eq!(c.mine_of(u(1)), 144 * MINE + 1);
}

#[test]
fn a_transfer_of_nothing_is_refused() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1), (u(2), 1)]);
    c.refuse_tx(u(1), transfer(u(2), 0), Refusal::ZeroAmount);
    c.refuse_tx(u(1), send_embers(u(2), 0), Refusal::ZeroAmount);
}

#[test]
fn a_transfer_to_oneself_is_refused() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    c.refuse_tx(u(1), transfer(u(1), MINE), Refusal::SelfTransfer);
}

#[test]
fn no_account_spends_what_it_does_not_hold() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1), (u(2), 1)]);
    c.refuse_tx(u(1), transfer(u(2), 250 * MINE + 1), Refusal::Insufficient);
    c.refuse_tx(u(1), send_embers(u(2), 1), Refusal::Insufficient);
    // The whole balance, to the unit, can go.
    c.run(u(1), transfer(u(2), 250 * MINE));
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(2))), (0, 500 * MINE));
}

#[test]
fn a_transfer_that_would_make_an_account_under_one_mine_is_refused() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    c.refuse_tx(u(1), transfer(u(2), MINE - 1), Refusal::NewAccountTooSmall);
    assert!(!c.s.accounts.contains_key(&u(2)));
}

#[test]
fn a_key_with_no_account_cannot_sign() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    let item = Item::Tx(Tx {
        signer: u(77),
        nonce: 0,
        body: transfer(u(1), MINE),
    });
    c.refuse_item(item, Refusal::NoAccount);
    assert!(!c.s.accounts.contains_key(&u(77)));
}

#[test]
fn a_nonce_that_is_not_the_signers_next_is_refused_so_nothing_is_replayed() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    let first = c.tx(u(1), transfer(u(2), MINE));
    c.ok(vec![first.clone()]);
    // The same signed transaction again.
    c.refuse_item(first, Refusal::BadNonce);
    // And one from the future.
    let ahead = Item::Tx(Tx {
        signer: u(1),
        nonce: 2,
        body: transfer(u(2), MINE),
    });
    c.refuse_item(ahead, Refusal::BadNonce);
    assert_eq!((c.nonce_of(u(1)), c.mine_of(u(2))), (1, MINE));
}

#[test]
fn the_projects_service_keys_send_and_receive_no_money() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    for key in [faucet_operator(), bot(0), fleet(1)] {
        c.refuse_tx(u(1), transfer(key, MINE), Refusal::NotAllowed);
        c.refuse_tx(key, transfer(u(1), MINE), Refusal::NotAllowed);
        c.refuse_tx(
            key,
            TxBody::Invite {
                to: u(40),
                amount: MINE,
            },
            Refusal::NotAllowed,
        );
    }
}

#[test]
fn embers_move_between_accounts_that_exist_and_may_hold_them() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 4), (u(2), 1)]);
    c.run(u(1), swap(Asset::Mine, 1_000 * MINE, 0));
    // 0.25% of what is sold is the fee; the rest buys at (pool Embers) / (pool MINE + what came in).
    let net = 9_975 * MINE / 10;
    let bought = ratio(net, 100_000 * EMBER, 100_000_000 * MINE + net);
    assert_eq!(c.embers_of(u(1)), bought);
    assert_eq!(c.mine_of(u(1)), 0);

    let effects = c.run(u(1), send_embers(u(2), EMBER / 2));
    assert_eq!(effects, vec![]);
    assert_eq!(c.embers_of(u(1)), bought - EMBER / 2);
    assert_eq!(c.embers_of(u(2)), EMBER / 2);
    assert_eq!(c.mine_of(u(2)), 250 * MINE);

    // Only MINE makes an account.
    c.refuse_tx(u(1), send_embers(u(9), EMBER / 4), Refusal::NoSuchReceiver);
    assert!(!c.s.accounts.contains_key(&u(9)));
    // The treasury and the project's keys hold no Embers.
    c.refuse_tx(u(1), send_embers(treasury(), 1), Refusal::NotAllowed);
    c.refuse_tx(u(1), send_embers(bot(1), 1), Refusal::NotAllowed);
    c.refuse_tx(
        u(2),
        send_embers(u(1), EMBER / 2 + 1),
        Refusal::Insufficient,
    );
}

// ---- Invitations ----

#[test]
fn an_invite_makes_an_account_from_the_senders_own_mine_and_records_the_inviter() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    c.after(2 * DAY, vec![]);
    let effects = c.run(
        u(1),
        TxBody::Invite {
            to: u(30),
            amount: 5 * MINE,
        },
    );
    assert_eq!(effects, vec![]);
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(30))), (245 * MINE, 5 * MINE));
    let made = &c.s.accounts[&u(30)];
    assert_eq!((made.inviter, made.born_day), (Some(u(1)), 2));
    // It costs the system nothing.
    assert_eq!(c.s.supply.mined, 250 * MINE);
}

#[test]
fn an_invite_to_an_account_that_exists_is_refused() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1), (u(2), 1)]);
    let invite = |to| TxBody::Invite {
        to,
        amount: 5 * MINE,
    };
    c.refuse_tx(u(1), invite(u(2)), Refusal::AccountExists);
    c.refuse_tx(u(1), invite(u(1)), Refusal::AccountExists);
    c.refuse_tx(u(1), invite(treasury()), Refusal::AccountExists);
    assert_eq!(c.s.accounts[&u(2)].inviter, None);
}

#[test]
fn an_invite_under_one_mine_or_over_the_senders_balance_is_refused() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    c.refuse_tx(
        u(1),
        TxBody::Invite {
            to: u(30),
            amount: MINE - 1,
        },
        Refusal::NewAccountTooSmall,
    );
    c.refuse_tx(
        u(1),
        TxBody::Invite {
            to: u(30),
            amount: 250 * MINE + 1,
        },
        Refusal::Insufficient,
    );
    assert!(!c.s.accounts.contains_key(&u(30)));
}

// ---- The faucet and bound MINE ----

fn grant(to: mine_kernel::AccountId, daily: bool) -> TxBody {
    TxBody::FaucetGrant { to, daily }
}

#[test]
fn the_faucet_is_shut_until_its_account_first_holds_its_opening_balance() {
    let mut c = Chain::settled();
    for _ in 0..13 {
        c.mine(&[(fleet(0), ALL_MINUTES)]);
    }
    // Thirteen fleet hours of 10,000 + 600 MINE: short of 144,000 (GDD 9.2).
    assert_eq!(c.rule(RuleAccount::Faucet), 137_800 * MINE);
    c.refuse_tx(faucet_operator(), grant(u(9), false), Refusal::FaucetShut);
    c.mine(&[(fleet(0), ALL_MINUTES)]);
    c.run(faucet_operator(), grant(u(9), false));
    assert_eq!(c.mine_of(u(9)), 20 * MINE);
    assert_eq!(c.bound_of(u(9)), 0);
}

#[test]
fn a_first_grant_is_twenty_unrestricted_mine_from_the_faucets_account_once_an_account() {
    let mut c = Chain::settled();
    c.open_tables();
    let effects = c.run(faucet_operator(), grant(u(9), false));
    assert_eq!(effects, vec![]);
    let made = &c.s.accounts[&u(9)];
    assert_eq!((made.mine, made.bound, made.granted), (20 * MINE, 0, true));
    assert_eq!(c.rule(RuleAccount::Faucet), 148_400 * MINE - 20 * MINE);
    assert_eq!(c.s.budgets.first_grants, 1);
    c.refuse_tx(
        faucet_operator(),
        grant(u(9), false),
        Refusal::AlreadyGranted,
    );
    // Not the next day either: one first grant an account.
    c.goto(1, 0, vec![]);
    c.refuse_tx(
        faucet_operator(),
        grant(u(9), false),
        Refusal::AlreadyGranted,
    );
    assert_eq!(c.mine_of(u(9)), 20 * MINE);
}

#[test]
fn a_daily_light_is_two_unrestricted_mine_once_a_day_to_an_account_that_had_its_first_grant() {
    let mut c = Chain::settled();
    c.open_tables();
    // No light before a first grant.
    c.refuse_tx(
        faucet_operator(),
        grant(u(9), true),
        Refusal::AlreadyGranted,
    );
    c.run(faucet_operator(), grant(u(9), false));
    let faucet = c.rule(RuleAccount::Faucet);
    c.run(faucet_operator(), grant(u(9), true));
    assert_eq!(c.mine_of(u(9)), 22 * MINE);
    assert_eq!(c.rule(RuleAccount::Faucet), faucet - 2 * MINE);
    assert_eq!(c.s.budgets.lights, 1);
    c.refuse_tx(
        faucet_operator(),
        grant(u(9), true),
        Refusal::AlreadyGranted,
    );
    // Still the same day at its last millisecond; a new day at the next.
    c.at(c.time_of(1, 0) - 1, None, vec![]);
    c.refuse_tx(
        faucet_operator(),
        grant(u(9), true),
        Refusal::AlreadyGranted,
    );
    c.after(1, vec![]);
    c.run(faucet_operator(), grant(u(9), true));
    assert_eq!(c.mine_of(u(9)), 24 * MINE);
    assert_eq!(c.bound_of(u(9)), 0);
}

#[test]
fn only_the_faucets_operator_grants_and_never_to_a_project_key() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 1)]);
    c.refuse_tx(u(1), grant(u(9), false), Refusal::NotAllowed);
    c.refuse_tx(treasury(), grant(u(9), false), Refusal::NotAllowed);
    for to in [treasury(), bot(0), fleet(0), faucet_operator()] {
        c.refuse_tx(faucet_operator(), grant(to, false), Refusal::NotAllowed);
    }
    assert!(!c.s.accounts.contains_key(&u(9)));
}

#[test]
fn the_faucet_is_shut_for_the_day_once_the_days_grants_are_made() {
    let mut p = settled();
    p.first_grants_a_day = 2;
    p.daily_lights_a_day = 1;
    let mut c = Chain::new(p);
    c.open_tables();
    c.run(faucet_operator(), grant(u(7), false));
    c.run(faucet_operator(), grant(u(8), false));
    c.refuse_tx(faucet_operator(), grant(u(9), false), Refusal::FaucetShut);
    c.run(faucet_operator(), grant(u(7), true));
    c.refuse_tx(faucet_operator(), grant(u(8), true), Refusal::FaucetShut);
    // The counts are the day's.
    c.goto(1, 0, vec![]);
    c.run(faucet_operator(), grant(u(9), false));
    c.run(faucet_operator(), grant(u(8), true));
    assert_eq!(
        (c.mine_of(u(7)), c.mine_of(u(8)), c.mine_of(u(9))),
        (22 * MINE, 22 * MINE, 20 * MINE)
    );
}

#[test]
fn a_fresh_starter_grant_can_be_used_across_edge_swap_and_staking() {
    let mut p = settled();
    p.house.allocation = 1_000_000 * MINE;
    let mut c = Chain::new(p);
    c.open_tables();
    c.open_staking();
    c.fund(&[(u(1), 1)]);
    c.run(faucet_operator(), grant(u(9), false));
    assert_eq!((c.mine_of(u(9)), c.bound_of(u(9))), (20 * MINE, 0));

    // Immediately usable at EDGE (HouseBet) with zero `Insufficient` refusal.
    let round = c.s.house.next_round;
    c.run(
        u(9),
        TxBody::HouseBet {
            hand: None,
            round,
            game: mine_kernel::GameId(100),
            stake: 2 * MINE,
            most_stake: 2 * MINE,
            max_profit: 2 * MINE,
            cost: 2 * MINE / 20,
            cost_frac: 0,
            long: false,
            shared: None,
            returns: Vec::new(),
            feed: 0,
        },
    );
    assert_eq!(c.mine_of(u(9)), 18 * MINE);

    // Immediately usable in SWAP (`TxBody::Swap`), staking (`TxBody::Stake`), and transfers.
    c.run(u(9), swap(Asset::Mine, 3 * MINE, 0));
    assert!(c.embers_of(u(9)) > 0);
    assert_eq!(c.mine_of(u(9)), 15 * MINE);

    c.run(
        u(9),
        TxBody::Stake {
            amount: 5 * MINE,
            months: 0,
        },
    );
    assert_eq!(c.staked_of(u(9)), 5 * MINE);
    assert_eq!(c.mine_of(u(9)), 10 * MINE);

    c.run(u(9), transfer(u(1), 2 * MINE));
    assert_eq!(c.mine_of(u(9)), 8 * MINE);
}

#[test]
fn bound_mine_can_only_become_a_buy_in_at_the_public_lowest_tier() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 1)]);
    c.run(faucet_operator(), grant(u(9), false));
    {
        let acct = c.s.accounts.get_mut(&u(9)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    // It cannot be sent, invited with, swapped, set aside for a key, or left to wait.
    c.refuse_tx(u(9), transfer(u(1), MINE), Refusal::Insufficient);
    c.refuse_tx(
        u(9),
        TxBody::Invite {
            to: u(40),
            amount: MINE,
        },
        Refusal::Insufficient,
    );
    c.refuse_tx(u(9), swap(Asset::Mine, MINE, 0), Refusal::Insufficient);
    c.refuse_tx(
        u(9),
        TxBody::Delegate {
            key: u(50),
            budget: MINE,
            expires_epoch: 1_000,
            agent_bps: 0,
        },
        Refusal::Insufficient,
    );
    c.refuse_tx(
        u(9),
        TxBody::SetWaiting {
            sell: Asset::Mine,
            amount: MINE,
            min_out: 1,
            then_stake: false,
        },
        Refusal::Insufficient,
    );
    // Nor bought in with above the lowest tier, nor in a private room at the lowest.
    c.refuse_tx(u(9), enter(batched(1)), Refusal::Insufficient);
    c.refuse_tx(u(9), enter(room(0, 5)), Refusal::Insufficient);
    // At the lowest tier's public lobby it is the buy-in.
    c.run(u(9), enter(LOWEST));
    assert_eq!((c.bound_of(u(9)), c.mine_of(u(9))), (19 * MINE, 0));
    assert_eq!(
        c.s.holds[&(LOWEST, u(9))],
        Hold {
            payee: Payee::Account(u(9)),
            amount: MINE,
            bound: MINE,
        }
    );
}

#[test]
fn bound_mine_cannot_be_staked() {
    let mut c = Chain::settled();
    c.open_tables();
    c.run(faucet_operator(), grant(u(9), false));
    {
        let acct = c.s.accounts.get_mut(&u(9)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    c.open_staking();
    c.refuse_tx(
        u(9),
        TxBody::Stake {
            amount: MINE,
            months: 0,
        },
        Refusal::Insufficient,
    );
}

#[test]
fn what_a_bound_buy_in_wins_is_ordinary_mine() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 1)]);
    c.run(faucet_operator(), grant(u(9), false));
    {
        let acct = c.s.accounts.get_mut(&u(9)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    c.seat(0, 1, LOWEST, &[u(9), u(1)]);
    // 2 MINE in the pool; 98% of it is paid.
    c.settle(0, vec![196 * MINE / 100, 0]);
    assert_eq!(
        (c.mine_of(u(9)), c.bound_of(u(9))),
        (196 * MINE / 100, 19 * MINE)
    );
    // And it spends like any MINE.
    c.run(u(9), transfer(u(1), MINE));
    assert_eq!(c.mine_of(u(9)), 96 * MINE / 100);
}

#[test]
fn a_buy_in_takes_bound_mine_first_and_ordinary_mine_for_the_rest() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 1)]);
    // A grant is whole buy-ins, so an account holds less bound MINE than one buy-in only by
    // other roads. The test makes half a MINE of the account's own MINE bound, by hand.
    let account = c.s.accounts.get_mut(&u(1)).unwrap();
    account.mine -= MINE / 2;
    account.bound += MINE / 2;
    c.run(u(1), transfer(u(2), MINE / 2 + MINE));
    c.run(u(2), transfer(u(1), MINE / 2 + MINE));
    assert_eq!(
        (c.mine_of(u(1)), c.bound_of(u(1))),
        (250 * MINE - MINE / 2, MINE / 2)
    );
    c.run(u(1), enter(LOWEST));
    assert_eq!((c.mine_of(u(1)), c.bound_of(u(1))), (250 * MINE - MINE, 0));
    assert_eq!(c.s.holds[&(LOWEST, u(1))].bound, MINE / 2);
    // Released, each part goes back as what it was.
    c.run(u(1), TxBody::Leave { lobby: LOWEST });
    assert_eq!(
        (c.mine_of(u(1)), c.bound_of(u(1))),
        (250 * MINE - MINE / 2, MINE / 2)
    );
}

// ---- Lanes and allowances ----

#[test]
fn a_block_takes_at_most_its_general_lane_of_transactions() {
    let mut p = settled();
    p.general_lane = 2;
    let mut c = Chain::new(p);
    c.fund(&[(u(1), 1), (u(2), 1), (u(3), 1)]);
    let items = c.txs(&[
        (u(1), transfer(u(2), 10 * MINE)),
        (u(2), transfer(u(3), 10 * MINE)),
        (u(3), transfer(u(1), 10 * MINE)),
    ]);
    let third = items[2].clone();
    let effects = c.block(items);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 2,
            why: Refusal::LaneFull
        }]
    );
    assert_eq!(
        (c.mine_of(u(1)), c.mine_of(u(2)), c.mine_of(u(3))),
        (240 * MINE, 250 * MINE, 260 * MINE)
    );
    // The transaction left out spent nothing, not even its nonce: it lands in the next block.
    let left_out = &c.s.accounts[&u(3)];
    assert_eq!((left_out.nonce, left_out.lane.general), (0, 0));
    c.ok(vec![third]);
    assert_eq!(c.mine_of(u(1)), 250 * MINE);
}

#[test]
fn a_block_takes_at_most_its_play_lane_of_entries_and_leavings() {
    let mut p = settled();
    p.play_lane = 2;
    p.general_lane = 1;
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 1), (u(2), 1), (u(3), 1)]);
    let mut items = c.txs(&[
        (u(1), enter(LOWEST)),
        (u(2), enter(LOWEST)),
        (u(3), enter(LOWEST)),
    ]);
    // The general lane is a different lane, so this still fits; and the entry left out did not
    // spend its nonce, so this carries the same one.
    items.push(c.tx(u(3), transfer(u(1), MINE)));
    let effects = c.block(items);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 2,
            why: Refusal::LaneFull
        }]
    );
    assert_eq!(c.s.holds.len(), 2);
    assert!(!c.s.holds.contains_key(&(LOWEST, u(3))));
    assert_eq!(c.nonce_of(u(3)), 1);
    assert_eq!(c.mine_of(u(3)), 249 * MINE);
    // A leaving travels in the play lane too.
    let items = c.txs(&[
        (u(1), TxBody::Leave { lobby: LOWEST }),
        (u(3), enter(LOWEST)),
        (u(2), TxBody::Leave { lobby: LOWEST }),
    ]);
    let effects = c.block(items);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 2,
            why: Refusal::LaneFull
        }]
    );
    assert!(c.s.holds.contains_key(&(LOWEST, u(2))));
}

#[test]
fn an_account_sends_at_most_its_allowance_of_general_transactions_in_an_epoch() {
    let mut p = settled();
    p.general_allowance = 2;
    // What MINE at stake adds is its own rule, below: here every account has the base.
    p.allowance_extra_most = 0;
    let mut c = Chain::new(p);
    c.fund(&[(u(1), 1), (u(2), 1)]);
    let items = c.txs(&[
        (u(1), transfer(u(2), MINE)),
        // A refused transaction spends the allowance like any other.
        (u(1), transfer(u(2), 0)),
        (u(1), transfer(u(2), MINE)),
        // Another account's allowance is its own.
        (u(2), transfer(u(1), MINE)),
    ]);
    let third = items[2].clone();
    let effects = c.block(items);
    assert_eq!(
        effects,
        vec![
            Effect::Refused {
                item: 1,
                why: Refusal::ZeroAmount
            },
            Effect::Refused {
                item: 2,
                why: Refusal::AllowanceSpent
            },
        ]
    );
    assert_eq!(c.nonce_of(u(1)), 2);
    assert_eq!(c.s.accounts[&u(1)].lane.general, 2);
    assert_eq!((c.mine_of(u(1)), c.mine_of(u(2))), (250 * MINE, 250 * MINE));
    // For the rest of the epoch it stays spent, and the refusal costs nothing more.
    c.after(HOUR - 1 - (c.s.time_ms - GENESIS_MS) % HOUR, vec![]);
    c.refuse_item(third.clone(), Refusal::AllowanceSpent);
    // The next epoch begins a new allowance, and the same signed transaction is still good.
    c.after(1, vec![]);
    c.ok(vec![third]);
    assert_eq!((c.nonce_of(u(1)), c.mine_of(u(2))), (3, 251 * MINE));
    assert_eq!(c.s.accounts[&u(1)].lane.general, 1);
}

#[test]
fn entering_and_leaving_a_lobby_do_not_count_against_the_general_allowance() {
    let mut p = settled();
    p.general_allowance = 1;
    p.allowance_extra_most = 0;
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 1), (u(2), 1)]);
    let items = c.txs(&[
        (u(1), enter(LOWEST)),
        (u(1), TxBody::Leave { lobby: LOWEST }),
        (u(1), enter(room(0, 3))),
        (u(1), transfer(u(2), MINE)),
    ]);
    c.ok(items);
    assert_eq!(c.s.accounts[&u(1)].lane.general, 1);
    c.refuse_item(c.tx(u(1), transfer(u(2), MINE)), Refusal::AllowanceSpent);
}

#[test]
fn an_account_enters_at_most_six_lobbies_in_a_minute() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 1)]);
    // Onto a minute's first millisecond, so the minute's last can be reached.
    c.after(MINUTE - (c.s.time_ms - GENESIS_MS) % MINUTE, vec![]);
    let six: Vec<_> = (1..=6).map(|n| (u(1), enter(room(0, n)))).collect();
    c.ok(c.txs(&six));
    assert_eq!(c.mine_of(u(1)), 244 * MINE);
    c.refuse_tx(u(1), enter(room(0, 7)), Refusal::AllowanceSpent);
    c.after(MINUTE - 1, vec![]);
    c.refuse_tx(u(1), enter(room(0, 7)), Refusal::AllowanceSpent);
    assert_eq!(c.s.holds.len(), 6);
    // The next minute it may again.
    c.after(1, vec![]);
    c.run(u(1), enter(room(0, 7)));
    assert_eq!((c.s.holds.len(), c.mine_of(u(1))), (7, 243 * MINE));
}

#[test]
fn an_account_leaves_at_most_three_lobbies_in_ten_minutes() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 1)]);
    c.after(
        10 * MINUTE - (c.s.time_ms - GENESIS_MS) % (10 * MINUTE),
        vec![],
    );
    let four: Vec<_> = (1..=4).map(|n| (u(1), enter(room(0, n)))).collect();
    c.ok(c.txs(&four));
    let three: Vec<_> = (1..=3)
        .map(|n| (u(1), TxBody::Leave { lobby: room(0, n) }))
        .collect();
    c.ok(c.txs(&three));
    assert_eq!(c.mine_of(u(1)), 249 * MINE);
    c.refuse_tx(
        u(1),
        TxBody::Leave { lobby: room(0, 4) },
        Refusal::AllowanceSpent,
    );
    c.after(10 * MINUTE - 1, vec![]);
    c.refuse_tx(
        u(1),
        TxBody::Leave { lobby: room(0, 4) },
        Refusal::AllowanceSpent,
    );
    assert!(c.s.holds.contains_key(&(room(0, 4), u(1))));
    // The next ten minutes it may again.
    c.after(1, vec![]);
    c.run(u(1), TxBody::Leave { lobby: room(0, 4) });
    assert_eq!(c.mine_of(u(1)), 250 * MINE);
    assert!(c.s.holds.is_empty());
}

// ---- Evidence ----

#[test]
fn accepted_evidence_pays_its_bounty_from_the_evidence_account_while_it_can() {
    let mut c = Chain::settled();
    let evidence = |reporter| Item::Chain(ChainInput::Evidence { reporter });
    // Nothing mined: the account is empty.
    c.refuse_item(evidence(u(1)), Refusal::EvidenceShort);
    // One hour's 5% is 750 MINE, under the bounty of 1,000.
    c.mine(&[(fleet(0), ALL_MINUTES)]);
    assert_eq!(c.rule(RuleAccount::Evidence), 750 * MINE);
    c.refuse_item(evidence(u(1)), Refusal::EvidenceShort);
    c.mine(&[(fleet(0), ALL_MINUTES)]);
    let effects = c.ok(vec![evidence(u(1))]);
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(1)), 1_000 * MINE);
    assert_eq!(c.rule(RuleAccount::Evidence), 500 * MINE);
    c.refuse_item(evidence(u(1)), Refusal::EvidenceShort);
    // A service key is never paid, whatever the account holds.
    c.refuse_item(evidence(bot(0)), Refusal::NotAllowed);
    c.refuse_item(evidence(fleet(0)), Refusal::NotAllowed);
}

// ---- Validators' places ----

fn set_place(index: u8, holder: PlaceHolder) -> Item {
    Item::Chain(ChainInput::SetPlace { index, holder })
}

#[test]
fn the_places_pot_is_divided_equally_by_place_at_each_days_close() {
    let mut c = Chain::settled();
    c.open_tables();
    // Fourteen fleet hours: 20% of 15,000 MINE each.
    assert_eq!(c.rule(RuleAccount::Places), 42_000 * MINE);
    let treasury_before = c.mine_of(treasury());
    let effects = c.ok(vec![
        set_place(0, PlaceHolder::Outsider(u(60))),
        set_place(1, PlaceHolder::Project),
        set_place(2, PlaceHolder::Project),
        set_place(30, PlaceHolder::Outsider(u(61))),
    ]);
    assert_eq!(effects, vec![]);
    assert_eq!(c.s.places[0], PlaceHolder::Outsider(u(60)));
    assert_eq!(c.s.places[2], PlaceHolder::Project);
    assert_eq!(c.s.places[30], PlaceHolder::Outsider(u(61)));
    assert_eq!(
        c.rule(RuleAccount::Places),
        42_000 * MINE,
        "nothing is paid before the day closes"
    );

    let effects = c.goto(1, 0, vec![]);
    // 42,000 MINE in 31 places, rounded down; the remainder stays in the pot.
    let each = 1_354_838_709_677_419_354_838u128;
    assert_eq!(each, 42_000 * MINE / 31);
    assert_eq!(
        effects,
        vec![Effect::PlacesPaid {
            outsiders: 2 * each,
            // The project is paid for one place however many it holds.
            project: each,
            stored: 28 * each,
        }]
    );
    assert_eq!((c.mine_of(u(60)), c.mine_of(u(61))), (each, each));
    assert_eq!(c.mine_of(treasury()), treasury_before + each);
    assert_eq!(c.rule(RuleAccount::PlacesStore), 28 * each);
    assert_eq!(c.rule(RuleAccount::Places), 42_000 * MINE - 31 * each);
    // The next day there is only that remainder, under one unit a place: nothing is paid.
    let effects = c.goto(2, 0, vec![]);
    assert_eq!(effects, vec![]);
}

#[test]
fn with_no_place_filled_the_whole_pot_is_stored() {
    let mut c = Chain::settled();
    c.mine(&[(u(1), minutes(0, 1))]);
    let effects = c.goto(1, 0, vec![]);
    let each = 50 * MINE / 31;
    assert_eq!(
        effects,
        vec![Effect::PlacesPaid {
            outsiders: 0,
            project: 0,
            stored: 31 * each,
        }]
    );
    assert_eq!(c.rule(RuleAccount::PlacesStore), 31 * each);
    assert_eq!(c.rule(RuleAccount::Places), 50 * MINE - 31 * each);
}

#[test]
fn a_place_that_does_not_exist_cannot_be_set() {
    let mut c = Chain::settled();
    c.refuse_item(set_place(31, PlaceHolder::Project), Refusal::NoSuchPlace);
    c.refuse_item(
        set_place(255, PlaceHolder::Outsider(u(60))),
        Refusal::NoSuchPlace,
    );
    assert!(!c.s.barred.contains(&u(60)));
    assert!(!c.s.accounts.contains_key(&u(60)));
}

#[test]
fn a_project_key_cannot_hold_a_place_as_an_outsider() {
    let mut c = Chain::settled();
    for key in [treasury(), faucet_operator(), bot(2), fleet(0)] {
        c.refuse_item(
            set_place(0, PlaceHolder::Outsider(key)),
            Refusal::NotAllowed,
        );
    }
    assert_eq!(c.s.places[0], PlaceHolder::Empty);
}

#[test]
fn a_validators_registered_account_is_barred_from_embers_from_then_on() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    c.run(
        u(1),
        TxBody::Instruct(Instructions {
            mining_swap_bps: 5_000,
            ..Instructions::default()
        }),
    );
    c.run(
        u(1),
        TxBody::SetWaiting {
            sell: Asset::Mine,
            amount: 100 * MINE,
            min_out: EMBER,
            then_stake: false,
        },
    );
    assert_eq!(c.mine_of(u(1)), 900 * MINE);
    c.ok(vec![set_place(4, PlaceHolder::Outsider(u(1)))]);
    assert!(c.s.barred.contains(&u(1)));
    // Its waiting swap is cancelled with its funds returned, and its instructions are cleared.
    assert!(c.s.waiting.is_empty());
    assert_eq!(c.mine_of(u(1)), 1_000 * MINE);
    assert_eq!(c.s.accounts[&u(1)].instructions, Instructions::default());
    // It can no longer swap, wait, instruct, or be sent Embers; MINE it still moves.
    c.refuse_tx(u(1), swap(Asset::Mine, MINE, 0), Refusal::NotAllowed);
    c.refuse_tx(
        u(1),
        TxBody::SetWaiting {
            sell: Asset::Mine,
            amount: MINE,
            min_out: 1,
            then_stake: false,
        },
        Refusal::NotAllowed,
    );
    c.refuse_tx(
        u(1),
        TxBody::Instruct(Instructions::default()),
        Refusal::NotAllowed,
    );
    c.run(u(2), swap(Asset::Mine, 100 * MINE, 0));
    c.refuse_tx(u(2), send_embers(u(1), 1), Refusal::NotAllowed);
    c.run(u(1), transfer(u(2), MINE));
    assert_eq!(c.mine_of(u(1)), 999 * MINE);
}

#[test]
fn an_accounts_allowance_grows_with_the_mine_it_has_at_stake_as_the_hour_began() {
    let mut c = Chain::settled();
    c.open_tables();
    c.open_staking();
    let (base, step, most) = {
        let p = &c.s.params;
        (
            p.general_allowance,
            p.allowance_step,
            p.allowance_extra_most,
        )
    };
    assert_eq!((base, step, most), (60, 10 * MINE, 540));
    // An account that does not exist, and one that holds nothing, have the base.
    assert_eq!(c.s.allowance_of(&u(9)), base);
    // A grant does not count, and mined MINE does not count in the hour it came in, as any
    // ordinary MINE that came in (decision 150: mined MINE is ordinary MINE).
    c.mine(&[(u(1), 1)]);
    c.run(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(1),
            daily: false,
        },
    );
    let held = c.s.accounts.get(&u(1)).unwrap().clone();
    assert!(held.mine > 10 * MINE && held.granted && held.fresh == 0);
    assert_eq!(c.s.allowance_of(&u(1)), base);
    // Ordinary MINE counts, one transaction for each ten: mined MINE among it, from the hour
    // after it came in.
    c.fund(&[(u(2), 1), (u(3), 1)]);
    c.after(HOUR, vec![]);
    let whole = c.mine_of(u(2));
    assert_eq!(whole, c.mine_of(u(3)));
    let extra = |mine: mine_kernel::Amount| (mine / step) as u32;
    assert!(extra(whole) >= 20 && extra(whole) < most, "{whole}");
    assert_eq!(c.s.allowance_of(&u(2)), base + extra(whole));
    // MINE that came in this hour does not count until the next, for whoever holds it: sent
    // from one account to another it raises the allowance of neither twice.
    let sent = 100 * MINE;
    c.run(u(2), transfer(u(3), sent));
    assert_eq!(c.s.allowance_of(&u(2)), base + extra(whole - sent));
    assert_eq!(c.s.allowance_of(&u(3)), base + extra(whole));
    // Staking it at once does not make it count sooner.
    c.run(
        u(3),
        TxBody::Stake {
            amount: whole + sent,
            months: 0,
        },
    );
    assert_eq!(c.s.allowance_of(&u(3)), base + extra(whole));
    // The next hour it counts where it is, ordinary or staked.
    c.after(HOUR, vec![]);
    assert_eq!(c.s.allowance_of(&u(2)), base + extra(whole - sent));
    assert_eq!(c.s.allowance_of(&u(3)), base + extra(whole + sent));
    // Checked mined MINE counts as ordinary MINE, staked or not: account 1 stakes all it mined,
    // and the next hour counts it.
    let mined = c.mine_of(u(1));
    assert!(mined > 10 * MINE);
    c.run(
        u(1),
        TxBody::Stake {
            amount: mined,
            months: 0,
        },
    );
    c.after(HOUR, vec![]);
    let stake = c.s.stakes.get(&u(1)).unwrap();
    assert_eq!(stake.staked, mined);
    assert_eq!(c.s.allowance_of(&u(1)), base + extra(mined));
    assert_eq!(c.s.allowance_of(&u(3)), base + extra(whole + sent));
    // At most 540 more, however much is held.
    c.s.accounts.get_mut(&u(2)).unwrap().mine = 1_000_000 * MINE;
    assert_eq!(c.s.allowance_of(&u(2)), base + most);
    c.s.accounts.get_mut(&u(2)).unwrap().mine = whole - sent;

    // The allowance is what the kernel holds an account to: account 3 sends exactly that many,
    // refused transactions among them, and the next is refused for nothing.
    let allowed = c.s.allowance_of(&u(3));
    for n in 0..allowed {
        // Every third is refused by its own rule, which is the sender's fault: it spends the
        // allowance like one that is carried out.
        if n % 3 == 0 {
            c.refuse_tx(u(3), transfer(u(3), MINE), Refusal::SelfTransfer);
        } else {
            let same = mine_kernel::state::Instructions::default();
            c.run(u(3), TxBody::Instruct(same));
        }
    }
    assert_eq!(c.s.accounts.get(&u(3)).unwrap().lane.general, allowed);
    let over = c.tx(u(3), TxBody::CancelWaiting);
    c.refuse_item(over, Refusal::AllowanceSpent);
}
