//! The four skill tables played from a page through a gateway it does not trust
//! (`docs/build/CHAIN-TABLES.md`). Every tap in a round goes out as a seal; what is under the seal
//! is the table's short form of the round's taps (the choice, once more for each spark on it),
//! whatever the page tapped on the way there; the page reveals it when the proven leaf opens the
//! window; a tap the table would refuse is refused on the page and nothing is sent; and the
//! page's own arithmetic of what it is owed, tie round and all, is what the chain pays.
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::{parse_hex, Action, Json};
use mine_gateway::hub::{block_message, Subscription};
use mine_kernel::GameId;
use mine_node::sim::secret_of;
use mine_node::types::{key_of, Call, Tx};
use mine_table::games::{game, SKILL_BLACKJACK, SKILL_CRAPS, SKILL_DRAGON_TIGER, SKILL_ROULETTE};
use mine_table::games::{SKILL_HOLD_THE_LINE, SKILL_SPRINT, SKILL_THE_WELL};
use mine_table::{link_at, seal_and_reveal, PlayCall, Stage};
use mine_web::{
    harness::{key_hex, local, World},
    page::Page,
};

fn field<'a>(json: &'a Json, path: &[&str]) -> &'a Json {
    path.iter()
        .fold(json, |at, key| at.get(key).unwrap_or(&Json::Null))
}

fn ints(j: &Json) -> Vec<i64> {
    j.as_arr()
        .unwrap_or(&[])
        .iter()
        .filter_map(Json::as_int)
        .collect()
}

fn tx_of(signed: &str) -> Tx {
    let json = Json::parse(signed).unwrap();
    Tx::decode(&parse_hex(field(&json, &["tx"]).as_str().unwrap()).unwrap()).unwrap()
}

/// What a scripted seat plays, from the proven state: its lowest lantern or card, or a choice by
/// its seat; one action, no sparks. At Blackjack, hit under 17 and else stand, and nothing for a
/// seat no longer in the hand.
fn scripted(play: GameId, state: &Json, seat: usize, round: usize) -> Option<Action> {
    let tie = !field(state, &["kit", "tie"]).is_null();
    if play == SKILL_BLACKJACK {
        // In a hand's first round the play goes with the seat's lowest token, a natural's too.
        let status = field(state, &["status"]).as_arr()?.get(seat)?.as_str()?;
        let first = field(state, &["step"]).as_int() == Some(0) && !tie;
        if status != "in" && !(first && status == "stood") {
            return None;
        }
        let pips = |c: &i64| (c % 13 + 1).min(10);
        let hand = ints(field(state, &["hands"]).as_arr()?.get(seat)?);
        let hard: i64 = hand.iter().map(pips).sum();
        let soft = hand.iter().any(|c| pips(c) == 1) && hard + 10 <= 21;
        let total = if soft { hard + 10 } else { hard };
        let play = if total < 17 && status == "in" {
            "hit"
        } else {
            "stand"
        };
        if !first {
            return Some(Action::new(play));
        }
        let token = *ints(field(state, &["tokens"]).as_arr()?.get(seat)?).first()?;
        return Some(Action::new(&format!("{play}-{token}")));
    }
    if play == SKILL_HOLD_THE_LINE {
        return Some(Action::new(&format!("d{}", (seat + round) % 6 + 1)));
    }
    if play == SKILL_SPRINT {
        // Its smallest card left.
        let played = ints(field(state, &["played"]).as_arr()?.get(seat)?);
        let card = (1..=8).find(|c| !played.contains(c))?;
        return Some(Action::new(&format!("c{card}")));
    }
    if play == SKILL_THE_WELL {
        // A bucket left, by seat and round; in the tie round every bucket is in hand again.
        let used = ints(field(state, &["used"]).as_arr()?.get(seat)?);
        let top = field(state, &["o", "top"]).as_int().unwrap_or(7);
        let hand: Vec<i64> = (1..=top).filter(|b| tie || !used.contains(b)).collect();
        let bucket = *hand.get((seat + round) % hand.len().max(1))?;
        return Some(Action::new(&format!("a{bucket}")));
    }
    Some(if play == SKILL_ROULETTE {
        let left = ints(&field(state, &["left"]).as_arr().unwrap()[seat]);
        // (Asked for outside a round too, when every lantern is played: any worth then.)
        let worth = if tie {
            1
        } else {
            left.iter().min().copied().unwrap_or(1)
        };
        let spots = ["day", "night", "odd", "dozen-1", "dozen-3", "low"];
        Action::new(spots[(seat + round) % spots.len()]).with_int("worth", worth)
    } else if play == SKILL_DRAGON_TIGER {
        let played = ints(&field(state, &["played"]).as_arr().unwrap()[seat]);
        let card = (1..=8).find(|c| tie || !played.contains(c)).unwrap_or(1);
        Action::new(&format!(
            "{}{card}",
            if (seat + round).is_multiple_of(2) {
                'd'
            } else {
                't'
            }
        ))
    } else {
        let choices = ["pass", "dont", "y6", "n4", "y8", "n10", "y5"];
        Action::new(choices[(seat + round) % choices.len()])
    })
}

