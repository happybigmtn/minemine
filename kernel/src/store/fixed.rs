//! The store beneath [`super::Map`] and [`super::Set`] under the model checker: a fixed array of
//! slots kept in order of key, with no allocation in it and no move of memory.
//!
//! The second proof trial found that a vector of entries is still too much for a bounded model
//! checker: growing it and inserting into it move memory byte by byte, and two accounts in a
//! `Vec` ran the checker out of 47 GB (`docs/build/PROOF-TRIAL.md`, section 8). Here an entry
//! moves by assignment, one slot at a time, and the array is part of the state itself.
//!
//! It holds at most [`CAPACITY`] entries and stops the kernel if asked for more, so it is no
//! store for validators. A harness fixes how many accounts exist, and that number is the bound
//! of what it proves. It is compiled in every build, and a test holds it to the B-tree.

/// The most entries a fixed store holds: four under the model checker.
pub const CAPACITY: usize = if cfg!(kani) { 4 } else { 64 };

/// A map as an array of slots: the first `len` hold entries, in strictly rising order of key.
#[derive(Clone)]
pub struct FixedMap<K, V> {
    slots: [Option<(K, V)>; CAPACITY],
    len: usize,
}

impl<K, V> Default for FixedMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: PartialEq, V: PartialEq> PartialEq for FixedMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.slots[..self.len] == other.slots[..other.len]
    }
}

impl<K: Eq, V: Eq> Eq for FixedMap<K, V> {}

impl<K: core::fmt::Debug, V: core::fmt::Debug> core::fmt::Debug for FixedMap<K, V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// The entry in a slot.
fn entry<K, V>(slot: &Option<(K, V)>) -> Option<(&K, &V)> {
    slot.as_ref().map(|(k, v)| (k, v))
}

impl<K, V> FixedMap<K, V> {
    /// An empty map.
    pub const fn new() -> Self {
        FixedMap {
            slots: [const { None }; CAPACITY],
            len: 0,
        }
    }

    /// How many entries it holds.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Every entry, in order of key.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&K, &V)> {
        self.slots[..self.len].iter().filter_map(entry)
    }

    /// Every entry, in order of key, with its value to change.
    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = (&K, &mut V)> {
        self.slots[..self.len]
            .iter_mut()
            .filter_map(|slot| slot.as_mut().map(|(k, v)| (&*k, v)))
    }

    /// Every key, in order.
    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &K> {
        self.iter().map(|(k, _)| k)
    }

    /// Every value, in order of key.
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &V> {
        self.iter().map(|(_, v)| v)
    }
}

impl<K: Ord, V> FixedMap<K, V> {
    /// Where a key is, or where it would go: the first slot whose key is not below it.
    fn find(&self, key: &K) -> Result<usize, usize> {
        let mut i = 0;
        while i < self.len {
            if let Some((k, _)) = &self.slots[i] {
                match k.cmp(key) {
                    core::cmp::Ordering::Less => {}
                    core::cmp::Ordering::Equal => return Ok(i),
                    core::cmp::Ordering::Greater => return Err(i),
                }
            }
            i += 1;
        }
        Err(i)
    }

    /// The value of a key.
    pub fn get(&self, key: &K) -> Option<&V> {
        match self.find(key) {
            Ok(i) => self.slots[i].as_ref().map(|(_, v)| v),
            Err(_) => None,
        }
    }

    /// The value of a key, to change.
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        match self.find(key) {
            Ok(i) => self.slots[i].as_mut().map(|(_, v)| v),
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
            Ok(i) => self.slots[i].replace((key, value)).map(|(_, v)| v),
            Err(i) => {
                assert!(self.len < CAPACITY, "the fixed store is full");
                let mut j = self.len;
                while j > i {
                    self.slots[j] = self.slots[j - 1].take();
                    j -= 1;
                }
                self.slots[i] = Some((key, value));
                self.len += 1;
                None
            }
        }
    }

    /// Whether any key in the inclusive range `[start, end]` exists in the map.
    pub fn any_in_range(&self, start: &K, end: &K) -> bool {
        if start > end {
            return false;
        }
        let idx = match self.find(start) {
            Ok(i) | Err(i) => i,
        };
        idx < self.len && self.slots[idx].as_ref().is_some_and(|(k, _)| k <= end)
    }

    /// Removes a key and returns what it held.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        match self.find(key) {
            Ok(i) => {
                let gone = self.slots[i].take();
                let mut j = i;
                while j + 1 < self.len {
                    self.slots[j] = self.slots[j + 1].take();
                    j += 1;
                }
                self.len -= 1;
                gone.map(|(_, v)| v)
            }
            Err(_) => None,
        }
    }
}

