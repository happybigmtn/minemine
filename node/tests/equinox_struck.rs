//! Equinox's struck flip (game 109, DAY STRUCK 101 and NIGHT STRUCK 111; `docs/build/par/equinox.md`,
//! "The struck flip") through the node, whole rounds on the test network.
//!
//! The rare outcomes are forced by seed search: the test network's seeds are fixed by view, so
//! before a book (or a ride) lands the test works out which idle blocks put it in a view whose
//! seed draws the strike and the flip it wants, and lands it there. Every forced round is then
//! checked against what anyone holding the seed works out: the record's strike is
//! `draw::strikes` of the seed, every return is `round::settle_struck`'s, the balance moves by
//! the net, and EDGE is the acceptance's C plus every ride's at the strike.
//!
//! - ×5 won and ridden seven times to the struck ladder's top, taken there by itself: ×947.85,
//!   inside the reserve;
//! - ×2, ×3 and ×4 won and taken; a strike on a losing flip; a struck win left to time out;
//! - a book of both struck faces; the ladder beside a struck bet; a mix the interface's bound
//!   refuses.

use commonware_codec::Encode as _;
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::{keccak256, Hash};
use mine_house::draw::{self, Draws};
use mine_house::games::equinox::{
    self, replay, struck_ride_edge, Fate, DAY, END, NIGHT, RIDE_DAY, RIDE_NIGHT, STRUCK_DAY,
    STRUCK_HUNDREDTHS, STRUCK_NIGHT, STRUCK_TOP, TAKE, TAKE_MARK, TEMPERS,
};
use mine_house::games::{self, EQUINOX};
use mine_house::{round, Bet, HouseAct, HouseBet, Stage};
use mine_kernel::{AccountId, MINE};
use mine_node::{
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};
use mine_table::SeedId;

const SCALE: u128 = mine_house::round::SCALE;

fn sim() -> Sim {
    mine_node::local::tune(Tuning {
        hour_ms: Some(10_000),
        house_mine: Some(35_000_000),
        ..Tuning::default()
    });
    let mut sim = Sim::new(Local {
        validators: 4,
        players: 4,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    });
    sim.check_root = true;
    sim
}

fn account(key: &ed25519::PrivateKey) -> AccountId {
    AccountId(key_of(&key.public_key()))
}

fn send(sim: &mut Sim, key: &ed25519::PrivateKey, call: Call) -> String {
    let txs = sim.sign(vec![(key, call)]);
    let out = sim.block(200, txs);
    if out.receipts[0].ok {
        String::new()
    } else {
        out.receipts[0].why.clone()
    }
}

fn add(a: (u128, u128), b: (u128, u128)) -> (u128, u128) {
    let f = a.1 + b.1;
    (a.0 + b.0 + f / SCALE, f % SCALE)
}

/// C of `amount` at `num/den`, as whole units and 10^-18 of a unit.
fn c_of(amount: u128, num: u128, den: u128) -> (u128, u128) {
    let a = amount * num;
    (a / den, (a % den) * SCALE / den)
}

/// The seed the test network gives view `view` of the head's term, as the chain hashes it.
fn seed_of(sim: &Sim, view: u64) -> Hash {
    let id = SeedId {
        term: sim.chain.head.term,
        view,
    };
    keccak256(&sim.seed(id).signature.encode())
}

/// Idle blocks until a call landing in the next block would have its step drawn from a seed that
/// `want` accepts, `offset` views after the view of the block it lands in; returns that seed. A
/// call's step is drawn from the seed of the view after its block (`offset` 1); a ride's flip,
/// two steps on, from a later one (calibrated below). At most `most` idle blocks.
fn steer(sim: &mut Sim, offset: u64, most: u64, want: impl Fn(&Hash) -> bool) -> Hash {
    let head = sim.chain.head.view;
    let k = (0..most)
        .find(|k| want(&seed_of(sim, head + k + 1 + offset)))
        .expect("a view whose seed draws what is wanted");
    let check = sim.check_root;
    sim.check_root = false;
    for _ in 0..k {
        sim.block(200, vec![]);
    }
    sim.check_root = check;
    seed_of(sim, sim.chain.head.view + 1 + offset)
}

