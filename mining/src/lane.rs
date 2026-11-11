//! The mining lane: how many claims an hour the chain takes, the part kept for accounts
//! that have never claimed, and the lot for a turn when more accounts mine than fit.
//!
//! GDD 9.1 settles that the lane keeps part of its space for newcomers and leaves its
//! size to measurement; the lot for turns is open in GDD 21. This module is this lane's
//! proposal for all three, and `docs/build/MINING.md` sizes them from measurements.
//!
//! # The rules
//!
//! - The lane takes `general + newcomers` claims in each hour of the chain's time. A
//!   claim replaced by a later one from the same account takes room again.
//! - An account that has claimed before uses the general room only.
//! - An account that has never claimed uses the newcomers' room first. When that is full
//!   it may use the general room, but only while no lot for turns is in force.
//! - **The lot for turns.** When more accounts claimed in the last closed hour than the
//!   general room holds, each account that has claimed before needs a turn to claim for
//!   an hour. Its ticket is drawn from the beacon the hour began under, so a device knows
//!   at the start of an hour whether working through it will count ([`has_turn`]). On
//!   average as many accounts hold a turn as the general room has places.
//!
//! # What the newcomers' room does not do
//!
//! It cannot tell a person's first key from a farm's thousandth. It guarantees that
//! accounts already mining cannot crowd a new account out, which is what the GDD asks.
//! When the lane is full, a farm that makes a fresh key every hour competes with real
//! newcomers for that room, first come first served, and gets one hour's shares for each
//! key. That is why the room is small.

use draupnir_entropy::beacon::{Draw, MINING_TURN};
use draupnir_entropy::hash::Hash;

use crate::Account;

/// The lane's room, fixed at genesis and changeable on notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneParams {
    /// Claims an hour open to every account.
    pub general: u32,
    /// Claims an hour kept for accounts that have never claimed.
    pub newcomers: u32,
}

impl LaneParams {
    /// The room `docs/build/MINING.md` recommends: 300,000 claims an hour, a twentieth of
    /// them kept for newcomers.
    pub fn recommended() -> Self {
        LaneParams {
            general: 285_000,
            newcomers: 15_000,
        }
    }
}

/// Which room a claim was let into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    /// The room open to every account.
    General,
    /// The room kept for accounts that have never claimed.
    Newcomers,
}

/// Why the lane did not take a claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneRefusal {
    /// Every place the account could use this hour is taken.
    Full,
    /// More accounts mine than the lane holds, and this account did not draw a turn for
    /// the hour it is claiming.
    NoTurn,
}

/// The room used so far in one hour of the chain's time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneUse {
    /// Places taken in the general room.
    pub general: u32,
    /// Places taken in the newcomers' room.
    pub newcomers: u32,
}

/// What an hour's lot for turns is drawn from, fixed when the hour's first minute opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnBase {
    /// The last beacon to land before the hour began.
    pub beacon: Hash,
    /// How many accounts claimed in the last hour whose claims had closed by then.
    pub miners: u32,
}

/// Whether the lot for turns is in force under `base`: more accounts mined than the
/// general room holds.
pub fn lot_in_force(p: &LaneParams, base: &TurnBase) -> bool {
    base.miners > p.general
}

/// Whether `account` holds a turn to claim for `hour`.
///
/// Always, when no lot is in force. Otherwise its ticket is the first eight bytes of
/// `Draw::ticket(beacon, MINING_TURN, hour as u64 | account)` as a big-endian number, and
/// it holds a turn if `ticket / 2^64 < general / miners`.
pub fn has_turn(p: &LaneParams, base: &TurnBase, hour: u64, account: &Account) -> bool {
    if !lot_in_force(p, base) {
        return true;
    }
    let mut context = Vec::with_capacity(40);
    context.extend_from_slice(&hour.to_be_bytes());
    context.extend_from_slice(account);
    let ticket = Draw::ticket(&base.beacon, MINING_TURN, &context);
    let ticket = u64::from_be_bytes(ticket[..8].try_into().expect("eight bytes"));
    (ticket as u128) * (base.miners as u128) < (p.general as u128) << 64
}

/// Lets a claim into the lane or refuses it, and counts the room it takes.
///
/// `newcomer` is whether the account has never had a claim accepted; `base` is the turn
/// base of the hour being claimed for.
pub fn admit(
    p: &LaneParams,
    used: &mut LaneUse,
    base: &TurnBase,
    hour: u64,
    account: &Account,
    newcomer: bool,
) -> Result<Room, LaneRefusal> {
    if newcomer {
        if used.newcomers < p.newcomers {
            used.newcomers += 1;
            return Ok(Room::Newcomers);
        }
        if lot_in_force(p, base) || used.general >= p.general {
            return Err(LaneRefusal::Full);
        }
        used.general += 1;
        return Ok(Room::General);
    }
    if !has_turn(p, base, hour, account) {
        return Err(LaneRefusal::NoTurn);
    }
    if used.general >= p.general {
        return Err(LaneRefusal::Full);
    }
    used.general += 1;
    Ok(Room::General)
}

