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
                    credits_day: day,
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

    /// Takes ordinary MINE from an account, or refuses if it holds less. Mined MINE is ordinary,
    /// so this spends it wherever ordinary MINE is spent: the casino, Trade, a transfer, a stake,
    /// a buy-in (decision 150). The checked part of the balance goes first; of the unchecked part
    /// (`Account::fresh`), only as much as the account may have in play unchecked, which is what
    /// it has had checked less what it already has out (decision 75). That bound is what keeps a
    /// key that claims an hour it did not work from spending more than it ever earned honestly
    /// before its check voids the hour.
    pub(crate) fn debit(&mut self, id: AccountId, amount: Amount) -> Result<(), Refusal> {
        if self.custody.contains_key(&id) {
            return Err(Refusal::NotAllowed);
        }
        self.debit_custody(id, amount)
    }

    pub(crate) fn debit_custody(&mut self, id: AccountId, amount: Amount) -> Result<(), Refusal> {
        let account = self.accounts.get_mut(&id).ok_or(Refusal::NoAccount)?;
        debit_account(account, amount)
    }

    /// Adds mined MINE whose hour's check has passed without having landed first (an account
    /// that had not passed a check, decision 71): ordinary MINE, after the debt of a voided hour,
    /// and what pays the debt is destroyed: it stands for the MINE that got away (decision 68).
    /// Returns what was credited after paying debt.
    pub(crate) fn credit_mined(&mut self, id: AccountId, amount: Amount) -> Amount {
        if amount == 0 {
            return 0;
        }
        let epoch = self.epoch;
        let paid = {
            let account = self.account(id);
            let paid = amount.min(account.debt);
            account.debt -= paid;
            account.receive(epoch, amount - paid);
            paid
        };
        self.supply.owed = sub(self.supply.owed, paid);
        amount - paid
    }

    /// Adds ordinary MINE paid as winnings — a table's split, a casino book's return, a
    /// jackpot or a queued winner's pay: the account's debt for a voided hour is paid first,
    /// the paid part retired against `supply.owed` as in `credit_mined`, and the rest
    /// credited. Returns what was credited.
    pub(crate) fn credit_winnings(&mut self, id: AccountId, amount: Amount) -> Amount {
        if amount == 0 {
            return 0;
        }
        let epoch = self.epoch;
        let paid = {
            let account = self.account(id);
            let paid = amount.min(account.debt);
            account.debt -= paid;
            account.receive(epoch, amount - paid);
            paid
        };
        self.supply.owed = sub(self.supply.owed, paid);
        amount - paid
    }

    /// Takes what an account owes for a voided hour from the MINE it holds, its unchecked part
    /// first. What pays the debt is destroyed, as in `credit_mined`.
    pub(crate) fn collect_debt(&mut self, id: AccountId) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        let paid = account.debt.min(account.mine);
        account.fresh -= paid.min(account.fresh);
        account.mine -= paid;
        account.debt -= paid;
        self.supply.owed = sub(self.supply.owed, paid);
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
        self.barred.contains(id) || self.custody.contains_key(id)
    }
}

/// Debits `amount` ordinary MINE from `account`, moving up to `spendable_unchecked` from `fresh`
/// into `in_play` and refusing `Insufficient` without mutation if `account` cannot spend `amount`.
pub(crate) fn debit_account(account: &mut Account, amount: Amount) -> Result<(), Refusal> {
    let unchecked = spendable_unchecked(account, amount)?;
    account.fresh -= unchecked;
    account.in_play = add(account.in_play, unchecked);
    account.mine -= amount;
    Ok(())
}

/// How much of a debit of `amount` from `account` is unchecked MINE, or `Insufficient` if the
/// account cannot spend that much: more than it holds, or more of its unchecked MINE than it may
/// have in play (`Account::in_play`, decision 75).
pub(crate) fn spendable_unchecked(account: &Account, amount: Amount) -> Result<Amount, Refusal> {
    let checked = account.mine - account.fresh.min(account.mine);
    let unchecked = amount.saturating_sub(checked);
    let room = account.checked.saturating_sub(account.in_play);
    if account.mine < amount || unchecked > room {
        return Err(Refusal::Insufficient);
    }
    Ok(unchecked)
}
