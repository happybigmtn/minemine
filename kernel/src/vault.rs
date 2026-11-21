//! Shared bankruptcy-remote house vault primitives (`docs/build/BANKRUPTCY-REMOTE.md`; D-305).
//!
//! Both the EDGE casino house (`house.rs`) and the NDF/TRADE house (`forward.rs`) use this module
//! to enforce the six Papertrade-style bankruptcy-remote guarantees:
//!
//! 1. **Segregated backing:** the vault holds only its own ring-fenced MINE; it never borrows and
//!    never touches any other account, house, treasury, team, investor, or liquidity pool.
//! 2. **Player's own money first:** locked stake or margin always returns immediately and in full
//!    up to `returned.min(stake)`; only profit above principal is subject to vault backing.
//! 3. **Liabilities never exceed assets:** profit the backing cannot pay immediately is recorded
//!    in a strict FIFO claims queue (`Map<u64, Queued>`), and every unit of future income (player
//!    losses, fees, voluntary funding) drains the queue oldest-first before growing free backing
//!    (`queue_debt > 0 => backing == 0` at every block boundary).
//! 4. **Exposure caps:** worst-case payouts are checked against capacity and reserved up front.
//! 5. **Income waterfall:** holders, LPs, and sweeps receive nothing while `queue_debt > 0`.
//! 6. **Irreversible wind-down:** `Active -> WindingDown -> Retired`. Retirement is allowed even
//!    with unpaid queued claims; no reset can erase a queued claim, and late funding still drains
//!    the queue in strict FIFO order.

use crate::effect::Refusal;
use crate::num::{add, part, sub, Amount};
use crate::state::Queued;
use crate::store::Map;
use crate::types::AccountId;

/// Lifecycle state of a bankruptcy-remote house vault.
///
/// Transitions are strictly monotonic and irreversible:
/// `Active -> WindingDown -> Retired`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum VaultStatus {
    /// Accepting new risk (bets, trades, obligations) and settling existing ones normally.
    #[default]
    Active,
    /// No new risk accepted; existing open positions still settle, stakes/margins return in full,
    /// and income drains queued claims in strict FIFO order.
    WindingDown,
    /// Terminal retired state. Open claims remain permanently recorded and payable in strict FIFO
    /// order if any backing arrives; no reset can erase a queued claim.
    Retired,
}

impl VaultStatus {
    /// Canonical single-byte wire tag (`0 = Active`, `1 = WindingDown`, `2 = Retired`).
    pub const fn as_u8(self) -> u8 {
        match self {
            VaultStatus::Active => 0,
            VaultStatus::WindingDown => 1,
            VaultStatus::Retired => 2,
        }
    }

    /// Reconstructs a status from its canonical single-byte tag.
    pub const fn from_u8(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(VaultStatus::Active),
            1 => Some(VaultStatus::WindingDown),
            2 => Some(VaultStatus::Retired),
            _ => None,
        }
    }

    /// Canonical lowercase name for JSON views and indexers.
    pub const fn as_str(self) -> &'static str {
        match self {
            VaultStatus::Active => "active",
            VaultStatus::WindingDown => "winding_down",
            VaultStatus::Retired => "retired",
        }
    }

    /// Whether the vault accepts new exposure.
    pub const fn is_active(self) -> bool {
        matches!(self, VaultStatus::Active)
    }
}

