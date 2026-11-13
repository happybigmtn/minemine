//! A validator's mempool: what it holds to put in blocks, and the rules that keep it from
//! being filled with transactions that cost their sender nothing.
//!
//! The chain has no fee. A transaction's price is its nonce and its account's allowance, which
//! the kernel takes when it carries one out or refuses it by its own rule. A transaction the
//! kernel refuses *before* that (no account, not an owner, a wrong nonce, an allowance already
//! spent) spends nothing, so nothing in the state stops it being carried again. Three rules here
//! close that:
//!
//! 1. **Nothing free is taken in** ([`Mempool::admit`]): a counted transaction is admitted only
//!    if, on the final state, it could be carried and would cost its sender something
//!    (`Chain::carriable`).
//! 2. **Nothing free is put in a block** ([`Mempool::pick`]): the same is asked of the state the
//!    block builds on.
//! 3. **Nothing is carried twice for free** ([`Mempool::carried`]): a counted transaction a final
//!    block carried is dropped if the state the block left would still refuse it for nothing.
//!    Never for its place in the block: a proposer cannot empty other validators' mempools by
//!    carrying honest transactions where they fail.
use crate::{
    exec::Chain,
    types::{Block, Call, Digest, Key, Lane, Tx, CHAIN_LANE},
};
use std::collections::{BTreeMap, BTreeSet};

/// Counted transactions of one queue the mempool holds at a time.
pub const MAX_MEMPOOL_PER_SIGNER: usize = 64;
/// Uncounted transactions of one signer the mempool holds at a time. They carry no nonce to
/// order or bound them, so this is their bound: a seat sends at most sixteen play calls a block.
pub const MAX_UNCOUNTED_PER_SIGNER: usize = 64;
/// Blocks an uncounted transaction stays in the mempool before it is dropped.
pub const UNCOUNTED_LIFE: u64 = 100;

/// Whether an uncounted transaction is taken into the mempool on `state`: it carries no nonce,
/// its signer holds fewer than the bound already, and a call that is not always in order (a
/// notice, a claim, an answer, a beacon) is one execution would carry out on that state, proofs
/// included (`Chain::admits`), so that nobody can fill those calls' lanes with transactions
/// execution will refuse.
pub fn admissible_uncounted(state: &Chain, tx: &Tx, held: usize) -> bool {
    tx.nonce == 0 && held < MAX_UNCOUNTED_PER_SIGNER && state.admits(&tx.signer, &tx.call).is_ok()
}

/// The queue a counted transaction waits in: its signer, the session key that signed if one
/// did, and whether its nonce is an account's or an operator's. A session key has a nonce of
/// its own, and so a queue of its own: nothing it sends takes room from the account's key.
/// An owner that signs by its proof has a queue of its own too, named by the account that
/// owner names by itself, though it counts on the account's nonce: so no owner of an account
/// can take another's place in a queue, and the strongest is picked first ([`Mempool::pick`]).
type Queue = (Key, Option<Key>, Option<Key>, bool);
/// A queue with how strong the owner that signed its transactions is among its account's.
type Ranked<'a> = (&'a Queue, &'a BTreeMap<u64, Tx>, (u8, usize));

fn queue_of(tx: &Tx) -> Queue {
    let account = matches!(
        tx.call,
        Call::Kernel(_) | Call::Enter { .. } | Call::AddOwner { .. }
    );
    (
        tx.signer,
        tx.session,
        tx.proved().map(|(_, home)| home.0),
        account,
    )
}

/// The transactions a validator holds.
#[derive(Default)]
pub struct Mempool {
    /// Counted transactions by queue, then by nonce.
    counted: BTreeMap<Queue, BTreeMap<u64, Tx>>,
    /// Uncounted transactions by id, with the finalized height they arrived at.
    uncounted: BTreeMap<Digest, (Tx, u64)>,
    /// The ids of transactions whose signature has been checked.
    pub verified: BTreeSet<Digest>,
}

impl Mempool {
    /// How many transactions are held.
    pub fn len(&self) -> usize {
        self.counted.values().map(BTreeMap::len).sum::<usize>() + self.uncounted.len()
    }

    /// Whether nothing is held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Take a transaction in, on the final state at `height`. False: it is not taken, and
    /// nothing was counted against anybody.
    pub fn admit(&mut self, tx: Tx, state: &Chain, height: u64) -> bool {
        let id = tx.id();
        let config = &state.config;
        if self.verified.contains(&id) || !tx.verify(&config.chain_id, &config.wallet) {
            return false;
        }
        // A session key the account does not have, or one that may not sign this, takes no room:
        // anybody can make a key and sign for an account that never authorised it. Nor does a
        // proof by an owner that is not the account's.
        if state.may_sign(&tx).is_err() {
            return false;
        }
        if tx.call.counted() {
            // Nor does anything the kernel would refuse without taking a nonce or an allowance
            // for it: anybody can make a key that has no account and sign for it.
            if tx.nonce < state.next_nonce(&tx.signer, tx.session.as_ref(), &tx.call)
                || state.carriable(&tx).is_err()
            {
                return false;
            }
            let queue = self.counted.entry(queue_of(&tx)).or_default();
            if queue.len() >= MAX_MEMPOOL_PER_SIGNER || queue.contains_key(&tx.nonce) {
                return false;
            }
            queue.insert(tx.nonce, tx);
        } else {
            let held = self
                .uncounted
                .values()
                .filter(|(held, _)| held.signer == tx.signer && held.session == tx.session)
                .count();
            if !admissible_uncounted(state, &tx, held) {
                return false;
            }
            self.uncounted.insert(id, (tx, height));
        }
        if self.verified.len() > 200_000 {
            self.verified.clear();
        }
        self.verified.insert(id);
        true
    }

