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
    types::{
        Block, Call, Digest, Key, Lane, Tx, CHAIN_LANE, DEFAULT_BLOCK_OVERHEAD, MAX_BLOCK_BYTES,
    },
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Counted transactions of one queue the mempool holds at a time.
pub const MAX_MEMPOOL_PER_SIGNER: usize = 64;
/// Uncounted transactions of one signer the mempool holds at a time. They carry no nonce to
/// order or bound them, so this is their bound: a seat sends at most sixteen play calls a block.
pub const MAX_UNCOUNTED_PER_SIGNER: usize = 64;
/// Global hard ceiling across all counted and uncounted transactions in the mempool (OOM guard).
pub const MAX_MEMPOOL_TOTAL: usize = 50_000;
/// Bounded ring size for recently verified transaction IDs (avoids periodic full-clear cliffs).
const MAX_VERIFIED_IDS: usize = 200_000;
/// Counted transactions of one account a proposer puts in one block: a turn's length **[H]**. It
/// is a proposer's own rule and not the chain's: a block with more is valid. With 2,000 places
/// in the general lane, 125 accounts can each have their sixteen in one block.
pub const PER_ACCOUNT_PER_BLOCK: usize = 16;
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
        Call::Kernel(_) | Call::Enter { .. } | Call::AddOwner { .. } | Call::HouseBet(_)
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
    /// O(1) index of uncounted tx counts by `(signer, session)` (eliminates O(N^2) scans).
    uncounted_by_signer: BTreeMap<(Key, Option<Key>), usize>,
    /// The ids of transactions whose signature has been checked.
    pub verified: BTreeSet<Digest>,
    /// Insertion order for bounded ring eviction of `verified`.
    verified_order: VecDeque<Digest>,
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
        if self.len() >= MAX_MEMPOOL_TOTAL
            || tx.encode().len() > MAX_BLOCK_BYTES.saturating_sub(DEFAULT_BLOCK_OVERHEAD)
        {
            return false;
        }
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
            let signer_key = (tx.signer, tx.session);
            let held = self
                .uncounted_by_signer
                .get(&signer_key)
                .copied()
                .unwrap_or(0);
            if !admissible_uncounted(state, &tx, held) {
                return false;
            }
            if self.uncounted.insert(id, (tx, height)).is_none() {
                *self.uncounted_by_signer.entry(signer_key).or_default() += 1;
            }
        }
        if self.verified.insert(id) {
            self.verified_order.push_back(id);
            while self.verified.len() > MAX_VERIFIED_IDS {
                if let Some(oldest) = self.verified_order.pop_front() {
                    self.verified.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        true
    }

    /// The transactions a block on `parent` would carry.
    ///
    /// **Counted transactions take turns.** Each account's are lined up in the order the
    /// kernel will take them (its strongest owner's queue first and the next owner's going on
    /// from where that stopped, since they count on one nonce; then each session key's, on
    /// its own), as far as the account's allowance for the hour goes and no further than
    /// [`PER_ACCOUNT_PER_BLOCK`]. Then one is taken from each account in turn, round after
    /// round, until a lane is full. The turn begins at an account drawn from the newest seed
    /// the state holds, which nobody chose, so no key is first by its bytes. An account's place
    /// in a block is therefore what any other's is, however many transactions it has waiting,
    /// and what it can have carried in an hour is its allowance, which it pays for in MINE at
    /// stake (`State::allowance_of`).
    ///
    /// Then the uncounted, each lane up to its space, and no more passkeys' signatures than a
    /// block may carry.
    /// The transactions a block on `parent` would carry, bounded by [`MAX_BLOCK_BYTES`] minus
    /// [`DEFAULT_BLOCK_OVERHEAD`]. Proposers that already hold the block's exact seed list should
    /// call [`Mempool::pick_within`] with `MAX_BLOCK_BYTES.saturating_sub(Block::header_encoded_len(&seeds))`.
    pub fn pick(&self, parent: &Chain) -> Vec<Tx> {
        self.pick_within(
            parent,
            MAX_BLOCK_BYTES.saturating_sub(DEFAULT_BLOCK_OVERHEAD),
        )
    }

    /// The transactions a block on `parent` would carry whose cumulative encoded length is at most
    /// `max_tx_bytes`.
    pub fn pick_within(&self, parent: &Chain, max_tx_bytes: usize) -> Vec<Tx> {
        let params = parent.params();
        let (
            mut general,
            mut play,
            mut chain,
            mut mining,
            mut answers,
            mut passkeys,
            mut poker_shuffles,
            mut bytes_left,
        ) = (
            params.general_lane as usize,
            params.play_lane as usize,
            CHAIN_LANE,
            parent.config.node.claims_per_block as usize,
            parent.config.node.answers_per_block as usize,
            parent.config.node.passkeys_per_block as usize,
            parent.config.node.poker_shuffles_per_block as usize,
            max_tx_bytes,
        );
        let mut room = |tx: &Tx| {
            let tx_bytes = tx.encode().len();
            let left = match tx.call.lane() {
                Lane::General => &mut general,
                Lane::Play => &mut play,
                Lane::Chain => &mut chain,
                Lane::Mining => &mut mining,
                Lane::Answers => &mut answers,
            };
            let checks = tx.passkey_checks();
            let shuffle = usize::from(tx.is_poker_shuffle());
            if *left == 0 || checks > passkeys || shuffle > poker_shuffles || tx_bytes > bytes_left
            {
                return false;
            }
            *left -= 1;
            passkeys -= checks;
            poker_shuffles -= shuffle;
            bytes_left -= tx_bytes;
            true
        };
        // Each account's queues, its owners' strongest first and then its session keys'.
        let mut queues: Vec<Ranked<'_>> = self
            .counted
            .iter()
            .filter_map(|(key, queue)| {
                let first = queue.values().next()?;
                Some((key, queue, parent.owner_rank(first)))
            })
            .collect();
        queues.sort_by_key(|((signer, session, _, account), _, rank)| {
            (*signer, *account, *session, *rank)
        });
        // Each account's line for this block.
        let mut lines: Vec<Vec<&Tx>> = Vec::new();
        let mut at: Option<(Key, bool)> = None;
        let mut reached = 0u64;
        let mut left = 0usize;
        for ((signer, session, _, account), queue, _) in queues {
            let Some(first) = queue.values().next() else {
                continue;
            };
            if at != Some((*signer, *account)) {
                at = Some((*signer, *account));
                reached = 0;
                // What is left of the account's allowance for the hour: one count for its
                // owners and its session keys together.
                left = parent.general_left(first);
                lines.push(Vec::new());
            }
            let line = lines.last_mut().expect("just pushed");
            let shared = session.is_none() && *account;
            let mut nonce = parent.next_nonce(signer, session.as_ref(), &first.call);
            if shared {
                nonce = nonce.max(reached);
            }
            while let Some(tx) = queue.get(&nonce) {
                let general = tx.call.lane() == Lane::General;
                // What the kernel would refuse for nothing on this state takes no place.
                if line.len() >= PER_ACCOUNT_PER_BLOCK
                    || (general && left == 0 && !parent.carriable_by_spare(tx))
                    || parent.carriable(tx).is_err()
                {
                    break;
                }
                left = left.saturating_sub(usize::from(general));
                line.push(tx);
                nonce += 1;
            }
            if shared {
                reached = nonce;
            }
        }
        lines.retain(|line| !line.is_empty());
        // Whose turn is first: drawn from the newest seed, which no proposer and no sender chose.
        let start = match (parent.seeds.values().next_back(), lines.len()) {
            (Some(seed), n) if n > 0 => {
                let mut word = [0u8; 8];
                word.copy_from_slice(&seed[..8]);
                (u64::from_be_bytes(word) % n as u64) as usize
            }
            _ => 0,
        };
        lines.rotate_left(start);
        let mut txs = Vec::new();
        let mut stopped = vec![false; lines.len()];
        for round in 0..PER_ACCOUNT_PER_BLOCK {
            for (line, stopped) in lines.iter().zip(stopped.iter_mut()) {
                let Some(tx) = line.get(round).filter(|_| !*stopped) else {
                    continue;
                };
                // An account's transactions go in order: one that has no room ends its turn.
                if room(tx) {
                    txs.push((*tx).clone());
                } else {
                    *stopped = true;
                }
            }
        }
        // A seat's actions carry a sequence number the table layer wants rising, so they go in
        // that order; everything else that is uncounted is in no order.
        let mut uncounted: Vec<&Tx> = self.uncounted.values().map(|(tx, _)| tx).collect();
        uncounted.sort_by_key(|tx| match &tx.call {
            Call::Play(mine_table::PlayCall::Act { seq, .. }) => (tx.signer, *seq),
            _ => (tx.signer, 0),
        });
        // One first check an account: anyone may send it, so copies under other signers would
        // each take a place in the answers' lane, and execution refuses all but one.
        let mut firsts = BTreeSet::new();
        for tx in uncounted {
            if let Call::First { account, .. } = &tx.call {
                if firsts.contains(account) {
                    continue;
                }
            }
            // A call that is not always in order is picked only if it is in order on the state
            // the block builds on: execution would refuse it, and it would have taken a place
            // in its lane from one that counts.
            if parent.sendable(&tx.signer, &tx.call).is_ok()
                && parent.may_sign(tx).is_ok()
                && room(tx)
            {
                if let Call::First { account, .. } = &tx.call {
                    firsts.insert(*account);
                }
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
                if let Some((removed, _)) = self.uncounted.remove(&tx.id()) {
                    let k = (removed.signer, removed.session);
                    if let Some(c) = self.uncounted_by_signer.get_mut(&k) {
                        *c = c.saturating_sub(1);
                        if *c == 0 {
                            self.uncounted_by_signer.remove(&k);
                        }
                    }
                }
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
        self.uncounted.retain(|_, (tx, at)| {
            let keep = *at + UNCOUNTED_LIFE > height;
            if !keep {
                let k = (tx.signer, tx.session);
                if let Some(c) = self.uncounted_by_signer.get_mut(&k) {
                    *c = c.saturating_sub(1);
                    if *c == 0 {
                        self.uncounted_by_signer.remove(&k);
                    }
                }
            }
            keep
        });
    }
}
