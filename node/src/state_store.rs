//! Engine-independent [`StateStore`] trait and Copy-on-Write [`CowTreeStore`] over [`Tree`].
//!
//! At genesis (D-505), consensus state runs behind [`StateStore`] using [`CowTreeStore`], which
//! avoids full deep copies during speculative verification and keeps the QMDB upgrade path
//! (`commonware-storage 2026.11.0+`) behind a clean trait boundary.
use crate::tree::{Proof, Tree};
use mine_core::Hash;
use std::collections::BTreeMap;

/// Hard per-block cap on state leaf mutations (`STATE-BUDGET.md` §5.1).
pub const MAX_BLOCK_STATE_OPS: usize = 4_096;

/// Hard single-leaf byte ceiling for non-ART-chunk consensus leaves (`STATE-BUDGET.md` §5.1).
/// ART script/dependency chunks (`ka\x05`, `ka\x07`) are retained in consensus state per D-505b
/// and bounded to `32 KiB` per chunk by `chain/kernel/src/art.rs`.
pub const MAX_LEAF_BYTES: usize = 32 * 1024;

/// A single batched write operation against a [`StateStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteOp {
    /// Insert or replace `key` with `value`.
    Put(Vec<u8>, Vec<u8>),
    /// Delete `key`.
    Delete(Vec<u8>),
}

/// Errors returned by [`StateStore::apply_batch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// Batch exceeded [`MAX_BLOCK_STATE_OPS`].
    TooManyOps {
        /// Number of write operations in the batch.
        count: usize,
        /// Maximum allowed operations per block.
        max: usize,
    },
    /// A leaf value exceeded [`MAX_LEAF_BYTES`].
    LeafTooLarge {
        /// Leading bytes of the offending key.
        key_prefix: Vec<u8>,
        /// Encoded leaf byte length.
        len: usize,
        /// Maximum allowed leaf byte length.
        max: usize,
    },
}

/// Storage-engine-independent interface for consensus state commitment and proofs.
pub trait StateStore {
    /// Current number of live leaves.
    fn len(&self) -> u64;

    /// Whether the store holds no live leaves.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Apply a batch of leaf writes/deletes and return the resulting state root.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if the batch breaches per-block op or leaf-size budgets.
    fn apply_batch(&mut self, ops: &[WriteOp]) -> Result<Hash, StoreError>;

    /// Compute and return the current state root.
    fn root(&mut self) -> Hash;

    /// Generate an inclusion or non-inclusion proof for `key` against the latest root.
    fn prove(&self, key: &[u8]) -> Proof;
}

/// Copy-on-Write wrapper over [`Tree`] with cheap speculative cloning and explicit undo/overlay
/// semantics.
///
/// Cloning [`CowTreeStore`] shares every untouched 65,536-bucket `Arc` in [`Tree`] and only
/// materializes modified buckets on write. An optional write overlay lets callers stage speculative
/// mutations and either [`CowTreeStore::commit_overlay`] or [`CowTreeStore::discard_overlay`] in
/// `O(changed_keys)`.
#[derive(Clone, Default)]
pub struct CowTreeStore {
    tree: Tree,
    overlay: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    enforce_budgets: bool,
}

