//! The one ordered-map interface the kernel's state sits behind (GDD 10.2, "The kernel's state
//! gets a structure a checker can walk"; decision 54).
//!
//! [`Map`] and [`Set`] are what every keyed collection of [`crate::State`] is. Beneath them is one
//! of three stores, and the rules cannot tell which: they use only the methods named here, and
//! every store walks its keys in the same order.
//!
//! - The standard library's B-tree, when validators run the kernel.
//! - A fixed array of slots ([`fixed`]), when the kernel is model-checked (`cfg(kani)`). It holds
//!   four entries, which is the bound of every proof made over it.
//! - A sorted vector ([`sorted`]), with the `sorted-store` feature. It was the first store written
//!   for the checker, which could not walk it either; it is kept because the whole test suite
//!   runs over it, which shows that the rules do not depend on the B-tree.
//!
//! A `Map` also keeps the record of what a block changed. While a block is being applied through
//! [`crate::apply_tracked`], the first change to a key keeps a copy of what was there; at the end
//! the keys whose value differs from that copy are the keys the block changed, exactly
//! (`docs/build/NODE.md`, section 4). The record is empty between blocks and is no part of a
//! map's value: two maps are equal when their entries are.

pub mod fixed;
pub mod sorted;

/// What each changed key held when recording began. The record is the node's, for its state
/// root; a proof harness never asks for it, so under the model checker it is nothing at all and
/// the checker is spared a second map.
#[cfg(not(kani))]
type Was<K, V> = std::collections::BTreeMap<K, Option<V>>;
#[cfg(kani)]
type Was<K, V> = core::marker::PhantomData<(K, V)>;

#[cfg(not(any(kani, feature = "sorted-store")))]
type RawInner<K, V> = std::collections::BTreeMap<K, V>;
#[cfg(all(not(kani), feature = "sorted-store"))]
type RawInner<K, V> = sorted::SortedMap<K, V>;
#[cfg(kani)]
type RawInner<K, V> = fixed::FixedMap<K, V>;

#[cfg(not(any(kani, feature = "sorted-store")))]
type Inner<K, V> = std::sync::Arc<std::collections::BTreeMap<K, V>>;
#[cfg(all(not(kani), feature = "sorted-store"))]
type Inner<K, V> = sorted::SortedMap<K, V>;
#[cfg(kani)]
type Inner<K, V> = fixed::FixedMap<K, V>;

#[cfg(not(any(kani, feature = "sorted-store")))]
type RawInnerSet<K> = std::collections::BTreeSet<K>;
#[cfg(all(not(kani), feature = "sorted-store"))]
type RawInnerSet<K> = sorted::SortedSet<K>;
#[cfg(kani)]
type RawInnerSet<K> = fixed::FixedSet<K>;

#[cfg(not(any(kani, feature = "sorted-store")))]
type InnerSet<K> = std::sync::Arc<std::collections::BTreeSet<K>>;
#[cfg(all(not(kani), feature = "sorted-store"))]
type InnerSet<K> = sorted::SortedSet<K>;
#[cfg(kani)]
type InnerSet<K> = fixed::FixedSet<K>;

/// An ordered map from keys to values.
#[derive(Clone)]
pub struct Map<K, V> {
    inner: Inner<K, V>,
    /// Whether changes are being recorded.
    recording: bool,
    /// For each key changed since recording began, what it held then.
    was: Was<K, V>,
}

impl<K, V> Default for Map<K, V> {
    fn default() -> Self {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        let inner = std::sync::Arc::new(std::collections::BTreeMap::new());
        #[cfg(any(kani, feature = "sorted-store"))]
        let inner = Inner::new();
        Map {
            inner,
            recording: false,
            was: Was::default(),
        }
    }
}

impl<K: PartialEq, V: PartialEq> PartialEq for Map<K, V> {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            std::sync::Arc::ptr_eq(&self.inner, &other.inner) || *self.inner == *other.inner
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            self.inner == other.inner
        }
    }
}

impl<K: Eq, V: Eq> Eq for Map<K, V> {}

impl<K: core::fmt::Debug, V: core::fmt::Debug> core::fmt::Debug for Map<K, V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            (*self.inner).fmt(f)
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            self.inner.fmt(f)
        }
    }
}

