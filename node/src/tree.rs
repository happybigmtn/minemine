//! The state root: a Merkle tree over the state's leaves that is kept incrementally.
//!
//! A leaf is a key and the hash of a value. Keys are spread over 65,536 buckets by the first two
//! bytes of their hash; a bucket's hash covers its keys in order, and a binary tree of depth 16
//! covers the buckets. Changing one leaf rehashes one bucket and sixteen nodes, whatever the size
//! of the state. The root depends only on the set of leaves, never on the order they were written.
//!
//! A proof is the bucket's contents and sixteen sibling hashes. Because it shows the whole bucket,
//! the same proof shows that a key is absent.
use mine_core::{keccak256, Hash};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const DEPTH: u32 = 16;
const BUCKETS: u32 = 1 << DEPTH;

type Bucket = Vec<(Vec<u8>, Hash)>;

fn bucket_of(key: &[u8]) -> u32 {
    let h = keccak256(key);
    u32::from(h[0]) << 8 | u32::from(h[1])
}

fn bucket_hash(bucket: &[(Vec<u8>, Hash)]) -> Hash {
    if bucket.is_empty() {
        return [0; 32];
    }
    let mut data = vec![0u8];
    for (key, value) in bucket {
        data.extend_from_slice(&(key.len() as u16).to_be_bytes());
        data.extend_from_slice(key);
        data.extend_from_slice(value);
    }
    keccak256(&data)
}

fn node_hash(left: &Hash, right: &Hash) -> Hash {
    let mut data = [1u8; 65];
    data[1..33].copy_from_slice(left);
    data[33..].copy_from_slice(right);
    keccak256(&data)
}

/// The hash of an empty subtree at each height: index 0 is an empty bucket.
fn empties() -> [Hash; DEPTH as usize + 1] {
    let mut out = [[0u8; 32]; DEPTH as usize + 1];
    for h in 1..=DEPTH as usize {
        out[h] = node_hash(&out[h - 1], &out[h - 1]);
    }
    out
}

/// The tree. Cloning it is cheap: buckets are shared until written.
#[derive(Clone)]
pub struct Tree {
    buckets: BTreeMap<u32, Arc<Bucket>>,
    /// Nodes by position: the root is 1, the children of `i` are `2i` and `2i + 1`, and bucket
    /// `b` is at `65,536 + b`. Only nodes that differ from an empty subtree are stored.
    nodes: BTreeMap<u32, Hash>,
    dirty: BTreeSet<u32>,
    empty: [Hash; DEPTH as usize + 1],
    leaves: u64,
}

impl Default for Tree {
    fn default() -> Tree {
        Tree::new()
    }
}

/// What a proof shows about a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof {
    /// Every leaf of the key's bucket: its key and the hash of its value, in key order.
    pub bucket: Vec<(Vec<u8>, Hash)>,
    /// The sibling hashes from the bucket up to the root.
    pub siblings: Vec<Hash>,
}

impl Tree {
    /// An empty tree.
    pub fn new() -> Tree {
        Tree {
            buckets: BTreeMap::new(),
            nodes: BTreeMap::new(),
            dirty: BTreeSet::new(),
            empty: empties(),
            leaves: 0,
        }
    }

    /// How many leaves the tree holds.
    pub fn len(&self) -> u64 {
        self.leaves
    }

    /// Whether the tree holds no leaf.
    pub fn is_empty(&self) -> bool {
        self.leaves == 0
    }

    /// Set a leaf to the hash of `value`, or remove it.
    pub fn set(&mut self, key: &[u8], value: Option<&[u8]>) {
        let b = bucket_of(key);
        let value = value.map(keccak256);
        let bucket = self.buckets.entry(b).or_default();
        let at = bucket.binary_search_by(|(k, _)| k.as_slice().cmp(key));
        match (at, value) {
            (Ok(i), Some(v)) => {
                if bucket[i].1 == v {
                    return;
                }
                Arc::make_mut(bucket)[i].1 = v;
            }
            (Ok(i), None) => {
                Arc::make_mut(bucket).remove(i);
                self.leaves -= 1;
            }
            (Err(i), Some(v)) => {
                Arc::make_mut(bucket).insert(i, (key.to_vec(), v));
                self.leaves += 1;
            }
            (Err(_), None) => {
                if bucket.is_empty() {
                    self.buckets.remove(&b);
                }
                return;
            }
        }
        if self.buckets.get(&b).is_some_and(|bucket| bucket.is_empty()) {
            self.buckets.remove(&b);
        }
        self.dirty.insert(b);
    }

    fn node(&self, position: u32, height: usize) -> Hash {
        self.nodes
            .get(&position)
            .copied()
            .unwrap_or(self.empty[height])
    }

