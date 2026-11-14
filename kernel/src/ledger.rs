//! The few ways a balance changes. Every rule moves money through these, so the supply invariant
//! has one place to look.

use crate::effect::Refusal;
use crate::num::{add, sub, Amount};
use crate::state::{Account, State};
use crate::types::{AccountId, RuleAccount};

impl State {
    /// The account for a key, made empty if the key has none yet.
    pub(crate) fn account(&mut self, id: AccountId) -> &mut Account {
        let day = self.day;
        if !self.accounts.contains_key(&id) {
            self.born.insert((day, id));
            self.accounts.insert(
                id,
                Account {
                    born_day: day,
                    ..Account::default()
                },
            );
        }
        match self.accounts.get_mut(&id) {
            Some(account) => account,
            None => unreachable!("the account was just made"),
        }
    }

    /// Adds ordinary MINE to an account.
    pub(crate) fn credit(&mut self, id: AccountId, amount: Amount) {
        let epoch = self.epoch;
        self.account(id).receive(epoch, amount);
    }

    /// Takes ordinary MINE from an account, or refuses if it holds less.
    pub(crate) fn debit(&mut self, id: AccountId, amount: Amount) -> Result<(), Refusal> {
        match self.accounts.get_mut(&id) {
            Some(account) if account.mine >= amount => {
                account.mine -= amount;
                Ok(())
            }
            Some(_) => Err(Refusal::Insufficient),
            None => Err(Refusal::NoAccount),
        }
    }

    /// Adds mined MINE that is bound until it has been through a public table. A debt for a voided
    /// hour is paid from it first, and what pays the debt is destroyed: it stands for the MINE
    /// that got away (decision 68, "taken back from the account's bound MINE").
    pub(crate) fn credit_mined(&mut self, id: AccountId, amount: Amount) {
        if amount == 0 {
            return;
        }
        let account = self.account(id);
        let paid = amount.min(account.debt);
        account.debt -= paid;
        account.mined = add(account.mined, amount - paid);
        self.supply.owed = sub(self.supply.owed, paid);
    }

    /// Takes what an account owes for a voided hour from the bound mined MINE it holds.
    pub(crate) fn collect_debt(&mut self, id: AccountId) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        let from_fresh = account.debt.min(account.fresh);
        account.fresh -= from_fresh;
        account.debt -= from_fresh;
        let from_mined = account.debt.min(account.mined);
        account.mined -= from_mined;
        account.debt -= from_mined;
        self.supply.owed = sub(self.supply.owed, from_fresh + from_mined);
    }

    /// Takes MINE from an account for a stake: checked mined MINE first, and ordinary MINE for
    /// the rest. Never unchecked MINE (`fresh`): a void takes back what landed and never reaches a
    /// stake (decision 75), so unchecked MINE staked would be a debt a throwaway key never pays.
    /// Mined MINE is staked once its hour's check has passed. Returns the part that was mined.
    pub(crate) fn take_for_stake(
        &mut self,
        id: AccountId,
        amount: Amount,
    ) -> Result<Amount, Refusal> {
        let account = self.accounts.get_mut(&id).ok_or(Refusal::NoAccount)?;
        let mined = account.mined.min(amount);
        let ordinary = amount - mined;
        if account.mine < ordinary {
            return Err(Refusal::Insufficient);
        }
        account.mined -= mined;
        account.mine -= ordinary;
        Ok(mined)
    }

    /// Adds Embers to an account.
    pub(crate) fn credit_embers(&mut self, id: AccountId, amount: Amount) {
        let account = self.account(id);
        account.embers = add(account.embers, amount);
    }

    /// Takes Embers from an account, or refuses if it holds fewer.
    pub(crate) fn debit_embers(&mut self, id: AccountId, amount: Amount) -> Result<(), Refusal> {
        match self.accounts.get_mut(&id) {
            Some(account) if account.embers >= amount => {
                account.embers -= amount;
                Ok(())
            }
            Some(_) => Err(Refusal::Insufficient),
            None => Err(Refusal::NoAccount),
        }
    }

    /// Adds MINE to a rule-bound account.
    pub(crate) fn rule_add(&mut self, account: RuleAccount, amount: Amount) {
        let i = account.index();
        self.rule[i] = add(self.rule[i], amount);
    }

    /// Takes MINE from a rule-bound account. The caller has checked it holds enough.
    pub(crate) fn rule_sub(&mut self, account: RuleAccount, amount: Amount) {
        let i = account.index();
        self.rule[i] = sub(self.rule[i], amount);
    }

    /// Destroys MINE that the caller has already taken out of wherever it was.
    pub(crate) fn burn(&mut self, amount: Amount) {
        self.supply.burned = add(self.supply.burned, amount);
    }

    /// Whether no Ember can move: the last batch has run, or the chain never had any (decision
    /// 97). Every path that would create or move an Ember asks this first.
    pub(crate) fn ember_ended(&self) -> bool {
        self.ending.done || self.supply.embers == 0
    }

    /// Whether an account earns and holds no Embers.
    pub(crate) fn is_barred(&self, id: &AccountId) -> bool {
        self.barred.contains(id)
    }
}
