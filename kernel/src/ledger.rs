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
        }
        self.accounts.entry(id).or_insert_with(|| Account {
            born_day: day,
            ..Account::default()
        })
    }

    /// Adds ordinary MINE to an account.
    pub(crate) fn credit(&mut self, id: AccountId, amount: Amount) {
        let account = self.account(id);
        account.mine = add(account.mine, amount);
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

    /// Whether an account earns and holds no Embers.
    pub(crate) fn is_barred(&self, id: &AccountId) -> bool {
        self.barred.contains(id)
    }
}
