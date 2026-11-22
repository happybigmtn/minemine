//! The store beneath [`super::Map`] and [`super::Set`] when the kernel is model-checked: a vector
//! of entries kept in order of key, with nothing in it but comparisons and moves.
//!
//! The standard library's B-tree is built from raw pointers, uninitialised nodes and loops over
//! node heights. A bounded model checker has to unwind all of that before it reaches a rule: the
//! first proof trial did not finish one empty block over it (`docs/build/PROOF-TRIAL.md`, day 0).
//! This store has one loop, the search, and its length is the logarithm of the map's size.
//!
//! It is compiled in every build, so its own tests run with the kernel's, and a property test
//! holds it to the B-tree on random sequences of operations.

/// A map as a vector of (key, value), in strictly rising order of key.
#[derive(Clone, PartialEq, Eq)]
pub struct SortedMap<K, V> {
    entries: Vec<(K, V)>,
}

impl<K, V> Default for SortedMap<K, V> {
    fn default() -> Self {
        SortedMap {
            entries: Vec::new(),
        }
    }
}

impl<K: core::fmt::Debug, V: core::fmt::Debug> core::fmt::Debug for SortedMap<K, V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_map()
            .entries(self.entries.iter().map(|(k, v)| (k, v)))
            .finish()
    }
}

impl<K, V> SortedMap<K, V> {
    /// An empty map.
    pub const fn new() -> Self {
        SortedMap {
            entries: Vec::new(),
        }
    }

    /// How many entries it holds.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every entry, in order of key.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&K, &V)> + ExactSizeIterator {
        self.entries.iter().map(|(k, v)| (k, v))
    }

    /// Every entry, in order of key, with its value to change.
    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = (&K, &mut V)> {
        self.entries.iter_mut().map(|(k, v)| (&*k, v))
    }

    /// Every key, in order.
    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &K> + ExactSizeIterator {
        self.entries.iter().map(|(k, _)| k)
    }

    /// Every value, in order of key.
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &V> + ExactSizeIterator {
        self.entries.iter().map(|(_, v)| v)
    }
}

impl<K: Ord, V> SortedMap<K, V> {
    /// Where a key is, or where it would go.
    fn find(&self, key: &K) -> Result<usize, usize> {
        let (mut low, mut high) = (0, self.entries.len());
        while low < high {
            let middle = low + (high - low) / 2;
            match self.entries[middle].0.cmp(key) {
                core::cmp::Ordering::Less => low = middle + 1,
                core::cmp::Ordering::Greater => high = middle,
                core::cmp::Ordering::Equal => return Ok(middle),
            }
        }
        Err(low)
    }

    /// The value of a key.
    pub fn get(&self, key: &K) -> Option<&V> {
        self.find(key).ok().map(|i| &self.entries[i].1)
    }

    /// The value of a key, to change.
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        match self.find(key) {
            Ok(i) => Some(&mut self.entries[i].1),
            Err(_) => None,
        }
    }

    /// Whether a key is in the map.
    pub fn contains_key(&self, key: &K) -> bool {
        self.find(key).is_ok()
    }

    /// Sets the value of a key and returns what it held.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self.find(&key) {
            Ok(i) => Some(core::mem::replace(&mut self.entries[i].1, value)),
            Err(i) => {
                self.entries.insert(i, (key, value));
                None
            }
        }
    }

    /// Whether any key in the inclusive range `[start, end]` exists in the map, in `O(log N)`.
    pub fn any_in_range(&self, start: &K, end: &K) -> bool {
        if start > end {
            return false;
        }
        let idx = match self.find(start) {
            Ok(i) | Err(i) => i,
        };
        self.entries.get(idx).is_some_and(|(k, _)| k <= end)
    }

    /// Removes a key and returns what it held.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        match self.find(key) {
            Ok(i) => Some(self.entries.remove(i).1),
            Err(_) => None,
        }
    }
}

impl<K: Ord, V> core::ops::Index<&K> for SortedMap<K, V> {
    type Output = V;
    fn index(&self, key: &K) -> &V {
        match self.get(key) {
            Some(value) => value,
            None => panic!("no entry found for key"),
        }
    }
}