/// Seven seats played by script: each seals one action in every sealed phase, reveals it, and
/// opens its link.
fn others(
    world: &mut World,
    keys: &[ed25519::PrivateKey],
    play: GameId,
    table: u64,
    seq: &mut u64,
) -> Vec<Tx> {
    let Some(t) = world.sim.chain.tables.table(table) else {
        return Vec::new();
    };
    let leaf = Json::parse(&String::from_utf8(t.leaf()).unwrap()).unwrap();
    let heat = field(&leaf, &["heat"]).clone();
    let state = field(&heat, &["state"]).clone();
    let phase = field(&heat, &["phaseIndex"]).as_int().unwrap() as usize;
    let sealed = (game(play).unwrap().sealed_now)(&heat);
    let seals = field(&leaf, &["seals"]).as_arr().unwrap().to_vec();
    let stage = t.stage.clone();
    let acting = t.summary().get("acting") == Some(&Json::Bool(true));
    // (Blackjack numbers its hands, not rounds; its script does not need the number.)
    let round = field(&state, &["round"]).as_int().unwrap_or(0) as usize;
    let mut calls: Vec<(&ed25519::PrivateKey, Call)> = Vec::new();
    for key in keys {
        let Some(seat) = t.seat_of(&mine_kernel::AccountId(key_of(&key.public_key()))) else {
            continue;
        };
        if let Stage::Opening { round, .. } = stage {
            if field(&leaf, &["openedNow"]).as_arr().unwrap()[seat].is_null() {
                let link = link_at(&secret_of(key, 0), round).unwrap();
                calls.push((key, Call::Play(PlayCall::Open { table, round, link })));
            }
            continue;
        }
        let mine = seals
            .iter()
            .find(|s| field(s, &["seat"]).as_int() == Some(seat as i64));
        let salt = mine_core::keccak256(&[seat as u8, phase as u8]);
        // A seat outside the tie round has nothing to seal.
        let in_round = match field(&state, &["kit", "tie"]) {
            Json::Null => true,
            tied => ints(tied).contains(&(seat as i64)),
        };
        let Some(action) = scripted(play, &state, seat, round) else {
            continue;
        };
        let (seal, reveal) = seal_and_reveal(table, phase, seat, &salt, &[action]);
        let send = match (&stage, mine) {
            (Stage::Play, None) if sealed && acting && in_round => seal,
            (Stage::Reveal { .. }, Some(s)) if field(s, &["actions"]).is_null() => reveal,
            _ => continue,
        };
        *seq += 1;
        calls.push((
            key,
            Call::Play(PlayCall::Act {
                table,
                seq: *seq,
                action: send.to_json().canonical(),
            }),
        ));
    }
    world.sim.sign(calls)
}