/// Reading goes straight to the store beneath: `get`, `contains_key`, `len`, `is_empty`, `iter`,
/// `keys`, `values` and indexing by key.
impl<K, V> core::ops::Deref for Map<K, V> {
    type Target = RawInner<K, V>;
    fn deref(&self) -> &RawInner<K, V> {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            &self.inner
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            &self.inner
        }
    }
}

impl<'a, K, V> IntoIterator for &'a Map<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = <&'a RawInner<K, V> as IntoIterator>::IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            IntoIterator::into_iter(self.inner.as_ref())
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            IntoIterator::into_iter(&self.inner)
        }
    }
}

impl<K: Ord + Clone, V: Clone + PartialEq> Map<K, V> {
    /// An empty map.
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn inner_mut(&mut self) -> &mut RawInner<K, V> {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            std::sync::Arc::make_mut(&mut self.inner)
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            &mut self.inner
        }
    }

    /// Whether two maps share the exact same copy-on-write backing allocation.
    #[cfg(not(any(kani, feature = "sorted-store")))]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Keeps what `key` holds now, if this is its first change since recording began.
    #[cfg(not(kani))]
    fn note(&mut self, key: &K) {
        if self.recording && !self.was.contains_key(key) {
            self.was.insert(key.clone(), self.inner.get(key).cloned());
        }
    }

    #[cfg(kani)]
    fn note(&mut self, _key: &K) {}

    /// Whether any key in the inclusive range `[start, end]` exists in the map, in `O(log N)`.
    pub fn any_in_range(&self, start: &K, end: &K) -> bool {
        if start > end {
            return false;
        }
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            self.inner.range(start..=end).next().is_some()
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            self.inner.any_in_range(start, end)
        }
    }

    /// Up to `limit` keys in the inclusive range `[start, end]`, in ascending order.
    pub fn keys_in_range(&self, start: &K, end: &K, limit: usize) -> Vec<K> {
        if start > end || limit == 0 {
            return Vec::new();
        }
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            self.inner
                .range(start..=end)
                .take(limit)
                .map(|(k, _)| k.clone())
                .collect()
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            self.inner
                .keys()
                .filter(|k| *k >= start && *k <= end)
                .take(limit)
                .cloned()
                .collect()
        }
    }

    /// The value of a key, to change.
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.note(key);
        self.inner_mut().get_mut(key)
    }

    /// Sets the value of a key and returns what it held.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.note(&key);
        self.inner_mut().insert(key, value)
    }

    /// Removes a key and returns what it held.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.note(key);
        self.inner_mut().remove(key)
    }

    /// Calls `change` on every entry, in order of key.
    pub fn for_each_mut(&mut self, mut change: impl FnMut(&K, &mut V)) {
        #[cfg(not(kani))]
        if self.recording {
            for (key, value) in self.inner.iter() {
                if !self.was.contains_key(key) {
                    self.was.insert(key.clone(), Some(value.clone()));
                }
            }
        }
        for (key, value) in self.inner_mut().iter_mut() {
            change(key, value);
        }
    }

    /// Removes every entry that `keep` refuses.
    pub fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        let gone: Vec<K> = self
            .inner
            .iter()
            .filter(|(key, value)| !keep(key, value))
            .map(|(key, _)| key.clone())
            .collect();
        for key in gone {
            self.remove(&key);
        }
    }

    /// Removes every entry and returns them in order of key.
    pub fn drain_all(&mut self) -> Vec<(K, V)> {
        let keys: Vec<K> = self.inner.keys().cloned().collect();
        let mut all = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.remove(&key) {
                all.push((key, value));
            }
        }
        all
    }

    /// Begins recording changes. What was recorded before is forgotten.
    #[cfg(not(kani))]
    pub(crate) fn record(&mut self) {
        self.was.clear();
        self.recording = true;
    }

    /// Under the model checker nothing is recorded.
    #[cfg(kani)]
    pub(crate) fn record(&mut self) {}

    /// Stops recording and returns the keys whose value is not what it was when recording began,
    /// in order of key.
    #[cfg(not(kani))]
    pub(crate) fn changed(&mut self) -> Vec<K> {
        self.recording = false;
        let was = core::mem::take(&mut self.was);
        was.into_iter()
            .filter(|(key, old)| self.inner.get(key) != old.as_ref())
            .map(|(key, _)| key)
            .collect()
    }

    /// Under the model checker nothing was recorded.
    #[cfg(kani)]
    pub(crate) fn changed(&mut self) -> Vec<K> {
        Vec::new()
    }
}

