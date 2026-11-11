//! A binary hash tree with short proofs of membership.
//!
//! - A leaf is `tagged("draupnir/merkle/leaf/v1", [data])`.
//! - A node is `tagged("draupnir/merkle/node/v1", [left, right])`.
//! - A level with an odd number of nodes passes its last node up unchanged. Nothing is
//!   ever duplicated, so two different lists of leaves cannot share a top node by
//!   repeating one.
//! - The root is `tagged("draupnir/merkle/root/v1", [count as u64 big-endian, top])`, where
//!   the top of an empty tree is 32 zero bytes. Binding the count means a proof says where
//!   among how many leaves its leaf sits.

use crate::hash::{tagged, Hash};

/// The digest of one leaf's data.
pub fn leaf(data: &[u8]) -> Hash {
    tagged("draupnir/merkle/leaf/v1", &[data])
}

fn node(left: &Hash, right: &Hash) -> Hash {
    tagged("draupnir/merkle/node/v1", &[left, right])
}

fn seal(count: u64, top: &Hash) -> Hash {
    tagged("draupnir/merkle/root/v1", &[&count.to_be_bytes(), top])
}

fn level_up(level: &[Hash]) -> Vec<Hash> {
    level
        .chunks(2)
        .map(|pair| {
            if pair.len() == 2 {
                node(&pair[0], &pair[1])
            } else {
                pair[0]
            }
        })
        .collect()
}

/// The root of the tree over leaf digests (see [`leaf`]).
pub fn root(leaves: &[Hash]) -> Hash {
    if leaves.is_empty() {
        return seal(0, &[0; 32]);
    }
    let mut level = leaves.to_vec();
    while level.len() > 1 {
        level = level_up(&level);
    }
    seal(leaves.len() as u64, &level[0])
}

/// The sibling digests from leaf `index` up to the top, lowest first. `None` if the index
/// is out of range.
pub fn path(leaves: &[Hash], index: usize) -> Option<Vec<Hash>> {
    if index >= leaves.len() {
        return None;
    }
    let mut out = Vec::new();
    let mut level = leaves.to_vec();
    let mut at = index;
    while level.len() > 1 {
        let sibling = at ^ 1;
        if sibling < level.len() {
            out.push(level[sibling]);
        }
        level = level_up(&level);
        at /= 2;
    }
    Some(out)
}

/// Whether `leaf_digest` is leaf `index` of the `count` leaves under `root`, by its path.
pub fn verify(root: &Hash, count: u64, index: u64, leaf_digest: &Hash, path: &[Hash]) -> bool {
    if index >= count {
        return false;
    }
    let mut acc = *leaf_digest;
    let mut at = index;
    let mut width = count;
    let mut siblings = path.iter();
    while width > 1 {
        let sibling = at ^ 1;
        if sibling < width {
            let Some(s) = siblings.next() else {
                return false;
            };
            acc = if at & 1 == 0 {
                node(&acc, s)
            } else {
                node(s, &acc)
            };
        }
        at /= 2;
        width = width.div_ceil(2);
    }
    siblings.next().is_none() && seal(count, &acc) == *root
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn leaves(n: usize) -> Vec<Hash> {
        (0..n).map(|i| leaf(&(i as u64).to_be_bytes())).collect()
    }

    proptest! {
        #[test]
        fn every_leaf_proves_and_nothing_else_does(n in 1usize..70, pick: prop::sample::Index, other: prop::sample::Index) {
            let ls = leaves(n);
            let r = root(&ls);
            let i = pick.index(n);
            let p = path(&ls, i).unwrap();
            prop_assert!(verify(&r, n as u64, i as u64, &ls[i], &p));
            // Another position, another leaf, another count, a longer or shorter path.
            let j = other.index(n);
            if j != i {
                prop_assert!(!verify(&r, n as u64, j as u64, &ls[i], &p));
                prop_assert!(!verify(&r, n as u64, i as u64, &ls[j], &p));
            }
            prop_assert!(!verify(&r, n as u64 + 1, i as u64, &ls[i], &p));
            let mut long = p.clone();
            long.push([0; 32]);
            prop_assert!(!verify(&r, n as u64, i as u64, &ls[i], &long));
            if !p.is_empty() {
                prop_assert!(!verify(&r, n as u64, i as u64, &ls[i], &p[1..]));
            }
            prop_assert!(!verify(&r, n as u64, n as u64, &ls[i], &p));
        }

        #[test]
        fn the_root_changes_with_any_leaf_and_with_the_count(n in 1usize..70, pick: prop::sample::Index) {
            let ls = leaves(n);
            let mut changed = ls.clone();
            changed[pick.index(n)] = leaf(b"other");
            prop_assert_ne!(root(&ls), root(&changed));
            let mut repeated = ls.clone();
            repeated.push(*ls.last().unwrap());
            prop_assert_ne!(root(&ls), root(&repeated));
        }
    }

    #[test]
    fn empty_and_single() {
        assert_ne!(root(&[]), root(&leaves(1)));
        assert!(path(&[], 0).is_none());
        let ls = leaves(1);
        assert!(verify(&root(&ls), 1, 0, &ls[0], &[]));
        assert!(!verify(&root(&[]), 0, 0, &ls[0], &[]));
    }

    #[test]
    fn a_tree_of_64_has_paths_of_six() {
        let ls = leaves(64);
        assert!((0..64).all(|i| path(&ls, i).unwrap().len() == 6));
    }
}