/// What the page taps in a round, and the list its seal must then hold. It changes its mind,
/// backs its choice with every spark it holds, takes one back, and taps something the table
/// refuses along the way.
struct Taps {
    taps: Vec<Action>,
    /// A tap the table refuses, with its reason; it is tried last and must change nothing.
    refused: Option<(Action, &'static str)>,
    sealed: Vec<Action>,
}

fn taps(play: GameId, view: &Json, me: usize, variant: usize) -> Taps {
    let table = field(view, &["table"]);
    if play == SKILL_BLACKJACK {
        // No sparks: the page first thinks of the other choice, then hits under 17 or stands.
        // Backing the dealer after a hand's first decision round is refused on the page.
        // In a hand's first round each play goes with a token: the choice with the highest on a
        // strong hand (by the variant's line) and the lowest otherwise, the thought with the other
        // end. A natural only stands.
        let total = ints(field(table, &["totals"]))[me];
        let natural = field(table, &["status"]).as_arr().unwrap()[me].as_str() == Some("stood");
        let hit = total < 12 + (variant % 7) as i64 && !natural;
        let tokens = ints(&field(table, &["tokens"]).as_arr().unwrap()[me]);
        let placing = field(table, &["tokenRound"]).as_bool() == Some(true);
        let with = |play: &str, token: Option<&i64>| match (placing, token) {
            (true, Some(t)) => Action::new(&format!("{play}-{t}")),
            _ => Action::new(play),
        };
        let strong = natural || total >= 17 + (variant % 4) as i64;
        let (pick, other) = if strong {
            (tokens.last(), tokens.first())
        } else {
            (tokens.first(), tokens.last())
        };
        let choice = with(if hit { "hit" } else { "stand" }, pick);
        let first = with(if hit || natural { "stand" } else { "hit" }, other);
        let late = field(table, &["step"]).as_int() != Some(0);
        return Taps {
            taps: vec![first, choice.clone()],
            refused: late.then(|| (Action::new("dealer"), "not allowed now")),
            sealed: vec![choice],
        };
    }
    if play == SKILL_HOLD_THE_LINE {
        // No sparks: the page thinks of the bottom, settles on a depth by the variant (3 first),
        // taps it again (which backs nothing), and a depth past the shaft is refused on the page.
        let choice = Action::new(&format!("d{}", [3, 4, 2, 1, 5, 3, 4, 2][variant % 8]));
        return Taps {
            taps: vec![Action::new("d6"), choice.clone(), choice.clone()],
            refused: Some((Action::new("d7"), "not allowed now")),
            sealed: vec![choice],
        };
    }
    if play == SKILL_SPRINT {
        // No sparks: the page thinks of its biggest card, settles on its smallest (or the next
        // smallest, by variant), and a card it has played is refused on the page.
        let hand = ints(field(table, &["hand"]));
        let choice = Action::new(&format!("c{}", hand[(variant % 2).min(hand.len() - 1)]));
        let spent = (1..=8).find(|c| !hand.contains(c));
        return Taps {
            taps: vec![
                Action::new(&format!("c{}", hand.last().unwrap())),
                choice.clone(),
            ],
            refused: spent.map(|c| (Action::new(&format!("c{c}")), "not allowed now")),
            sealed: vec![choice],
        };
    }
    if play == SKILL_THE_WELL {
        // No sparks: the page thinks of its biggest bucket, settles on one by the variant, and a
        // bucket it has used is refused on the page.
        let hand = ints(field(table, &["hand"]));
        let top = field(table, &["top"]).as_int().unwrap_or(7);
        let choice = Action::new(&format!("a{}", hand[variant % hand.len()]));
        let used = (1..=top).find(|b| !hand.contains(b));
        return Taps {
            taps: vec![
                Action::new(&format!("a{}", hand.last().unwrap())),
                choice.clone(),
            ],
            refused: used.map(|b| (Action::new(&format!("a{b}")), "not allowed now")),
            sealed: vec![choice],
        };
    }
    let held = ints(field(table, &["kit", "held"]))[me] as usize;
    let tie = !field(table, &["kit", "tie"]).is_null();
    let (first, choice, refused) = if play == SKILL_ROULETTE {
        let left = ints(&field(table, &["left"]).as_arr().unwrap()[me]);
        let (low, high) = if tie {
            (1, 1)
        } else {
            (*left.iter().min().unwrap(), *left.iter().max().unwrap())
        };
        // A lantern it has already played, when it has played any.
        let spent = (1..=8).find(|w| !tie && !left.contains(w));
        (
            Action::new("day").with_int("worth", high),
            Action::new(
                [
                    "dozen-2", "night", "odd", "low", "dozen-3", "even", "high", "dozen-1",
                ][variant % 8],
            )
            .with_int("worth", low),
            spent.map(|w| (Action::new("even").with_int("worth", w), "bad worth")),
        )
    } else if play == SKILL_DRAGON_TIGER {
        let hand = ints(field(table, &["hand"]));
        let (low, high) = (hand[0], *hand.last().unwrap());
        let mid = hand[hand.len() / 2];
        let spent = (1..=8).find(|c| !hand.contains(c));
        // The variant picks the card (low, high or middle) and, with the hand's size, the side; the
        // choice is never the first thought (the high card on Dragon), which would back it.
        let card = [low, high, mid][(variant / 2) % 3];
        let tiger = (variant + hand.len()).is_multiple_of(2) || card == high;
        (
            Action::new(&format!("d{high}")),
            Action::new(&format!("{}{card}", if tiger { 't' } else { 'd' })),
            spent.map(|c| (Action::new(&format!("d{c}")), "not allowed now")),
        )
    } else {
        (
            Action::new("y2"),
            Action::new(["pass", "dont", "y6", "y8", "n4", "n10", "y5", "n9"][variant % 8]),
            Some((Action::new("y7"), "not allowed now")),
        )
    };
    // The first thought, the choice, a spark for each one held, and one taken back.
    let mut taps = vec![first, choice.clone()];
    taps.extend(std::iter::repeat_n(choice.clone(), held));
    let backed = if held > 0 {
        taps.push(Action::new("undo"));
        held - 1
    } else {
        0
    };
    Taps {
        taps,
        refused,
        sealed: vec![choice; 1 + backed],
    }
}

/// A heat played from a page; returns what the page was paid. `variant` changes the page's
/// choices, so that some heat of each table pays it.
fn a_page_plays(play: GameId, variant: usize) -> u128 {
    let mut world = World::new(local());
    let key = world.sim.local.player_key(0);
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    // Advance at least one certified block so the page has a verified height for AUD-12 UNTIL_MARK;
    // stepping `variant` extra blocks gives each retry heat a distinct consensus VRF seed.
    for _ in 0..=variant {
        let init = block_message(
            &world.step(Vec::new(), true),
            &Subscription {
                on: true,
                full: true,
                watch: page.0.watch(),
                ..Subscription::default()
            },
        );
        page.block(&init.canonical());
    }
    let seats = if play == SKILL_BLACKJACK
        || play == SKILL_HOLD_THE_LINE
        || play == SKILL_SPRINT
        || play == SKILL_THE_WELL
    {
        6
    } else {
        8
    };
    let other_keys: Vec<ed25519::PrivateKey> =
        (1..seats).map(|i| world.sim.local.player_key(i)).collect();
    let nonce =
        world.sim.chain.kernel.accounts[&mine_kernel::AccountId(key_of(&key.public_key()))].nonce;
    let mut pending = vec![tx_of(&page.enter_game(0, nonce, play.0))];
    let calls = other_keys
        .iter()
        .map(|k| {
            let Call::Enter {
                lobby,
                commit,
                pinned,
                ..
            } = world.sim.enter(k, 0, 0)
            else {
                unreachable!()
            };
            let game = Some(play);
            (
                k,
                Call::Enter {
                    lobby,
                    commit,
                    pinned,
                    game,
                },
            )
        })
        .collect();
    pending.extend(world.sim.sign(calls));

    let (mut seq, mut table, mut seat) = (0, None, None);
    let mut called: Option<i64> = None;
    let mut expected: Option<Vec<Action>> = None;
    let (mut rounds, mut reveals_in, mut refusals, mut backed_rounds) = (0, 0, 0, 0);
    let mut saw_own = false;
    let mut lost_rounds = 0;
    let mut lost_now = false;
    let mut tried = 0;
    let mut settled = None;
    for _ in 0..4_000 {
        let mut txs = std::mem::take(&mut pending);
        if let Some(table) = table {
            txs.extend(others(&mut world, &other_keys, play, table, &mut seq));
        }
        let published = world.step(txs, true);
        if table.is_none() {
            table = world.sim.table_of(&key);
            if let Some(t) = table {
                page.follow(&t.to_string()).unwrap();
            }
        }
        let sub = Subscription {
            on: true,
            table: page.0.table(),
            seat,
            full: true,
            proofs: page.0.table().is_some(),
            presence: false,
            watch: page.0.watch(),
        };
        let message = block_message(&published, &sub);
        let answer = Json::parse(&page.block(&message.canonical())).unwrap();
        assert_eq!(
            field(&answer, &["status"]).as_str(),
            Some("final"),
            "{answer:?}"
        );
        for block in field(&answer, &["blocks"]).as_arr().unwrap_or(&[]) {
            if !field(block, &["seat"]).is_null() {
                seat = field(block, &["seat"]).as_int().map(|s| s as usize);
            }
            for verdict in field(block, &["mine"]).as_arr().unwrap() {
                assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true), "{verdict:?}");
                if field(verdict, &["kind"]).as_str() == Some("reveal") {
                    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
                    reveals_in += 1;
                }
            }
            if let Some(s) = block.get("sealed").filter(|s| !s.is_null()) {
                assert_eq!(
                    field(s, &["revealed"]).as_bool(),
                    Some(true),
                    "every seal of the page's was revealed and played"
                );
            }
            let view = field(block, &["view"]);
            let round = field(view, &["phase", "round"]).as_int();
            for signed in field(block, &["submit"]).as_arr().unwrap() {
                let tx = tx_of(&signed.canonical());
                if field(signed, &["kind"]).as_str() == Some("reveal") {
                    // What the page reveals is the table's short form of what it tapped.
                    let Call::Play(PlayCall::Act { action, .. }) = &tx.call else {
                        panic!()
                    };
                    let action = Json::parse(action).unwrap();
                    let list = Json::parse(field(&action, &["actions"]).as_str().unwrap()).unwrap();
                    let want = expected.take().expect("the page sealed before it revealed");
                    assert_eq!(
                        list,
                        Json::Arr(want.iter().map(Action::to_json).collect()),
                        "the reveal is the choice, once more for each spark"
                    );
                }
                pending.push(tx);
            }
            let sealed_phase = field(view, &["phase", "sealed"]).as_bool() == Some(true);
            let open = field(view, &["legal"])
                .as_arr()
                .is_some_and(|l| !l.is_empty());
            let me = seat.unwrap_or(0);
            if sealed_phase && called == round && round.is_some() {
                // The page's own view shows its choice and its sparks on it; no gateway was told.
                let table = field(view, &["table"]);
                let own = ["pick", "mine"]
                    .iter()
                    .any(|k| !field(table, &[k]).is_null());
                // (In the round whose last seal was lost the page shows its last tap, which the
                // chain never took.)
                if let (true, Some(list), false) = (own, &expected, lost_now) {
                    saw_own = true;
                    let want = list.len() as i64 - 1;
                    if field(table, &["kit"]).is_null() {
                        // A table off the kit (Sprint): no sparks, and its own list of who sealed.
                        assert_eq!(want, 0);
                        assert_eq!(
                            field(table, &["sealed"]).as_arr().unwrap()[me].as_bool(),
                            Some(true)
                        );
                    } else {
                        assert_eq!(field(table, &["kit", "backing"]).as_int(), Some(want));
                        assert_eq!(
                            field(table, &["kit", "sealed"]).as_arr().unwrap()[me].as_bool(),
                            Some(true)
                        );
                    }
                }
            }
            if sealed_phase && open && round.is_some() && called != round {
                called = round;
                rounds += 1;
                let plan = taps(play, view, me, variant);
                // In the third round the last tap's seal never reaches the chain (it missed the
                // close): the chain holds the seal before it, and the page must reveal that one.
                let lost_last = rounds == 3;
                let mut before_last = None;
                for (i, tap) in plan.taps.iter().enumerate() {
                    let last = i + 1 == plan.taps.len();
                    if last && lost_last {
                        let held = Json::parse(&page.sealing()).unwrap();
                        before_last = Some(field(&held, &["actions"]).clone());
                    }
                    let signed = page.act(&tap.to_json().canonical()).unwrap();
                    let json = Json::parse(&signed).unwrap();
                    assert!(field(&json, &["sealed"]).as_int().is_some());
                    let tx = tx_of(&signed);
                    let Call::Play(PlayCall::Act { action, .. }) = &tx.call else {
                        panic!()
                    };
                    assert!(
                        {
                            // Nothing but a hash: no field of the tap is in it.
                            let sent = Json::parse(action).unwrap();
                            sent == Json::obj([
                                ("hash", field(&sent, &["hash"]).clone()),
                                ("type", Json::from("seal")),
                            ]) && field(&sent, &["hash"])
                                .as_str()
                                .is_some_and(|h| h.len() == 66)
                        },
                        "a tap goes out as a seal that shows nothing of it: {action}"
                    );
                    if !(last && lost_last) {
                        pending.push(tx);
                    }
                }
                tried += usize::from(plan.refused.is_some());
                if let Some((bad, why)) = &plan.refused {
                    // The table would refuse it when the seals open: the page says why, sends
                    // nothing, and what it had sealed stands.
                    let before = page.sealing();
                    assert_eq!(page.act(&bad.to_json().canonical()), Err(why.to_string()));
                    assert_eq!(page.sealing(), before);
                    refusals += 1;
                }
                if plan.sealed.len() > 1 {
                    backed_rounds += 1;
                }
                expected = Some(match before_last {
                    Some(list) => list
                        .as_arr()
                        .unwrap()
                        .iter()
                        .map(|a| Action::from_json(a).unwrap())
                        .collect(),
                    None => plan.sealed,
                });
                lost_rounds += usize::from(lost_last);
                lost_now = lost_last;
            }
            if !field(block, &["settled"]).is_null() {
                settled = Some(field(block, &["settled"]).clone());
            }
        }
        if settled.is_some() {
            break;
        }
    }
    let settled = settled.expect("the heat settled");
    assert!(saw_own, "the page saw its own sealed choice");
    assert_eq!(
        lost_rounds, 1,
        "a round whose last seal missed the close was played"
    );
    if play == SKILL_BLACKJACK {
        // A decision round for every hand the page was dealt into and not out of at once.
        assert!(rounds >= 4, "{rounds} decision rounds");
        // Backing the dealer after a hand's first decision round was refused on the page every
        // time it was tried (only in a hand the page stayed in past its first round).
        assert_eq!(
            refusals, tried,
            "a late back of the dealer was refused on the page"
        );
        assert_eq!(backed_rounds, 0, "no sparks at Blackjack");
        assert!(
            reveals_in >= rounds,
            "{reveals_in} reveals for {rounds} rounds"
        );
    } else if play == SKILL_HOLD_THE_LINE {
        assert!(rounds >= 6, "{rounds} rides");
        assert!(
            refusals >= 5,
            "a depth past the shaft was refused on the page"
        );
        assert_eq!(backed_rounds, 0, "no sparks at Hold the Line");
        assert!(reveals_in >= 6, "{reveals_in} reveals were proven in");
    } else if play == SKILL_SPRINT {
        assert!(rounds >= 8, "{rounds} rounds");
        assert!(
            refusals >= 7,
            "a card already played was refused on the page"
        );
        assert_eq!(backed_rounds, 0, "no sparks at Sprint");
        assert!(reveals_in >= 8, "{reveals_in} reveals were proven in");
    } else if play == SKILL_THE_WELL {
        assert!(rounds >= 6, "{rounds} rounds");
        assert!(refusals >= 5, "a used bucket was refused on the page");
        assert_eq!(backed_rounds, 0, "no sparks at The Well");
        assert!(reveals_in >= 6, "{reveals_in} reveals were proven in");
    } else {
        assert!(rounds >= 8, "{rounds} rounds");
        assert!(refusals >= 7, "a refused tap was tried in most rounds");
        if play == SKILL_ROULETTE {
            // Roulette has no sparks since 2026-11-14 (its taps of the choice again do nothing).
            assert_eq!(backed_rounds, 0, "no sparks at Roulette");
        } else {
            assert!(backed_rounds >= 5, "the page backed its choice with sparks");
        }
        // The page revealed in every round it sealed in (a tie round it is not in has no seal).
        assert!(reveals_in >= 8, "{reveals_in} reveals were proven in");
    }
    // What the page worked out from the last proven leaf is what its proven balance changed by.
    let (owed, change) = (
        field(&settled, &["owed"]).as_str().map(str::to_string),
        field(&settled, &["change"]).as_str().map(str::to_string),
    );
    assert!(owed.is_some(), "{settled:?}");
    assert_eq!(
        owed, change,
        "the page's own arithmetic is what the chain paid"
    );
    let split: Vec<u128> = field(&settled, &["split"])
        .as_arr()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().parse().unwrap())
        .collect();
    assert_eq!(split.len(), seats);
    assert!(world.sim.chain.kernel.tables.is_empty() && world.sim.chain.kernel.holds.is_empty());
    owed.unwrap().parse().unwrap()
}