impl<K: Ord + Clone, V: Clone + PartialEq> FromIterator<(K, V)> for Map<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Self {
        let mut map = Map::new();
        for (key, value) in entries {
            map.insert(key, value);
        }
        map
    }
}

/// An ordered set of keys.
#[derive(Clone)]
pub struct Set<K> {
    inner: InnerSet<K>,
}

impl<K: PartialEq> PartialEq for Set<K> {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            std::sync::Arc::ptr_eq(&self.inner, &other.inner) || *self.inner == *other.inner
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            self.inner == other.inner
        }
    }
}

impl<K: Eq> Eq for Set<K> {}

impl<K> Default for Set<K> {
    fn default() -> Self {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        let inner = std::sync::Arc::new(std::collections::BTreeSet::new());
        #[cfg(any(kani, feature = "sorted-store"))]
        let inner = InnerSet::new();
        Set { inner }
    }
}

impl<K: core::fmt::Debug> core::fmt::Debug for Set<K> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            (*self.inner).fmt(f)
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            self.inner.fmt(f)
        }
    }
}

/// Reading goes straight to the store beneath: `contains`, `len`, `is_empty` and `iter`.
impl<K> core::ops::Deref for Set<K> {
    type Target = RawInnerSet<K>;
    fn deref(&self) -> &RawInnerSet<K> {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            &self.inner
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            &self.inner
        }
    }
}

impl<'a, K> IntoIterator for &'a Set<K> {
    type Item = &'a K;
    type IntoIter = <&'a RawInnerSet<K> as IntoIterator>::IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            IntoIterator::into_iter(self.inner.as_ref())
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            IntoIterator::into_iter(&self.inner)
        }
    }
}