/// Core state of a ring-fenced, bankruptcy-remote house vault.
///
/// Conservation identity (when all backing lives inside the vault):
/// `backing + paid + distributed == allocation + income`, and `queue_debt > 0 => backing == 0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vault {
    /// Genesis allocation plus any voluntary external funding.
    pub allocation: Amount,
    /// Free liquid MINE available to pay winners (always `0` while `queue_debt > 0`).
    pub backing: Amount,
    /// Cumulative income credited to the vault (player losses, trading fees).
    pub income: Amount,
    /// Cumulative profit paid to winners (immediately or via the FIFO queue).
    pub paid: Amount,
    /// Cumulative MINE distributed to holders/LPs or swept after the queue was clear.
    pub distributed: Amount,
    /// Worst-case profit exposure reserved up front against open obligations/books.
    pub reserved: Amount,
    /// Total unpaid profit waiting in the public FIFO claims queue (liability, not cash).
    pub queue_debt: Amount,
    /// Oldest live FIFO queue entry number.
    pub queue_head: u64,
    /// Next FIFO queue entry number to assign (one past the last entry).
    pub queue_tail: u64,
    /// Irreversible lifecycle status.
    pub status: VaultStatus,
}

/// Exact breakdown returned by [`Vault::settle_stake_first`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settlement {
    /// Principal returned immediately from the player's own locked stake/margin (`returned.min(stake)`).
    pub stake_returned: Amount,
    /// Profit paid immediately out of free vault backing.
    pub profit_paid: Amount,
    /// Profit shortfall appended to the FIFO claims queue.
    pub profit_queued: Amount,
    /// Forfeited stake credited to vault income (`stake.saturating_sub(returned)`).
    pub house_won: Amount,
    /// Total MINE drained from `house_won` into older FIFO queue entries during this settlement.
    pub queue_drained: Amount,
}

/// Read-only bankruptcy-remote telemetry shared across gateways, dashboards, and the indexer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaultSnapshot {
    /// Free liquid backing MINE held by the vault.
    pub backing: Amount,
    /// Worst-case exposure currently reserved against open risk.
    pub reserved: Amount,
    /// Number of live entries waiting in the FIFO claims queue.
    pub queue_len: u64,
    /// Total unpaid MINE owed across all queued claims.
    pub queue_debt: Amount,
    /// Oldest waiting claim (entry number and record), if the queue is non-empty.
    pub next_to_pay: Option<(u64, Queued)>,
    /// Current lifecycle status.
    pub status: VaultStatus,
}

impl Vault {
    /// Constructs a new active vault funded with `allocation`.
    pub const fn new(allocation: Amount) -> Self {
        Self {
            allocation,
            backing: allocation,
            income: 0,
            paid: 0,
            distributed: 0,
            reserved: 0,
            queue_debt: 0,
            queue_head: 0,
            queue_tail: 0,
            status: VaultStatus::Active,
        }
    }

    /// Net equity: free backing less queued liabilities, floored at zero.
    pub const fn equity(&self) -> Amount {
        self.backing.saturating_sub(self.queue_debt)
    }

    /// Risk capacity `K = max(k_min, equity)` used to size exposure caps.
    pub fn capacity(&self, k_min: Amount) -> Amount {
        self.equity().max(k_min)
    }

    /// Number of waiting claims in `[queue_head, queue_tail)`.
    pub const fn queue_len(&self) -> u64 {
        self.queue_tail.saturating_sub(self.queue_head)
    }

    /// Whether new risk may be admitted (`Active` only).
    pub const fn may_admit(&self) -> bool {
        self.status.is_active()
    }

    /// Income waterfall gate: holders/LPs/sweeps may earn ONLY after the FIFO queue is clear.
    pub const fn may_distribute(&self) -> bool {
        self.queue_debt == 0
    }

    /// Checks per-item and aggregate exposure caps against `capacity` before reserving `added`.
    ///
    /// A `bps` of `0` means no cap for that dimension; `bps` up to `10_000` caps at `part(capacity, bps)`.
    pub fn check_reserve(
        &self,
        capacity: Amount,
        added: Amount,
        item_bps: u32,
        open_bps: u32,
        refusal: Refusal,
    ) -> Result<(), Refusal> {
        if item_bps > 0 && added > part(capacity, item_bps) {
            return Err(refusal);
        }
        let next_reserved = self.reserved.checked_add(added).ok_or(refusal)?;
        if open_bps > 0 && next_reserved > part(capacity, open_bps) {
            return Err(refusal);
        }
        Ok(())
    }