/// Heats of a table from a page with its choices varied until one pays the page: the page's own
/// arithmetic matches what the chain paid in every heat, a win among them.
fn a_page_plays_and_is_paid(play: GameId) {
    let mut paid = Vec::new();
    // Up to sixteen heats, each with other choices (the world is the same in each).
    for variant in 0..16 {
        paid.push(a_page_plays(play, variant));
        if paid.last() > Some(&0) {
            return;
        }
    }
    panic!("no heat paid the page: {paid:?}");
}

#[test]
fn roulette_with_lanterns_is_played_from_a_page() {
    a_page_plays_and_is_paid(SKILL_ROULETTE);
}

#[test]
fn dragon_tiger_is_played_from_a_page() {
    a_page_plays_and_is_paid(SKILL_DRAGON_TIGER);
}

#[test]
fn craps_is_played_from_a_page() {
    a_page_plays_and_is_paid(SKILL_CRAPS);
}

#[test]
fn hold_the_line_is_played_from_a_page() {
    a_page_plays_and_is_paid(SKILL_HOLD_THE_LINE);
}

#[test]
fn sprint_is_played_from_a_page() {
    a_page_plays_and_is_paid(SKILL_SPRINT);
}

#[test]
fn the_well_is_played_from_a_page() {
    a_page_plays_and_is_paid(SKILL_THE_WELL);
}

#[test]
fn blackjack_is_played_from_a_page() {
    a_page_plays_and_is_paid(SKILL_BLACKJACK);
}