    fn store(&mut self, position: u32, height: usize, hash: Hash) {
        if hash == self.empty[height] {
            self.nodes.remove(&position);
        } else {
            self.nodes.insert(position, hash);
        }
    }

    /// The root, after rehashing what changed since the last call.
    pub fn root(&mut self) -> Hash {
        let mut level: BTreeSet<u32> = BTreeSet::new();
        for b in std::mem::take(&mut self.dirty) {
            let hash = self
                .buckets
                .get(&b)
                .map_or([0; 32], |bucket| bucket_hash(bucket));
            self.store(BUCKETS + b, 0, hash);
            level.insert((BUCKETS + b) / 2);
        }
        for height in 1..=DEPTH as usize {
            let mut above = BTreeSet::new();
            for position in level {
                let hash = node_hash(
                    &self.node(position * 2, height - 1),
                    &self.node(position * 2 + 1, height - 1),
                );
                self.store(position, height, hash);
                above.insert(position / 2);
            }
            level = above;
        }
        self.node(1, DEPTH as usize)
    }

    /// A proof for `key` against the root as last computed. Call [`Tree::root`] first.
    pub fn prove(&self, key: &[u8]) -> Proof {
        debug_assert!(self.dirty.is_empty(), "prove after root");
        let b = bucket_of(key);
        let mut position = BUCKETS + b;
        let mut siblings = Vec::with_capacity(DEPTH as usize);
        for height in 0..DEPTH as usize {
            siblings.push(self.node(position ^ 1, height));
            position /= 2;
        }
        Proof {
            bucket: self
                .buckets
                .get(&b)
                .map(|bucket| bucket.as_ref().clone())
                .unwrap_or_default(),
            siblings,
        }
    }
}

/// Why a proof was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofError {
    /// The proof is not of the tree's shape: the wrong number of siblings, or a bucket out of order.
    Malformed,
    /// The proof's bucket holds a key that does not belong in it.
    WrongBucket,
    /// The proof does not lead to the root.
    WrongRoot,
    /// The proof is sound and shows another value for the key, or shows the key absent or present
    /// where the claim says otherwise.
    WrongValue,
}

impl Proof {
    /// Check that under `root` the leaf `key` holds `value`, or is absent if `value` is none.
    pub fn verify(&self, root: &Hash, key: &[u8], value: Option<&[u8]>) -> Result<(), ProofError> {
        if self.siblings.len() != DEPTH as usize {
            return Err(ProofError::Malformed);
        }
        let b = bucket_of(key);
        for pair in self.bucket.windows(2) {
            if pair[0].0 >= pair[1].0 {
                return Err(ProofError::Malformed);
            }
        }
        if self
            .bucket
            .iter()
            .any(|(k, _)| k.len() > u16::MAX as usize || bucket_of(k) != b)
        {
            return Err(ProofError::WrongBucket);
        }
        let mut hash = bucket_hash(&self.bucket);
        let mut position = BUCKETS + b;
        for sibling in &self.siblings {
            hash = if position.is_multiple_of(2) {
                node_hash(&hash, sibling)
            } else {
                node_hash(sibling, &hash)
            };
            position /= 2;
        }
        if hash != *root {
            return Err(ProofError::WrongRoot);
        }
        let held = self
            .bucket
            .iter()
            .find(|(k, _)| k.as_slice() == key)
            .map(|(_, v)| *v);
        if held == value.map(keccak256) {
            Ok(())
        } else {
            Err(ProofError::WrongValue)
        }
    }