    /// Reserves `worst` exposure up front.
    pub fn reserve(&mut self, worst: Amount) {
        self.reserved = add(self.reserved, worst);
    }

    /// Releases `worst` reserved exposure when an obligation settles or is refunded.
    pub fn release(&mut self, worst: Amount) {
        self.reserved = sub(self.reserved, worst);
    }

    /// Drains free backing into the FIFO claims queue, oldest entry first (partial head payments
    /// allowed), calling `on_pay(entry, account, amount)` for each payment made.
    ///
    /// Returns the total MINE paid to waiting claimants. Upon return, either `queue_debt == 0` or
    /// `backing == 0`.
    pub fn harvest(
        &mut self,
        queue: &mut Map<u64, Queued>,
        mut on_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Amount {
        let mut drained: Amount = 0;
        while self.queue_debt > 0 && self.backing > 0 {
            let entry = self.queue_head;
            let Some(mut q) = queue.get(&entry).copied() else {
                // Defensive guard: reachable only if state was corrupted outside the kernel.
                if self.queue_head < self.queue_tail {
                    self.queue_head += 1;
                    continue;
                }
                break;
            };
            let pay = q.owed.min(self.backing);
            self.backing = sub(self.backing, pay);
            self.paid = add(self.paid, pay);
            self.queue_debt = sub(self.queue_debt, pay);
            q.owed -= pay;
            drained = add(drained, pay);
            if q.owed == 0 {
                queue.remove(&entry);
                self.queue_head += 1;
            } else {
                queue.insert(entry, q);
            }
            on_pay(entry, q.account, pay);
        }
        drained
    }

    /// Credits house income (forfeited stakes, trading fees) to backing and immediately harvests
    /// queued claims FIFO before any free backing accumulates.
    pub fn credit_income(
        &mut self,
        amount: Amount,
        queue: &mut Map<u64, Queued>,
        on_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Amount {
        if amount == 0 {
            return 0;
        }
        self.income = add(self.income, amount);
        self.backing = add(self.backing, amount);
        self.harvest(queue, on_pay)
    }

    /// Credits voluntary external backing (`allocation += amount`, `backing += amount`) and
    /// immediately harvests queued claims FIFO. Works in `Active`, `WindingDown`, and `Retired`.
    pub fn fund(
        &mut self,
        amount: Amount,
        queue: &mut Map<u64, Queued>,
        on_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Amount {
        if amount == 0 {
            return 0;
        }
        self.allocation = add(self.allocation, amount);
        self.backing = add(self.backing, amount);
        self.harvest(queue, on_pay)
    }

    /// Settles winning `profit` above principal: paid from `backing` only when the queue is clear;
    /// any shortfall (or all of `profit` while claims wait) is appended to the FIFO queue.
    ///
    /// Returns `(paid_now, queued)`.
    pub fn settle_profit(
        &mut self,
        account: AccountId,
        origin: u64,
        profit: Amount,
        queue: &mut Map<u64, Queued>,
    ) -> (Amount, Amount) {
        if profit == 0 {
            return (0, 0);
        }
        let paid = if self.queue_debt == 0 {
            let p = profit.min(self.backing);
            self.backing = sub(self.backing, p);
            self.paid = add(self.paid, p);
            p
        } else {
            0
        };
        let queued = profit - paid;
        if queued > 0 {
            let entry = self.queue_tail;
            self.queue_tail += 1;
            self.queue_debt = add(self.queue_debt, queued);
            queue.insert(
                entry,
                Queued {
                    account,
                    owed: queued,
                    round: origin,
                },
            );
        }
        (paid, queued)
    }

    /// Canonical Papertrade-style settlement:
    /// 1. Player's own money first: `stake_returned = returned.min(stake)`.
    /// 2. If `returned < stake`, forfeited principal enters vault income and drains the FIFO queue.
    /// 3. If `returned > stake`, profit pays from backing only if the queue is clear, else queues FIFO.
    pub fn settle_stake_first(
        &mut self,
        account: AccountId,
        origin: u64,
        stake: Amount,
        returned: Amount,
        queue: &mut Map<u64, Queued>,
        on_queue_pay: impl FnMut(u64, AccountId, Amount),
    ) -> Settlement {
        let stake_returned = returned.min(stake);
        if returned < stake {
            let house_won = stake - returned;
            let queue_drained = self.credit_income(house_won, queue, on_queue_pay);
            Settlement {
                stake_returned,
                profit_paid: 0,
                profit_queued: 0,
                house_won,
                queue_drained,
            }
        } else {
            let profit = returned - stake;
            let (profit_paid, profit_queued) = self.settle_profit(account, origin, profit, queue);
            Settlement {
                stake_returned,
                profit_paid,
                profit_queued,
                house_won: 0,
                queue_drained: 0,
            }
        }
    }

    /// Moves `amount` from free backing to `distributed` ONLY when the FIFO queue is clear.
    ///
    /// Returns `true` if `amount` was committed, or `false` if blocked by queued claims or
    /// insufficient backing.
    pub fn distribute(&mut self, amount: Amount) -> bool {
        if amount == 0 || !self.may_distribute() || amount > self.backing {
            return false;
        }
        self.backing = sub(self.backing, amount);
        self.distributed = add(self.distributed, amount);
        true
    }

    /// Transitions `Active -> WindingDown`. Irreversible; preserves all open obligations and queued
    /// claims untouched.
    pub fn wind_down(&mut self, refusal: Refusal) -> Result<(), Refusal> {
        if self.status != VaultStatus::Active {
            return Err(refusal);
        }
        self.status = VaultStatus::WindingDown;
        Ok(())
    }

    /// Transitions `WindingDown -> Retired` once no open positions remain (`reserved == 0` and
    /// `no_open_items`). Allowed even while `queue_debt > 0`; queued claims are never erased.
    pub fn retire(&mut self, no_open_items: bool, refusal: Refusal) -> Result<(), Refusal> {
        if self.status != VaultStatus::WindingDown || !no_open_items || self.reserved != 0 {
            return Err(refusal);
        }
        self.status = VaultStatus::Retired;
        Ok(())
    }

    /// Exact vault conservation identity: `backing + paid + distributed == allocation + income`.
    pub fn conserved(&self) -> bool {
        add(add(self.backing, self.paid), self.distributed) == add(self.allocation, self.income)
    }

    /// Checks all FIFO queue and status invariants (usable both for standalone vaults and for
    /// vaults like the NDF maker whose backing also flows into and out of a collateral pot).
    pub fn check_queue_and_status(
        &self,
        queue: &Map<u64, Queued>,
        expected_reserved: Amount,
    ) -> Result<(), &'static str> {
        if self.queue_head > self.queue_tail {
            return Err("vault queue head passed tail");
        }
        let mut debt: Amount = 0;
        for (entry, q) in queue {
            if *entry < self.queue_head || *entry >= self.queue_tail || q.owed == 0 {
                return Err("a queue entry is out of its order or owed nothing");
            }
            debt = add(debt, q.owed);
        }
        if debt != self.queue_debt || (debt > 0 && self.backing > 0) {
            return Err("the queue's debt is not its entries', or cash waits beside it");
        }
        if self.reserved != expected_reserved {
            return Err("reserved exposure does not match open obligations");
        }
        if self.status == VaultStatus::Retired && self.reserved != 0 {
            return Err("a retired vault still holds open reserved exposure");
        }
        Ok(())
    }

    /// Full invariant check: conservation plus queue and lifecycle invariants.
    pub fn check_invariants(
        &self,
        queue: &Map<u64, Queued>,
        expected_reserved: Amount,
    ) -> Result<(), &'static str> {
        if !self.conserved() {
            return Err("vault backing moved outside conservation identity");
        }
        self.check_queue_and_status(queue, expected_reserved)
    }

    /// Produces a read-only telemetry snapshot for gateways, dashboards, and indexers.
    pub fn snapshot(&self, queue: &Map<u64, Queued>) -> VaultSnapshot {
        let next_to_pay = if self.queue_debt > 0 {
            queue
                .get(&self.queue_head)
                .copied()
                .map(|q| (self.queue_head, q))
        } else {
            None
        };
        VaultSnapshot {
            backing: self.backing,
            reserved: self.reserved,
            queue_len: self.queue_len(),
            queue_debt: self.queue_debt,
            next_to_pay,
            status: self.status,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: AccountId = AccountId([1; 32]);
    const BOB: AccountId = AccountId([2; 32]);

    #[test]
    fn stake_returns_first_and_unpaid_profit_queues_fifo() {
        let mut v = Vault::new(50);
        let mut q = Map::new();

        // Alice stakes 100 and wins 180 (profit 80): 100 stake returns immediately, 50 paid, 30 queued.
        let s1 = v.settle_stake_first(ALICE, 1, 100, 180, &mut q, |_, _, _| {});
        assert_eq!(s1.stake_returned, 100);
        assert_eq!(s1.profit_paid, 50);
        assert_eq!(s1.profit_queued, 30);
        assert_eq!(v.backing, 0);
        assert_eq!(v.queue_debt, 30);
        assert!(!v.may_distribute());
        assert!(v.check_invariants(&q, 0).is_ok());

        // Bob stakes 20 and wins 45 (profit 25): queue non-empty, so whole 25 queues behind Alice.
        let s2 = v.settle_stake_first(BOB, 2, 20, 45, &mut q, |_, _, _| {});
        assert_eq!(s2.stake_returned, 20);
        assert_eq!(s2.profit_paid, 0);
        assert_eq!(s2.profit_queued, 25);
        assert_eq!(v.queue_len(), 2);
        assert_eq!(v.queue_debt, 55);

        // Income of 40 arrives: Alice gets 30 (cleared), Bob gets 10 (15 left), backing stays 0.
        let mut pays = Vec::new();
        let drained = v.credit_income(40, &mut q, |entry, who, amt| pays.push((entry, who, amt)));
        assert_eq!(drained, 40);
        assert_eq!(pays, vec![(0, ALICE, 30), (1, BOB, 10)]);
        assert_eq!(v.backing, 0);
        assert_eq!(v.queue_debt, 15);
        assert_eq!(v.queue_len(), 1);
        assert!(!v.distribute(1));
        assert!(v.check_invariants(&q, 0).is_ok());
    }

    #[test]
    fn wind_down_and_retire_preserve_unpaid_claims_and_drain_on_late_funding() {
        let mut v = Vault::new(10);
        let mut q = Map::new();
        let _ = v.settle_stake_first(ALICE, 7, 100, 140, &mut q, |_, _, _| {});
        assert_eq!(v.queue_debt, 30);

        v.wind_down(Refusal::HouseShut).unwrap();
        assert!(!v.may_admit());
        // Cannot wind down twice.
        assert!(v.wind_down(Refusal::HouseShut).is_err());

        // Can retire with open claims once no open obligations remain.
        v.retire(true, Refusal::HouseShut).unwrap();
        assert_eq!(v.status, VaultStatus::Retired);
        assert_eq!(v.queue_debt, 30);
        assert_eq!(v.snapshot(&q).next_to_pay.unwrap().1.account, ALICE);

        // Late funding drains the retired vault's queue FIFO.
        let mut paid = Vec::new();
        v.fund(50, &mut q, |e, a, amt| paid.push((e, a, amt)));
        assert_eq!(paid, vec![(0, ALICE, 30)]);
        assert_eq!(v.queue_debt, 0);
        assert_eq!(v.backing, 20);
        assert!(v.check_invariants(&q, 0).is_ok());
    }
}