/// Blocks until the round waits for TAKE or a ride (its step, what it has shown), or is gone.
fn wait(sim: &mut Sim, id: u64, list: &[Bet]) -> Option<(u32, Vec<u8>)> {
    for _ in 0..8 {
        match sim.chain.houses.round(id) {
            None => return None,
            Some(r) if matches!(r.stage, Stage::Choose { .. }) => {
                if replay(list, &r.shown).unwrap().waiting() {
                    return Some((r.step, r.shown.clone()));
                }
                sim.block(200, vec![]);
            }
            Some(_) => {
                sim.block(200, vec![]);
            }
        }
    }
    panic!("the round neither waited for the player nor settled");
}

/// What a forced round should come to.
struct Want {
    /// The multiple the book's first seed must strike with.
    multiple: u32,
    /// The first flip.
    first: u8,
}

/// Lands `list` in a view whose seed strikes with `want.multiple` and flips `want.first` first.
/// Returns the round's number and the C credited at acceptance.
fn book_forced(
    sim: &mut Sim,
    key: &ed25519::PrivateKey,
    list: &[Bet],
    want: Want,
) -> (u64, (u128, u128)) {
    let id = sim.chain.kernel.house.next_round;
    let seed = steer(sim, 1, 20_000, |h| {
        draw::strikes(h, id, &TEMPERS) == vec![want.multiple]
            && Draws::new(*h, id, 0).int(2) as u8 == want.first
    });
    let call = Call::HouseBet(HouseBet {
        game: EQUINOX,
        bets: list.to_vec(),
        hand: None,
    });
    assert_eq!(send(sim, key, call), "");
    assert_eq!(sim.chain.kernel.house.next_round, id + 1);
    // The round waits for exactly the seed the search found.
    let r = sim.chain.houses.round(id).expect("the round is open");
    let Stage::Seed { target } = r.stage else {
        panic!("a new book waits for its seed");
    };
    assert_eq!(seed_of(sim, target.view), seed);
    let k = sim.chain.kernel.house_rounds[&id];
    let q = round::quote(EQUINOX, list).unwrap();
    assert_eq!(
        (k.stake, k.most_stake, k.max_profit, k.long),
        (q.stake, q.most_stake, q.max_profit, true)
    );
    assert_eq!((k.cost, k.cost_frac), (q.cost, q.cost_frac));
    (id, (q.cost, q.cost_frac))
}

/// The record of a settled round, checked against the seed, the rules, the balance and the C.
fn settled(
    sim: &Sim,
    who: &AccountId,
    id: u64,
    list: &[Bet],
    before: u128,
    c: (u128, u128),
    m: u32,
) -> u128 {
    assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
    let rec = sim.chain.houses.settled_records(who)[0].clone();
    assert_eq!(rec.id, id);
    assert_eq!(rec.strike, vec![m], "the record's strike");
    assert_eq!(rec.outcome.last(), Some(&END));
    let game = games::game(EQUINOX).unwrap();
    let paid = round::settle_struck(game, list, &rec.outcome, &rec.strike).unwrap();
    assert_eq!(
        rec.returns, paid.returns,
        "every return is the struck rule's"
    );
    let returned: u128 = rec.returns.iter().sum();
    let stake: u128 = list.iter().map(|b| b.amount).sum();
    assert_eq!(
        sim.chain.kernel.accounts[who].mine,
        before - stake + returned,
        "the balance moves by the net"
    );
    let cap = mine_kernel::num::part(stake, 99);
    let (eff_cost, eff_frac) = if c.0 > cap || (c.0 == cap && c.1 > 0) {
        (cap, 0)
    } else {
        (c.0, c.1)
    };
    assert!(
        rec.edge == eff_cost || (eff_frac > 0 && rec.edge == eff_cost + 1),
        "EDGE is the capped C: {} for {eff_cost}",
        rec.edge,
    );
    returned
}