    /// The proof as bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.bucket.len() as u32).to_be_bytes());
        for (key, value) in &self.bucket {
            out.extend_from_slice(&(key.len() as u16).to_be_bytes());
            out.extend_from_slice(key);
            out.extend_from_slice(value);
        }
        for sibling in &self.siblings {
            out.extend_from_slice(sibling);
        }
        out
    }

    /// A proof from its bytes.
    pub fn decode(data: &[u8]) -> Option<Proof> {
        let mut at = 0usize;
        let mut take = |n: usize| {
            let part = data.get(at..at.checked_add(n)?)?;
            at += n;
            Some(part)
        };
        let count = u32::from_be_bytes(take(4)?.try_into().ok()?) as usize;
        // Each entry costs at least 34 bytes (a two-byte key length, the key, 32 bytes of
        // value hash) and the siblings are fixed, so a count the bytes cannot hold is
        // refused before anything is reserved for it.
        if count > data.len().saturating_sub(4 + DEPTH as usize * 32) / 34 {
            return None;
        }
        let mut bucket = Vec::with_capacity(count);
        for _ in 0..count {
            let len = u16::from_be_bytes(take(2)?.try_into().ok()?) as usize;
            let key = take(len)?.to_vec();
            let value: Hash = take(32)?.try_into().ok()?;
            bucket.push((key, value));
        }
        let mut siblings = Vec::with_capacity(DEPTH as usize);
        for _ in 0..DEPTH {
            siblings.push(take(32)?.try_into().ok()?);
        }
        (at == data.len()).then_some(Proof { bucket, siblings })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn fresh(leaves: &BTreeMap<Vec<u8>, Vec<u8>>) -> Hash {
        let mut tree = Tree::new();
        for (k, v) in leaves {
            tree.set(k, Some(v));
        }
        tree.root()
    }

    #[test]
    fn an_empty_tree_has_the_root_of_empty_subtrees_and_proves_any_key_absent() {
        let mut tree = Tree::new();
        let root = tree.root();
        assert_eq!(root, empties()[16]);
        let proof = tree.prove(b"anything");
        assert_eq!(proof.verify(&root, b"anything", None), Ok(()));
        assert_eq!(
            proof.verify(&root, b"anything", Some(b"x")),
            Err(ProofError::WrongValue)
        );
    }

    #[test]
    fn a_proof_shows_a_value_and_refuses_every_other_claim() {
        let mut tree = Tree::new();
        for i in 0..2_000u32 {
            tree.set(&i.to_be_bytes(), Some(&[i as u8; 5]));
        }
        let root = tree.root();
        let key = 77u32.to_be_bytes();
        let proof = tree.prove(&key);
        assert_eq!(proof.verify(&root, &key, Some(&[77; 5])), Ok(()));
        assert_eq!(
            proof.verify(&root, &key, Some(&[78; 5])),
            Err(ProofError::WrongValue)
        );
        assert_eq!(proof.verify(&root, &key, None), Err(ProofError::WrongValue));
        let mut other_root = root;
        other_root[0] ^= 1;
        assert_eq!(
            proof.verify(&other_root, &key, Some(&[77; 5])),
            Err(ProofError::WrongRoot)
        );
        // A proof for one key says nothing about a key of another bucket.
        let far = (0..2_000u32)
            .map(|i| i.to_be_bytes())
            .find(|k| bucket_of(k) != bucket_of(&key))
            .unwrap();
        assert_eq!(
            proof.verify(&root, &far, Some(&[0; 5])),
            Err(ProofError::WrongBucket)
        );
        let mut cut = proof.clone();
        cut.siblings.pop();
        assert_eq!(
            cut.verify(&root, &key, Some(&[77; 5])),
            Err(ProofError::Malformed)
        );
        let mut forged = proof.clone();
        forged.bucket.retain(|(k, _)| k.as_slice() != key);
        assert_eq!(forged.verify(&root, &key, None), Err(ProofError::WrongRoot));
        assert_eq!(Proof::decode(&proof.encode()), Some(proof.clone()));
        assert_eq!(Proof::decode(&proof.encode()[1..]), None);
    }

    #[test]
    fn removing_a_leaf_gives_the_root_it_had_before() {
        let mut tree = Tree::new();
        tree.set(b"a", Some(b"1"));
        let one = tree.root();
        tree.set(b"b", Some(b"2"));
        assert_ne!(tree.root(), one);
        tree.set(b"b", None);
        assert_eq!(tree.root(), one);
        tree.set(b"a", None);
        assert_eq!(tree.root(), Tree::new().root());
        assert!(tree.is_empty());
    }

    proptest! {
        #[test]
        fn the_root_kept_incrementally_is_the_root_built_from_nothing(
            ops in proptest::collection::vec((0u16..300, proptest::option::of(any::<u8>())), 0..600),
            check_every in 1usize..40,
        ) {
            let mut tree = Tree::new();
            let mut model: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
            for (i, (key, value)) in ops.iter().enumerate() {
                let key = key.to_be_bytes().to_vec();
                match value {
                    Some(v) => {
                        tree.set(&key, Some(&[*v]));
                        model.insert(key, vec![*v]);
                    }
                    None => {
                        tree.set(&key, None);
                        model.remove(&key);
                    }
                }
                if i % check_every == 0 {
                    let copy = tree.clone();
                    prop_assert_eq!(tree.root(), fresh(&model));
                    prop_assert_eq!(tree.len(), model.len() as u64);
                    // A copy taken before the root was computed reaches the same root.
                    let mut copy = copy;
                    prop_assert_eq!(copy.root(), fresh(&model));
                }
            }
            let root = tree.root();
            prop_assert_eq!(root, fresh(&model));
            for key in 0u16..300 {
                let key = key.to_be_bytes().to_vec();
                let proof = tree.prove(&key);
                prop_assert_eq!(proof.verify(&root, &key, model.get(&key).map(|v| v.as_slice())), Ok(()));
            }
        }
    }
}