impl CowTreeStore {
    /// Create an empty COW tree store with default budget enforcement enabled.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tree: Tree::new(),
            overlay: BTreeMap::new(),
            enforce_budgets: true,
        }
    }

    /// Wrap an existing [`Tree`] in a COW store.
    #[must_use]
    pub fn from_tree(tree: Tree) -> Self {
        Self {
            tree,
            overlay: BTreeMap::new(),
            enforce_budgets: true,
        }
    }

    /// Borrow the underlying [`Tree`].
    #[must_use]
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// Mutably borrow the underlying [`Tree`] (flushes any staged overlay first).
    pub fn tree_mut(&mut self) -> &mut Tree {
        self.commit_overlay();
        &mut self.tree
    }

    /// Stage a leaf write or deletion into the copy-on-write overlay without touching the base tree.
    pub fn stage(&mut self, key: Vec<u8>, value: Option<Vec<u8>>) {
        self.overlay.insert(key, value);
    }

    /// Number of staged keys currently in the overlay.
    #[must_use]
    pub fn staged_len(&self) -> usize {
        self.overlay.len()
    }

    /// Discard all staged overlay writes in `O(1)` without affecting the committed base tree.
    pub fn discard_overlay(&mut self) {
        self.overlay.clear();
    }

    /// Flush all staged overlay mutations into the underlying COW [`Tree`].
    pub fn commit_overlay(&mut self) {
        let pending = std::mem::take(&mut self.overlay);
        for (key, value) in pending {
            self.tree.set(&key, value.as_deref());
        }
    }

    /// Compute the speculative root that would result from committing the current overlay,
    /// without mutating the base [`Tree`].
    #[must_use]
    pub fn speculative_root(&self) -> Hash {
        let mut forked = self.tree.clone();
        for (key, value) in &self.overlay {
            forked.set(key, value.as_deref());
        }
        forked.root()
    }

    /// Validate a write batch against the configured per-block state budgets.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if `ops.len() > MAX_BLOCK_STATE_OPS` or any value exceeds
    /// [`MAX_LEAF_BYTES`].
    pub fn check_batch_budget(&self, ops: &[WriteOp]) -> Result<(), StoreError> {
        if !self.enforce_budgets {
            return Ok(());
        }
        if ops.len() > MAX_BLOCK_STATE_OPS {
            return Err(StoreError::TooManyOps {
                count: ops.len(),
                max: MAX_BLOCK_STATE_OPS,
            });
        }
        for op in ops {
            if let WriteOp::Put(k, v) = op {
                if v.len() > MAX_LEAF_BYTES {
                    return Err(StoreError::LeafTooLarge {
                        key_prefix: k.iter().take(4).copied().collect(),
                        len: v.len(),
                        max: MAX_LEAF_BYTES,
                    });
                }
            }
        }
        Ok(())
    }
}

impl StateStore for CowTreeStore {
    fn len(&self) -> u64 {
        self.tree.len()
    }

    fn apply_batch(&mut self, ops: &[WriteOp]) -> Result<Hash, StoreError> {
        self.check_batch_budget(ops)?;
        self.commit_overlay();
        for op in ops {
            match op {
                WriteOp::Put(k, v) => self.tree.set(k, Some(v)),
                WriteOp::Delete(k) => self.tree.set(k, None),
            }
        }
        Ok(self.tree.root())
    }

    fn root(&mut self) -> Hash {
        self.commit_overlay();
        self.tree.root()
    }

    fn prove(&self, key: &[u8]) -> Proof {
        debug_assert!(
            self.overlay.is_empty(),
            "prove called with uncommitted COW overlay"
        );
        self.tree.prove(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cow_overlay_speculates_rolls_back_and_commits_cleanly() {
        let mut store = CowTreeStore::new();
        let base_root = store
            .apply_batch(&[
                WriteOp::Put(b"ka01".to_vec(), b"alice".to_vec()),
                WriteOp::Put(b"ka02".to_vec(), b"bob".to_vec()),
            ])
            .expect("base batch succeeds");

        store.stage(b"ka01".to_vec(), Some(b"alice_v2".to_vec()));
        store.stage(b"ka03".to_vec(), Some(b"carol".to_vec()));
        let spec_root = store.speculative_root();
        assert_ne!(spec_root, base_root);

        // Discard leaves base store untouched.
        store.discard_overlay();
        assert_eq!(store.root(), base_root);
        assert_eq!(store.len(), 2);

        // Re-stage and commit reaches the exact speculative root.
        store.stage(b"ka01".to_vec(), Some(b"alice_v2".to_vec()));
        store.stage(b"ka03".to_vec(), Some(b"carol".to_vec()));
        store.commit_overlay();
        assert_eq!(store.root(), spec_root);
        assert_eq!(store.len(), 3);
        let proof = store.prove(b"ka03");
        assert_eq!(proof.verify(&spec_root, b"ka03", Some(b"carol")), Ok(()));
    }

    #[test]
    fn state_store_enforces_op_and_leaf_budgets() {
        let mut store = CowTreeStore::new();
        let big = vec![WriteOp::Put(b"k".to_vec(), vec![0u8; MAX_LEAF_BYTES + 1])];
        assert!(matches!(
            store.apply_batch(&big),
            Err(StoreError::LeafTooLarge { .. })
        ));

        let too_many: Vec<WriteOp> = (0..=MAX_BLOCK_STATE_OPS)
            .map(|i| WriteOp::Put((i as u32).to_be_bytes().to_vec(), vec![1]))
            .collect();
        assert!(matches!(
            store.apply_batch(&too_many),
            Err(StoreError::TooManyOps { .. })
        ));
    }
}
