//! The bot pool's band, and the rule that pays what the pool holds above it to players
//! (GDD 9.3, "The bot pool's band"; decisions 65 and 69).
//!
//! The owner settled three things: the pool has a target band as a share of MINE in existence;
//! under the floor, staking revenue goes first to refilling it; above the top, the excess reaches
//! players directly, not stakers by weight. The band's numbers and the rule that pays are
//! proposed and not yet chosen, so the rule is an interface, [`PayoutRule`], with the two
//! implementations the island model named: the faucet's rule, [`FaucetRule`], and repaying net
//! losers, [`NetLosers`]. `Params::pool_payout` picks one.

use crate::invariants::issued_mine;
use crate::num::{add, mul_div, part, Amount};
use crate::params::PoolPayout;
use crate::state::State;
use crate::types::AccountId;

/// The band as it stands: its floor and its top in MINE, each a share of MINE in existence
/// (decision 65: "measured against MINE in existence, not the final billion"). `None` when the
/// band is switched off.
pub fn band(s: &State) -> Option<(Amount, Amount)> {
    if s.params.pool_top_bps == 0 {
        return None;
    }
    let all = issued_mine(s);
    Some((
        part(all, s.params.pool_floor_bps),
        part(all, s.params.pool_top_bps),
    ))
}

/// The part of a day's staking revenue in MINE that the pool takes first (GDD 9.3, 9.6): all of
/// it under the floor, none at or over the top, and between them a part that falls on a straight
/// line from all at the floor to none at the top (the line is proposed). It never takes more
/// than brings the pool to its top: revenue taken from stakers refills the pool and is never
/// what the pool pays out as excess.
pub fn first_call(pool: Amount, floor: Amount, top: Amount, revenue: Amount) -> Amount {
    if pool >= top {
        return 0;
    }
    let wanted = if pool < floor {
        revenue
    } else {
        mul_div(revenue, top - pool, top - floor)
    };
    wanted.min(top - pool)
}

/// What one account is paid of the pool's excess.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Paid {
    /// The account.
    pub account: AccountId,
    /// How much.
    pub amount: Amount,
}

/// A rule that pays the bot pool's excess to players. It reads the state and decides; the kernel
/// moves the money, and checks that no more than the excess is paid.
pub trait PayoutRule {
    /// Divides `excess` among `players`, the accounts that finished a heat at a public table in
    /// the days being paid, with what each bought in for. What is not paid stays in the pool.
    fn divide(&self, s: &State, players: &[(AccountId, Amount)], excess: Amount) -> Vec<Paid>;

    /// Whether what is paid is a grant of bound MINE, playable only at the lowest tier.
    fn pays_bound(&self) -> bool;
}

/// The faucet's rule (GDD 9.3, proposed): the excess is divided equally, as a grant of bound
/// MINE, among the accounts that the faucet's check has passed and that played a heat that day.
/// The kernel knows the check passed by the first grant it let through.
///
/// What one owner of many accounts can draw: an equal part for each account it has got through
/// the faucet's check and plays one heat with. The check is the project's, off the chain; the
/// rule is exactly as strong as it (GDD 9.3: "It is the same trust the grants already rest on").
pub struct FaucetRule;

impl PayoutRule for FaucetRule {
    fn divide(&self, s: &State, players: &[(AccountId, Amount)], excess: Amount) -> Vec<Paid> {
        let passed: Vec<AccountId> = players
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| s.accounts.get(id).is_some_and(|a| a.granted) && !s.is_project_key(id))
            .collect();
        if passed.is_empty() {
            return Vec::new();
        }
        let each = excess / passed.len() as Amount;
        if each == 0 {
            return Vec::new();
        }
        passed
            .into_iter()
            .map(|account| Paid {
                account,
                amount: each,
            })
            .collect()
    }

    fn pays_bound(&self) -> bool {
        true
    }
}

/// Repaying net losers (GDD 9.3, the fallback): the excess is paid to accounts that have lost net
/// at public tables since they began, up to a part of the loss (two fifths), in ordinary MINE.
/// If the claims pass the excess, all are scaled down alike.
///
/// This lane's reading where the design is silent, the second after a security review. Only
/// accounts that played in the days being paid are looked at, so that the walk is of a day's
/// players and not of every account. And a loss is what the pool itself won from the account:
/// its share of what the house seats won at each table, less what it won from them. What one
/// account lost to another is no loss to repay, with or without a house seat at the table, so
/// the pool never repays an account more than two fifths of what it took from it.
pub struct NetLosers;

impl NetLosers {
    /// What an account may still be repaid.
    pub fn claim(s: &State, id: &AccountId) -> Amount {
        let Some(account) = s.accounts.get(id) else {
            return 0;
        };
        let lost = account.lost_to_pool.saturating_sub(account.won_from_pool);
        part(lost, s.params.net_loss_repaid_bps).saturating_sub(account.repaid)
    }
}

impl PayoutRule for NetLosers {
    fn divide(&self, s: &State, players: &[(AccountId, Amount)], excess: Amount) -> Vec<Paid> {
        let mut claims: Vec<Paid> = Vec::new();
        let mut claimed: Amount = 0;
        for (id, _) in players {
            if s.is_project_key(id) {
                continue;
            }
            // A claim is under all MINE, so the sum of a day's claims fits.
            let amount = NetLosers::claim(s, id).min(s.params.all_mine);
            if amount > 0 {
                claimed = add(claimed, amount);
                claims.push(Paid {
                    account: *id,
                    amount,
                });
            }
        }
        if claimed > excess {
            for claim in &mut claims {
                claim.amount = mul_div(claim.amount, excess, claimed);
            }
            claims.retain(|claim| claim.amount > 0);
        }
        claims
    }

    fn pays_bound(&self) -> bool {
        false
    }
}

/// The rule the parameters name.
pub fn rule(which: PoolPayout) -> &'static dyn PayoutRule {
    match which {
        PoolPayout::Faucet => &FaucetRule,
        PoolPayout::NetLosers => &NetLosers,
    }
}