    /// The transactions a block on `parent` would carry: each signer's counted ones in order from
    /// its next nonce, then the uncounted, each lane up to its space, and no more passkeys'
    /// signatures than a block may carry.
    pub fn pick(&self, parent: &Chain) -> Vec<Tx> {
        let params = parent.params();
        let (mut general, mut play, mut chain, mut mining, mut answers, mut passkeys) = (
            params.general_lane as usize,
            params.play_lane as usize,
            CHAIN_LANE,
            parent.config.node.claims_per_block as usize,
            parent.config.node.answers_per_block as usize,
            parent.config.node.passkeys_per_block as usize,
        );
        let mut room = |tx: &Tx| {
            let left = match tx.call.lane() {
                Lane::General => &mut general,
                Lane::Play => &mut play,
                Lane::Chain => &mut chain,
                Lane::Mining => &mut mining,
                Lane::Answers => &mut answers,
            };
            let checks = tx.passkey_checks();
            if *left == 0 || checks > passkeys {
                return false;
            }
            *left -= 1;
            passkeys -= checks;
            true
        };
        let mut txs = Vec::new();
        // The owners of one account count on one nonce, each from a queue of its own. The
        // strongest owner's queue is taken first and the next goes on from where it stopped, so
        // that no owner's transactions can keep a stronger owner's out of a block.
        let mut queues: Vec<Ranked<'_>> = self
            .counted
            .iter()
            .filter_map(|(key, queue)| {
                let first = queue.values().next()?;
                Some((key, queue, parent.owner_rank(first)))
            })
            .collect();
        queues.sort_by_key(|((signer, session, _, account), _, rank)| {
            (*signer, *session, *account, *rank)
        });
        let mut reached: BTreeMap<Key, u64> = BTreeMap::new();
        for ((signer, session, _, account), queue, _) in queues {
            let Some(first) = queue.values().next() else {
                continue;
            };
            let shared = session.is_none() && *account;
            let mut nonce = parent.next_nonce(signer, session.as_ref(), &first.call);
            if shared {
                nonce = nonce.max(reached.get(signer).copied().unwrap_or(0));
            }
            while let Some(tx) = queue.get(&nonce) {
                // What the kernel would refuse for nothing on this state takes no place.
                if parent.carriable(tx).is_err() || !room(tx) {
                    break;
                }
                txs.push(tx.clone());
                nonce += 1;
            }
            if shared {
                reached.insert(*signer, nonce);
            }
        }
        // A seat's actions carry a sequence number the table layer wants rising, so they go in
        // that order; everything else that is uncounted is in no order.
        let mut uncounted: Vec<&Tx> = self.uncounted.values().map(|(tx, _)| tx).collect();
        uncounted.sort_by_key(|tx| match &tx.call {
            Call::Play(mine_table::PlayCall::Act { seq, .. }) => (tx.signer, *seq),
            _ => (tx.signer, 0),
        });
        for tx in uncounted {
            // A call that is not always in order is picked only if it is in order on the state
            // the block builds on: execution would refuse it, and it would have taken a place
            // in its lane from one that counts.
            if parent.sendable(&tx.signer, &tx.call).is_ok()
                && parent.may_sign(tx).is_ok()
                && room(tx)
            {
                txs.push(tx.clone());
            }
        }
        txs
    }

    /// A block is final, and `after` is the state it left. Its uncounted transactions go. So
    /// does a counted transaction it carried that the state it left would still refuse for
    /// nothing, for a reason that is its sender's own and would recur in any block: no account,
    /// not an owner, a key the account does not have or that has expired, an allowance spent, a
    /// bare or expired call ([`Chain::may_sign`], [`Chain::carriable`]). If it stayed it would
    /// be offered again, block after block, for nothing.
    ///
    /// Nothing is dropped for where a proposer put it. A transaction whose nonce is still to
    /// come stays, whatever became of it in the block: a proposer that leaves out or misorders
    /// an account's earlier transaction, or fills a lane, has made the kernel refuse an honest
    /// one, and must not thereby remove it from every other validator's mempool.
    pub fn carried(&mut self, block: &Block, after: &Chain) {
        for tx in &block.txs {
            if !tx.call.counted() {
                self.uncounted.remove(&tx.id());
                continue;
            }
            // Carried out, or refused past its nonce: `prune` takes it.
            if after.next_nonce(&tx.signer, tx.session.as_ref(), &tx.call) > tx.nonce {
                continue;
            }
            if after.may_sign(tx).is_ok() && after.carriable(tx).is_ok() {
                continue;
            }
            let key = queue_of(tx);
            if let Some(queue) = self.counted.get_mut(&key) {
                if queue
                    .get(&tx.nonce)
                    .is_some_and(|held| held.id() == tx.id())
                {
                    queue.remove(&tx.nonce);
                }
                if queue.is_empty() {
                    self.counted.remove(&key);
                }
            }
        }
    }

    /// Drop what the final state at `height` has passed: counted transactions under their
    /// signer's next nonce, and uncounted ones that have waited their life.
    pub fn prune(&mut self, state: &Chain, height: u64) {
        self.counted.retain(|(signer, session, _, _), queue| {
            let next = queue
                .values()
                .next()
                .map(|tx| state.next_nonce(signer, session.as_ref(), &tx.call));
            if let Some(next) = next {
                queue.retain(|nonce, _| *nonce >= next);
            }
            !queue.is_empty()
        });
        self.uncounted
            .retain(|_, (_, at)| *at + UNCOUNTED_LIFE > height);
    }
}