#[test]
fn struck_flips_play_whole_rounds_through_the_node_with_every_rare_outcome_forced() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let who = account(&player);
    let day = [Bet {
        kind: STRUCK_DAY,
        amount: MINE,
    }];

    // --- A struck kind not struck, won and ridden once: calibrates where a ride's flip is drawn.
    let before = sim.chain.kernel.accounts[&who].mine;
    let (id, mut c) = book_forced(
        &mut sim,
        &player,
        &day,
        Want {
            multiple: 1,
            first: DAY,
        },
    );
    let (step, shown) = wait(&mut sim, id, &day).expect("a win waits");
    assert_eq!(shown, vec![DAY]);
    let call = Call::HouseAct(HouseAct {
        round: id,
        step,
        action: RIDE_DAY,
    });
    let acted_view = sim.chain.head.view + 1;
    assert_eq!(send(&mut sim, &player, call), "");
    let f = struck_ride_edge(1, 1).unwrap();
    c = add(c, c_of(MINE, f.num, f.den));
    // Find the seed the ride's flip waits for.
    let mut flip_offset = None;
    for _ in 0..6 {
        sim.block(200, vec![]);
        if let Some(r) = sim.chain.houses.round(id) {
            if let (Stage::Seed { target }, Some(&last)) = (r.stage, r.shown.last()) {
                if last == TAKE_MARK + RIDE_DAY {
                    flip_offset = Some(target.view - acted_view);
                    break;
                }
            }
        }
    }
    let flip_offset = flip_offset.expect("the ride's flip waits for a seed");
    // Take whatever it came to.
    while let Some((step, _)) = wait(&mut sim, id, &day) {
        let call = Call::HouseAct(HouseAct {
            round: id,
            step,
            action: TAKE,
        });
        assert_eq!(send(&mut sim, &player, call), "");
    }
    settled(&sim, &who, id, &day, before, c, 1);

    // --- x5, won, and ridden seven times to the top, every flip forced to DAY.
    let before = sim.chain.kernel.accounts[&who].mine;
    let (id, mut c) = book_forced(
        &mut sim,
        &player,
        &day,
        Want {
            multiple: 5,
            first: DAY,
        },
    );
    assert_eq!(
        sim.chain.kernel.house_rounds[&id].max_profit,
        5 * MINE * 18_957 / 100 - MINE,
        "x5 at rung 8 reserved"
    );
    let mut rides = 0;
    while let Some((step, shown)) = wait(&mut sim, id, &day) {
        let d = replay(&day, &shown).unwrap();
        let wins = d.lamps[0].wins;
        assert_eq!(d.lamps[0].fate, Fate::Reached);
        assert_eq!(sim.chain.houses.round(id).unwrap().strike, vec![5]);
        // The ride's flip is drawn at the step after the ride's, from the seed `flip_offset`
        // views after the block the ride lands in.
        let flip_step = step + 1;
        steer(&mut sim, flip_offset, 50, |h| {
            Draws::new(*h, id, flip_step).int(2) as u8 == DAY
        });
        let call = Call::HouseAct(HouseAct {
            round: id,
            step,
            action: RIDE_DAY,
        });
        assert_eq!(send(&mut sim, &player, call), "");
        let f = struck_ride_edge(wins, 5).unwrap();
        c = add(c, c_of(MINE, f.num, f.den));
        rides += 1;
    }
    assert_eq!(rides, STRUCK_TOP - 1, "seven rides");
    let back = settled(&sim, &who, id, &day, before, c, 5);
    assert_eq!(
        back,
        5 * MINE * STRUCK_HUNDREDTHS[usize::from(STRUCK_TOP) - 1] / 100
    );
    assert_eq!(
        back,
        MINE * 94_785 / 100,
        "x947.85, taken at the top by itself"
    );
    let rec = sim.chain.houses.settled_records(&who)[0].clone();
    assert!(
        !rec.outcome.contains(&(TAKE_MARK + TAKE)),
        "no TAKE was sent"
    );

    // --- x2, x3 and x4, won and taken.
    for m in [2u32, 3, 4] {
        let before = sim.chain.kernel.accounts[&who].mine;
        let (id, c) = book_forced(
            &mut sim,
            &player,
            &day,
            Want {
                multiple: m,
                first: DAY,
            },
        );
        let (step, _) = wait(&mut sim, id, &day).expect("a win waits");
        let call = Call::HouseAct(HouseAct {
            round: id,
            step,
            action: TAKE,
        });
        assert_eq!(send(&mut sim, &player, call), "");
        assert!(wait(&mut sim, id, &day).is_none());
        let back = settled(&sim, &who, id, &day, before, c, m);
        assert_eq!(back, u128::from(m) * MINE * 171 / 100);
    }

    // --- A strike on a losing flip: NIGHT STRUCK, struck x5, the flip DAY. Nothing back; the
    // strike is in the record all the same, and EDGE is the C at acceptance.
    let night = [Bet {
        kind: STRUCK_NIGHT,
        amount: 2 * MINE,
    }];
    let before = sim.chain.kernel.accounts[&who].mine;
    let (id, c) = book_forced(
        &mut sim,
        &player,
        &night,
        Want {
            multiple: 5,
            first: DAY,
        },
    );
    assert!(wait(&mut sim, id, &night).is_none());
    assert_eq!(settled(&sim, &who, id, &night, before, c, 5), 0);

    // --- A struck win left to time out: TAKE is made for the player at x3.
    let before = sim.chain.kernel.accounts[&who].mine;
    let (id, c) = book_forced(
        &mut sim,
        &player,
        &day,
        Want {
            multiple: 3,
            first: DAY,
        },
    );
    wait(&mut sim, id, &day).expect("a win waits");
    sim.block(equinox::DECISION_MS + 500, vec![]);
    for _ in 0..3 {
        sim.block(200, vec![]);
    }
    assert!(wait(&mut sim, id, &day).is_none());
    let back = settled(&sim, &who, id, &day, before, c, 3);
    assert_eq!(back, 3 * MINE * 171 / 100);
    let rec = sim.chain.houses.settled_records(&who)[0].clone();
    assert_eq!(rec.outcome, vec![DAY, TAKE_MARK + TAKE, END]);

    // --- Both struck faces in one book, struck x4: NIGHT wins, DAY loses.
    let both = [
        Bet {
            kind: STRUCK_DAY,
            amount: MINE,
        },
        Bet {
            kind: STRUCK_NIGHT,
            amount: MINE,
        },
    ];
    let before = sim.chain.kernel.accounts[&who].mine;
    let (id, c) = book_forced(
        &mut sim,
        &player,
        &both,
        Want {
            multiple: 4,
            first: NIGHT,
        },
    );
    let (step, _) = wait(&mut sim, id, &both).expect("a win waits");
    let call = Call::HouseAct(HouseAct {
        round: id,
        step,
        action: TAKE,
    });
    assert_eq!(send(&mut sim, &player, call), "");
    assert!(wait(&mut sim, id, &both).is_none());
    let rec = sim.chain.houses.settled_records(&who)[0].clone();
    assert_eq!(rec.returns, vec![0, 4 * MINE * 171 / 100]);
    settled(&sim, &who, id, &both, before, c, 4);

    // --- The ladder beside a struck bet, struck x2, DAY first: both reached, ridden on NIGHT,
    // which is forced to win. The struck ride is charged at x2, the ladder's ride unscaled; the
    // struck return is doubled, the ladder's not.
    let mixed = [
        Bet {
            kind: STRUCK_DAY,
            amount: 10 * MINE,
        },
        Bet {
            kind: 1,
            amount: MINE / 10,
        },
    ];
    let before = sim.chain.kernel.accounts[&who].mine;
    let (id, mut c) = book_forced(
        &mut sim,
        &player,
        &mixed,
        Want {
            multiple: 2,
            first: DAY,
        },
    );
    let (step, shown) = wait(&mut sim, id, &mixed).expect("both win");
    let d = replay(&mixed, &shown).unwrap();
    assert!(d.lamps.iter().all(|l| l.fate == Fate::Reached));
    steer(&mut sim, flip_offset, 50, |h| {
        Draws::new(*h, id, step + 1).int(2) as u8 == NIGHT
    });
    let call = Call::HouseAct(HouseAct {
        round: id,
        step,
        action: RIDE_NIGHT,
    });
    assert_eq!(send(&mut sim, &player, call), "");
    let f = struck_ride_edge(1, 2).unwrap();
    c = add(c, c_of(10 * MINE, f.num, f.den));
    let f = equinox::ride_edge(1).unwrap();
    c = add(c, c_of(MINE / 10, f.num, f.den));
    let (step, _) = wait(&mut sim, id, &mixed).expect("the ride won");
    let call = Call::HouseAct(HouseAct {
        round: id,
        step,
        action: TAKE,
    });
    assert_eq!(send(&mut sim, &player, call), "");
    assert!(wait(&mut sim, id, &mixed).is_none());
    let rec = sim.chain.houses.settled_records(&who)[0].clone();
    assert_eq!(
        rec.returns,
        vec![2 * 10 * MINE * 335 / 100, MINE / 10 * 384 / 100]
    );
    settled(&sim, &who, id, &mixed, before, c, 2);

    // --- A mix the interface's bound for a round of many steps refuses: DAY 1 beside DAY STRUCK
    // at 1 MINE each (its calm bet reserved at x5 too passes 1,000 times the book).
    let refused = [
        Bet {
            kind: 1,
            amount: MINE,
        },
        Bet {
            kind: STRUCK_DAY,
            amount: MINE,
        },
    ];
    let call = Call::HouseBet(HouseBet {
        game: EQUINOX,
        bets: refused.to_vec(),
        hand: None,
    });
    assert_eq!(send(&mut sim, &player, call), "house/stake");
}
