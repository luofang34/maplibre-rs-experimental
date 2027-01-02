//! Ordered map stored as parallel sorted vectors to avoid `BTreeMap` monomorphization bloat
//! for maps of up to some thousands of small keys.

use std::{borrow::Borrow, fmt};

/// Position of `key` in sorted `keys`, or the insertion index that preserves order.
#[inline(never)]
fn search<K: Borrow<Q>, Q: Ord + ?Sized>(keys: &[K], key: &Q) -> Result<usize, usize> {
    match keys.last() {
        None => return Err(0),
        Some(last) if last.borrow() < key => return Err(keys.len()),
        _ => {}
    }
    keys.binary_search_by(|k| k.borrow().cmp(key))
}

/// Ordered map kept as sorted parallel vectors of keys and values.
///
/// Lookup searches only the key slice via a non-value-generic binary search so code size scales
/// with distinct key types instead of `(K, V)` pairs. An insertion or removal moves the entries
/// after it, so this suits maps that stay small, or that are read far more often than changed.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct VecMap<K, V> {
    keys: Vec<K>,
    values: Vec<V>,
}

/// Borrowing iterator over `(&K, &V)` entries in key order.
pub type Iter<'a, K, V> = std::iter::Zip<std::slice::Iter<'a, K>, std::slice::Iter<'a, V>>;
/// Mutably borrowing iterator over `(&K, &mut V)` entries in key order.
pub type IterMut<'a, K, V> = std::iter::Zip<std::slice::Iter<'a, K>, std::slice::IterMut<'a, V>>;
/// Owning iterator over `(K, V)` entries in key order.
pub type IntoIter<K, V> = std::iter::Zip<std::vec::IntoIter<K>, std::vec::IntoIter<V>>;

impl<K, V> Default for VecMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Debug for VecMap<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<K, V> VecMap<K, V> {
    /// Creates an empty map with zero heap allocations.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            keys: Vec::new(),
            values: Vec::new(),
        }
    }

    /// Creates an empty map with space reserved for at least `capacity` entries.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            keys: Vec::with_capacity(capacity),
            values: Vec::with_capacity(capacity),
        }
    }

    /// Number of entries currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether the map holds no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Removes every entry while retaining allocated capacity.
    pub fn clear(&mut self) {
        self.keys.clear();
        self.values.clear();
    }

    /// Iterates `(&K, &V)` in key order.
    pub fn iter(&self) -> Iter<'_, K, V> {
        self.keys.iter().zip(self.values.iter())
    }

    /// Iterates `(&K, &mut V)` in key order.
    pub fn iter_mut(&mut self) -> IterMut<'_, K, V> {
        self.keys.iter().zip(self.values.iter_mut())
    }

    /// Iterates keys in sorted order.
    pub fn keys(&self) -> std::slice::Iter<'_, K> {
        self.keys.iter()
    }

    /// Iterates shared references to values in key order.
    pub fn values(&self) -> std::slice::Iter<'_, V> {
        self.values.iter()
    }

    /// Iterates mutable references to values in key order.
    pub fn values_mut(&mut self) -> std::slice::IterMut<'_, V> {
        self.values.iter_mut()
    }

    /// Consumes the map and yields values in key order.
    #[must_use]
    pub fn into_values(self) -> std::vec::IntoIter<V> {
        self.values.into_iter()
    }

    /// Retains only the entries for which `keep` returns `true`, visiting entries in key order.
    pub fn retain(&mut self, mut keep: impl FnMut(&K, &mut V) -> bool) {
        let mut kept = 0;
        let len = self.keys.len().min(self.values.len());
        for i in 0..len {
            let should_keep = match (self.keys.get(i), self.values.get_mut(i)) {
                (Some(key), Some(value)) => keep(key, value),
                _ => false,
            };
            if should_keep {
                if kept != i {
                    self.keys.swap(kept, i);
                    self.values.swap(kept, i);
                }
                kept += 1;
            }
        }
        self.keys.truncate(kept);
        self.values.truncate(kept);
    }
}

impl<K: Ord, V> VecMap<K, V> {
    fn search<Q: Ord + ?Sized>(&self, key: &Q) -> Result<usize, usize>
    where
        K: Borrow<Q>,
    {
        search(&self.keys, key)
    }

    fn insert_at(&mut self, index: usize, key: K, value: V) {
        if index >= self.keys.len() {
            self.keys.push(key);
            self.values.push(value);
        } else {
            self.keys.insert(index, key);
            self.values.insert(index, value);
        }
    }