#[cfg(test)]
mod tests {
    use super::*;
    use draupnir_entropy::hash::tagged;
    use proptest::prelude::*;

    const P: LaneParams = LaneParams {
        general: 4,
        newcomers: 2,
    };

    fn quiet() -> TurnBase {
        TurnBase {
            beacon: [1; 32],
            miners: 3,
        }
    }

    fn account(i: u32) -> Account {
        tagged("test/account", &[&i.to_be_bytes()])
    }

    #[test]
    fn accounts_that_already_mine_cannot_take_the_newcomers_room() {
        let mut used = LaneUse::default();
        for i in 0..4 {
            assert_eq!(
                admit(&P, &mut used, &quiet(), 0, &account(i), false),
                Ok(Room::General)
            );
        }
        // The general room is full. A fifth veteran is refused, and a thousand more are.
        for i in 4..1004 {
            assert_eq!(
                admit(&P, &mut used, &quiet(), 0, &account(i), false),
                Err(LaneRefusal::Full)
            );
        }
        // Two newcomers still get in, and the third does not.
        assert_eq!(
            admit(&P, &mut used, &quiet(), 0, &account(2000), true),
            Ok(Room::Newcomers)
        );
        assert_eq!(
            admit(&P, &mut used, &quiet(), 0, &account(2001), true),
            Ok(Room::Newcomers)
        );
        assert_eq!(
            admit(&P, &mut used, &quiet(), 0, &account(2002), true),
            Err(LaneRefusal::Full)
        );
        assert_eq!(
            used,
            LaneUse {
                general: 4,
                newcomers: 2
            }
        );
    }

    #[test]
    fn a_newcomer_overflows_into_the_general_room_only_while_no_lot_is_in_force() {
        let mut used = LaneUse {
            general: 0,
            newcomers: 2,
        };
        assert_eq!(
            admit(&P, &mut used, &quiet(), 0, &account(1), true),
            Ok(Room::General)
        );
        let busy = TurnBase {
            beacon: [1; 32],
            miners: 400,
        };
        assert_eq!(
            admit(&P, &mut used, &busy, 0, &account(2), true),
            Err(LaneRefusal::Full)
        );
    }

    #[test]
    fn the_lot_gives_about_as_many_turns_as_there_are_places() {
        let p = LaneParams {
            general: 1_000,
            newcomers: 50,
        };
        let base = TurnBase {
            beacon: [7; 32],
            miners: 10_000,
        };
        assert!(lot_in_force(&p, &base));
        let turns = (0..10_000)
            .filter(|&i| has_turn(&p, &base, 5, &account(i)))
            .count();
        // 1,000 expected with a standard deviation of 30.
        assert!((850..1150).contains(&turns), "{turns}");
        // Another hour and another beacon deal other turns.
        let same_next_hour = (0..10_000)
            .filter(|&i| has_turn(&p, &base, 5, &account(i)) && has_turn(&p, &base, 6, &account(i)))
            .count();
        assert!((50..160).contains(&same_next_hour), "{same_next_hour}");
        // An account without a turn is refused whatever room is free.
        let unlucky = (0..10_000)
            .map(account)
            .find(|a| !has_turn(&p, &base, 5, a))
            .unwrap();
        assert_eq!(
            admit(&p, &mut LaneUse::default(), &base, 5, &unlucky, false),
            Err(LaneRefusal::NoTurn)
        );
    }

    proptest! {
        /// Whatever arrives in whatever order, the lane never takes more than its room,
        /// and veterans never take more than the general room.
        #[test]
        fn the_lane_never_takes_more_than_its_room(
            arrivals in prop::collection::vec((any::<bool>(), 0u32..5000), 0..200),
            general in 0u32..30, newcomers in 0u32..10, miners in 0u32..60,
        ) {
            let p = LaneParams { general, newcomers };
            let base = TurnBase { beacon: [3; 32], miners };
            let mut used = LaneUse::default();
            let mut veterans_in = 0;
            for (newcomer, id) in arrivals {
                if let Ok(room) = admit(&p, &mut used, &base, 1, &account(id), newcomer) {
                    prop_assert!(newcomer || room == Room::General);
                    veterans_in += (!newcomer) as u32;
                }
            }
            prop_assert!(used.general <= general && used.newcomers <= newcomers);
            prop_assert!(veterans_in <= general);
        }

        /// With no lot in force every account holds a turn.
        #[test]
        fn everyone_has_a_turn_while_the_lane_has_room(id: u32, hour: u64, miners in 0u32..=100) {
            let p = LaneParams { general: 100, newcomers: 5 };
            let base = TurnBase { beacon: [0; 32], miners };
            prop_assert!(has_turn(&p, &base, hour, &account(id)));
        }
    }
}