impl<K: Ord + Clone> Set<K> {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn inner_mut(&mut self) -> &mut RawInnerSet<K> {
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            std::sync::Arc::make_mut(&mut self.inner)
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            &mut self.inner
        }
    }

    /// Whether two sets share the exact same copy-on-write backing allocation.
    #[cfg(not(any(kani, feature = "sorted-store")))]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Adds a key. Returns whether it was new.
    pub fn insert(&mut self, key: K) -> bool {
        self.inner_mut().insert(key)
    }

    /// Removes a key. Returns whether it was there.
    pub fn remove(&mut self, key: &K) -> bool {
        self.inner_mut().remove(key)
    }

    /// The lowest `most` keys that are not above `bound`, rising.
    pub fn first_up_to(&self, bound: &K, most: usize) -> Vec<K> {
        self.inner
            .iter()
            .take_while(|key| *key <= bound)
            .take(most)
            .cloned()
            .collect()
    }

    /// The highest `most` keys that are not below `bound`, falling.
    pub fn last_from(&self, bound: &K, most: usize) -> Vec<K> {
        self.inner
            .iter()
            .rev()
            .take_while(|key| *key >= bound)
            .take(most)
            .cloned()
            .collect()
    }

    /// Up to `most` keys in the inclusive range `[start, end]`, rising.
    pub fn in_range(&self, start: &K, end: &K, most: usize) -> Vec<K> {
        if start > end || most == 0 {
            return Vec::new();
        }
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            self.inner.range(start..=end).take(most).cloned().collect()
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            self.inner
                .iter()
                .filter(|k| *k >= start && *k <= end)
                .take(most)
                .cloned()
                .collect()
        }
    }

    /// Up to `most` keys in the inclusive range `[start, end]`, falling.
    pub fn in_range_rev(&self, start: &K, end: &K, most: usize) -> Vec<K> {
        if start > end || most == 0 {
            return Vec::new();
        }
        #[cfg(not(any(kani, feature = "sorted-store")))]
        {
            self.inner
                .range(start..=end)
                .rev()
                .take(most)
                .cloned()
                .collect()
        }
        #[cfg(any(kani, feature = "sorted-store"))]
        {
            self.inner
                .iter()
                .rev()
                .filter(|k| *k >= start && *k <= end)
                .take(most)
                .cloned()
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_reports_exactly_the_keys_whose_value_changed() {
        let mut map: Map<u8, u32> = [(1, 10), (2, 20), (3, 30), (4, 40)].into_iter().collect();
        map.record();
        // Changed and changed back: not a change.
        *map.get_mut(&1).unwrap() = 11;
        *map.get_mut(&1).unwrap() = 10;
        // Changed.
        *map.get_mut(&2).unwrap() = 21;
        // Removed and put back as it was: not a change. Removed: a change.
        let three = map.remove(&3).unwrap();
        map.insert(3, three);
        map.remove(&4);
        // Made and removed again: not a change. Made: a change.
        map.insert(5, 50);
        map.remove(&5);
        map.insert(6, 60);
        // Walked without changing anything.
        map.for_each_mut(|_, _| {});
        assert_eq!(map.changed(), vec![2, 4, 6]);
        // Nothing is recorded outside a block.
        map.insert(7, 70);
        assert_eq!(map.changed(), Vec::<u8>::new());
    }

    #[test]
    fn maps_are_equal_when_their_entries_are_whatever_was_recorded() {
        let mut a: Map<u8, u32> = [(1, 10)].into_iter().collect();
        let b = a.clone();
        a.record();
        *a.get_mut(&1).unwrap() = 11;
        *a.get_mut(&1).unwrap() = 10;
        assert_eq!(a, b);
    }

    #[test]
    fn a_set_gives_its_lowest_keys_up_to_a_bound_and_its_highest_from_one() {
        let mut set: Set<u8> = Set::new();
        for key in [5, 1, 9, 3, 7] {
            assert!(set.insert(key));
        }
        assert!(!set.insert(5));
        assert_eq!(set.first_up_to(&7, 10), vec![1, 3, 5, 7]);
        assert_eq!(set.first_up_to(&6, 2), vec![1, 3]);
        assert_eq!(set.last_from(&3, 10), vec![9, 7, 5, 3]);
        assert_eq!(set.last_from(&4, 2), vec![9, 7]);
        assert_eq!(set.in_range(&3, &8, 10), vec![3, 5, 7]);
        assert_eq!(set.in_range_rev(&3, &8, 2), vec![7, 5]);
        assert!(set.remove(&9) && !set.remove(&9));
        assert_eq!(set.iter().copied().collect::<Vec<_>>(), vec![1, 3, 5, 7]);
    }

    #[cfg(not(any(kani, feature = "sorted-store")))]
    #[test]
    fn cow_map_and_set_share_arc_until_write_and_diverge_cleanly() {
        let parent: Map<u32, u64> = [(1, 100), (2, 200), (3, 300)].into_iter().collect();
        let mut child = parent.clone();
        assert!(
            parent.ptr_eq(&child),
            "cloning Map must share underlying Arc in O(1)"
        );
        assert_eq!(parent, child);
        // Reads keep sharing the Arc.
        assert_eq!(child.get(&2), Some(&200));
        assert!(parent.ptr_eq(&child));
        // Mutating child triggers Arc::make_mut and leaves parent untouched.
        child.insert(2, 222);
        child.insert(4, 400);
        assert!(!parent.ptr_eq(&child));
        assert_eq!(parent.get(&2), Some(&200));
        assert_eq!(parent.get(&4), None);
        assert_eq!(child.get(&2), Some(&222));
        assert_eq!(child.get(&4), Some(&400));

        let mut set_parent: Set<u32> = Set::new();
        set_parent.insert(10);
        set_parent.insert(20);
        let mut set_child = set_parent.clone();
        assert!(
            set_parent.ptr_eq(&set_child),
            "cloning Set must share underlying Arc in O(1)"
        );
        set_child.insert(30);
        assert!(!set_parent.ptr_eq(&set_child));
        assert!(!set_parent.contains(&30));
        assert!(set_child.contains(&30));
    }
}