    /// Borrows the value stored under `key`, if present.
    pub fn get<Q: Ord + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        let i = self.search(key).ok()?;
        self.values.get(i)
    }

    /// Mutably borrows the value stored under `key`, if present.
    pub fn get_mut<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
    {
        let i = self.search(key).ok()?;
        self.values.get_mut(i)
    }

    /// Whether `key` is present in the map.
    pub fn contains_key<Q: Ord + ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.search(key).is_ok()
    }

    /// Iterates the entries whose keys lie in `first..=last`, in key order.
    pub fn range(&self, first: &K, last: &K) -> Iter<'_, K, V> {
        let start = self.keys.partition_point(|key| key < first);
        let end = self.keys.partition_point(|key| key <= last);
        let keys = self.keys.get(start..end).unwrap_or_default();
        let values = self.values.get(start..end).unwrap_or_default();
        keys.iter().zip(values)
    }

    /// Inserts or replaces `value` under `key`, keeping the existing key instance on replace.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self.search(&key) {
            Ok(i) => self
                .values
                .get_mut(i)
                .map(|slot| std::mem::replace(slot, value)),
            Err(i) => {
                self.insert_at(i, key, value);
                None
            }
        }
    }

    /// Removes `key` and returns its value, if present.
    pub fn remove<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        self.remove_entry(key).map(|(_, value)| value)
    }

    /// Removes `key` and returns the removed `(key, value)` pair, if present.
    pub fn remove_entry<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<(K, V)>
    where
        K: Borrow<Q>,
    {
        let i = self.search(key).ok()?;
        if i >= self.keys.len() || i >= self.values.len() {
            return None;
        }
        Some((self.keys.remove(i), self.values.remove(i)))
    }

    /// Looks up `key`, inserting `init()` when absent, and runs `update` on its value without
    /// panicking or allocating a `BTreeMap` entry type.
    pub fn upsert_with<R>(
        &mut self,
        key: K,
        init: impl FnOnce() -> V,
        update: impl FnOnce(&mut V) -> R,
    ) -> R {
        match self.search(&key) {
            Ok(i) => {
                if let Some(slot) = self.values.get_mut(i) {
                    return update(slot);
                }
                let mut value = init();
                let out = update(&mut value);
                self.insert_at(i.min(self.keys.len()), key, value);
                out
            }
            Err(i) => {
                let mut value = init();
                let out = update(&mut value);
                self.insert_at(i, key, value);
                out
            }
        }
    }
}

impl<K: Ord, V> Extend<(K, V)> for VecMap<K, V> {
    fn extend<I: IntoIterator<Item = (K, V)>>(&mut self, iter: I) {
        let iter = iter.into_iter();
        let (additional, _) = iter.size_hint();
        self.keys.reserve(additional);
        self.values.reserve(additional);
        for (key, value) in iter {
            self.insert(key, value);
        }
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for VecMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = Self::new();
        map.extend(iter);
        map
    }
}

impl<K, V> IntoIterator for VecMap<K, V> {
    type Item = (K, V);
    type IntoIter = IntoIter<K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.keys.into_iter().zip(self.values)
    }
}

impl<'a, K, V> IntoIterator for &'a VecMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = Iter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, K, V> IntoIterator for &'a mut VecMap<K, V> {
    type Item = (&'a K, &'a mut V);
    type IntoIter = IterMut<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::VecMap;

    #[test]
    fn maintains_sorted_order_and_replaces_in_place() {
        let mut map = VecMap::new();
        assert!(map.is_empty());
        assert_eq!(map.insert("charlie".to_owned(), 3), None);
        assert_eq!(map.insert("alpha".to_owned(), 1), None);
        assert_eq!(map.insert("bravo".to_owned(), 2), None);
        assert_eq!(map.insert("bravo".to_owned(), 20), Some(2));
        assert_eq!(map.len(), 3);
        assert_eq!(map.get("alpha"), Some(&1));
        assert_eq!(map.get("bravo"), Some(&20));
        assert_eq!(map.get("delta"), None);
        assert!(map.contains_key("charlie"));

        let ordered: Vec<_> = map.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(ordered, vec![("alpha", 1), ("bravo", 20), ("charlie", 3)]);
    }

    #[test]
    fn supports_get_mut_remove_retain_and_upsert() {
        let mut map: VecMap<String, Vec<u32>> = VecMap::with_capacity(2);
        let first = map.upsert_with(
            "b".to_owned(),
            || vec![1],
            |values| {
                values.push(2);
                values.len()
            },
        );
        assert_eq!(first, 2);
        let second = map.upsert_with("b".to_owned(), Vec::new, |values| {
            values.push(3);
            values.len()
        });
        assert_eq!(second, 3);
        map.upsert_with("a".to_owned(), Vec::new, |values| values.push(10));
        map.upsert_with("c".to_owned(), Vec::new, |values| values.push(20));

        if let Some(vals) = map.get_mut("a") {
            vals.push(11);
        }
        assert_eq!(map.remove("a"), Some(vec![10, 11]));
        assert_eq!(map.remove("missing"), None);

        map.retain(|key, values| key == "b" && values.len() == 3);
        assert_eq!(map.len(), 1);
        assert_eq!(map.into_values().collect::<Vec<_>>(), vec![vec![1, 2, 3]]);
    }

    #[test]
    fn range_includes_both_ends_and_is_empty_outside_the_keys() {
        let map: VecMap<u32, &str> = [(10, "a"), (20, "b"), (30, "c")].into_iter().collect();
        let keys = |first, last| {
            map.range(&first, &last)
                .map(|(k, _)| *k)
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(10, 20), [10, 20]);
        assert_eq!(keys(11, 29), [20]);
        assert_eq!(keys(0, 9), []);
        assert_eq!(keys(21, 29), []);
        assert_eq!(keys(31, u32::MAX), []);
        assert_eq!(keys(30, 10), []);
        assert_eq!(VecMap::<u32, u32>::new().range(&0, &9).count(), 0);
    }

    #[test]
    fn collects_and_iterates_owned_entries_in_order() {
        let map: VecMap<u32, &str> = [(3, "c"), (1, "a"), (2, "b")].into_iter().collect();
        let pairs: Vec<_> = map.into_iter().collect();
        assert_eq!(pairs, vec![(1, "a"), (2, "b"), (3, "c")]);
    }
}