impl<K: Ord, V> core::ops::Index<&K> for FixedMap<K, V> {
    type Output = V;
    fn index(&self, key: &K) -> &V {
        match self.get(key) {
            Some(value) => value,
            None => panic!("no entry found for key"),
        }
    }
}

impl<'a, K, V> IntoIterator for &'a FixedMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = core::iter::FilterMap<
        core::slice::Iter<'a, Option<(K, V)>>,
        fn(&'a Option<(K, V)>) -> Option<(&'a K, &'a V)>,
    >;
    fn into_iter(self) -> Self::IntoIter {
        self.slots[..self.len]
            .iter()
            .filter_map(entry as fn(&'a Option<(K, V)>) -> Option<(&'a K, &'a V)>)
    }
}

/// A set as a fixed map with nothing for values.
#[derive(Clone, PartialEq, Eq)]
pub struct FixedSet<K> {
    keys: FixedMap<K, ()>,
}

impl<K> Default for FixedSet<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: core::fmt::Debug> core::fmt::Debug for FixedSet<K> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

impl<K> FixedSet<K> {
    /// An empty set.
    pub const fn new() -> Self {
        FixedSet {
            keys: FixedMap::new(),
        }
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
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &K> {
        self.keys.keys()
    }
}

impl<K: Ord> FixedSet<K> {
    /// Whether a key is in the set.
    pub fn contains(&self, key: &K) -> bool {
        self.keys.contains_key(key)
    }

    /// Adds a key. Returns whether it was new.
    pub fn insert(&mut self, key: K) -> bool {
        if self.keys.contains_key(&key) {
            return false;
        }
        self.keys.insert(key, ());
        true
    }

    /// Removes a key. Returns whether it was there.
    pub fn remove(&mut self, key: &K) -> bool {
        self.keys.remove(key).is_some()
    }
}

impl<'a, K> IntoIterator for &'a FixedSet<K> {
    type Item = &'a K;
    type IntoIter = core::iter::Map<
        <&'a FixedMap<K, ()> as IntoIterator>::IntoIter,
        fn((&'a K, &'a ())) -> &'a K,
    >;
    fn into_iter(self) -> Self::IntoIter {
        fn key<'a, K>(entry: (&'a K, &'a ())) -> &'a K {
            entry.0
        }
        (&self.keys)
            .into_iter()
            .map(key as fn((&'a K, &'a ())) -> &'a K)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// The fixed store against the standard library's, on 200,000 operations over a space of
    /// keys smaller than its capacity.
    #[test]
    fn the_fixed_store_is_the_b_tree_on_random_operations() {
        let mut seed = 0x1319_8a2e_0370_7344u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let (mut map, mut tree) = (FixedMap::new(), BTreeMap::new());
        let (mut set, mut keys) = (FixedSet::new(), BTreeSet::new());
        for _ in 0..200_000 {
            let key = (next() % 48) as u8;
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
            if next() % 64 == 0 {
                assert!(map.iter().eq(tree.iter()));
                assert!(set.iter().eq(keys.iter()));
                assert!(set.iter().rev().eq(keys.iter().rev()));
            }
        }
        assert!(map.keys().eq(tree.keys()));
        assert!(map.values().eq(tree.values()));
        assert!((&map).into_iter().eq(tree.iter()));
        assert!((&set).into_iter().eq(keys.iter()));
        for key in tree.keys() {
            assert_eq!(map[key], tree[key]);
        }
        let mut copy = map.clone();
        assert_eq!(copy, map);
        copy.iter_mut().for_each(|(_, value)| *value ^= 1);
        assert_ne!(copy, map);
    }
}