impl<'a, K, V> IntoIterator for &'a SortedMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter =
        core::iter::Map<core::slice::Iter<'a, (K, V)>, fn(&'a (K, V)) -> (&'a K, &'a V)>;
    fn into_iter(self) -> Self::IntoIter {
        fn pair<K, V>(entry: &(K, V)) -> (&K, &V) {
            (&entry.0, &entry.1)
        }
        self.entries
            .iter()
            .map(pair as fn(&'a (K, V)) -> (&'a K, &'a V))
    }
}

/// A set as a vector of keys in strictly rising order.
#[derive(Clone, PartialEq, Eq)]
pub struct SortedSet<K> {
    keys: Vec<K>,
}

impl<K> Default for SortedSet<K> {
    fn default() -> Self {
        SortedSet { keys: Vec::new() }
    }
}

impl<K: core::fmt::Debug> core::fmt::Debug for SortedSet<K> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_set().entries(self.keys.iter()).finish()
    }
}

impl<K> SortedSet<K> {
    /// An empty set.
    pub const fn new() -> Self {
        SortedSet { keys: Vec::new() }
    }

    /// How many keys it holds.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Every key, in order.
    pub fn iter(&self) -> core::slice::Iter<'_, K> {
        self.keys.iter()
    }
}

impl<K: Ord> SortedSet<K> {
    fn find(&self, key: &K) -> Result<usize, usize> {
        let (mut low, mut high) = (0, self.keys.len());
        while low < high {
            let middle = low + (high - low) / 2;
            match self.keys[middle].cmp(key) {
                core::cmp::Ordering::Less => low = middle + 1,
                core::cmp::Ordering::Greater => high = middle,
                core::cmp::Ordering::Equal => return Ok(middle),
            }
        }
        Err(low)
    }

    /// Whether a key is in the set.
    pub fn contains(&self, key: &K) -> bool {
        self.find(key).is_ok()
    }

    /// Adds a key. Returns whether it was new.
    pub fn insert(&mut self, key: K) -> bool {
        match self.find(&key) {
            Ok(_) => false,
            Err(i) => {
                self.keys.insert(i, key);
                true
            }
        }
    }

    /// Removes a key. Returns whether it was there.
    pub fn remove(&mut self, key: &K) -> bool {
        match self.find(key) {
            Ok(i) => {
                self.keys.remove(i);
                true
            }
            Err(_) => false,
        }
    }
}

impl<'a, K> IntoIterator for &'a SortedSet<K> {
    type Item = &'a K;
    type IntoIter = core::slice::Iter<'a, K>;
    fn into_iter(self) -> Self::IntoIter {
        self.keys.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// The sorted store against the standard library's, on 200,000 operations drawn from a fixed
    /// sequence over a small space of keys, so that every operation meets keys that are there and
    /// keys that are not.
    #[test]
    fn the_sorted_store_is_the_b_tree_on_random_operations() {
        let mut seed = 0x243f_6a88_85a3_08d3u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let (mut map, mut tree) = (SortedMap::new(), BTreeMap::new());
        let (mut set, mut keys) = (SortedSet::new(), BTreeSet::new());
        for _ in 0..200_000 {
            let key = (next() % 64) as u8;
            let value = next();
            match next() % 6 {
                0 | 1 => assert_eq!(map.insert(key, value), tree.insert(key, value)),
                2 => assert_eq!(map.remove(&key), tree.remove(&key)),
                3 => {
                    assert_eq!(map.get(&key), tree.get(&key));
                    assert_eq!(map.contains_key(&key), tree.contains_key(&key));
                    if let (Some(a), Some(b)) = (map.get_mut(&key), tree.get_mut(&key)) {
                        *a = value;
                        *b = value;
                    }
                }
                4 => assert_eq!(set.insert(key), keys.insert(key)),
                _ => {
                    assert_eq!(set.remove(&key), keys.remove(&key));
                    assert_eq!(set.contains(&key), keys.contains(&key));
                }
            }
            assert_eq!(map.len(), tree.len());
            assert_eq!(set.len(), keys.len());
        }
        assert!(map.iter().eq(tree.iter()));
        assert!(map.keys().eq(tree.keys()));
        assert!(map.values().eq(tree.values()));
        assert!((&map).into_iter().eq(tree.iter()));
        assert!(set.iter().eq(keys.iter()));
        assert_eq!(map.is_empty(), tree.is_empty());
        for key in tree.keys() {
            assert_eq!(map[key], tree[key]);
        }
    }
}
