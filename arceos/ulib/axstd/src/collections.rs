//! Collection types, extending `alloc::collections` with [`HashMap`].

pub use alloc::collections::*;

pub mod hash_map {
    //! A hash map implemented with open addressing and linear probing.

    use alloc::vec;
    use alloc::vec::Vec;
    use core::borrow::Borrow;
    use core::fmt;
    use core::hash::{BuildHasher, Hash, Hasher};
    use core::ops::Index;

    const MIN_CAPACITY: usize = 16;

    /// A simple deterministic [`Hasher`] using FNV-1a with a SplitMix64 finalizer.
    #[derive(Clone, Debug)]
    pub struct DefaultHasher {
        state: u64,
    }

    impl DefaultHasher {
        /// Creates a new [`DefaultHasher`].
        pub const fn new() -> Self {
            Self {
                state: 0xcbf2_9ce4_8422_2325,
            }
        }
    }

    impl Default for DefaultHasher {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Hasher for DefaultHasher {
        fn write(&mut self, bytes: &[u8]) {
            for &b in bytes {
                self.state ^= b as u64;
                self.state = self.state.wrapping_mul(0x0100_0000_01b3);
            }
        }

        fn finish(&self) -> u64 {
            let mut z = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }
    }

    /// Default [`BuildHasher`] for [`HashMap`].
    #[derive(Clone, Copy, Debug, Default)]
    pub struct RandomState;

    impl BuildHasher for RandomState {
        type Hasher = DefaultHasher;

        fn build_hasher(&self) -> Self::Hasher {
            DefaultHasher::new()
        }
    }

    /// A hash map implemented with linear probing and backward-shift deletion.
    pub struct HashMap<K, V, S = RandomState> {
        buckets: Vec<Option<(K, V)>>,
        len: usize,
        hash_builder: S,
    }

    impl<K, V> HashMap<K, V, RandomState> {
        /// Creates an empty `HashMap`.
        pub const fn new() -> Self {
            Self {
                buckets: Vec::new(),
                len: 0,
                hash_builder: RandomState,
            }
        }

        /// Creates an empty `HashMap` with at least the specified capacity.
        pub fn with_capacity(capacity: usize) -> Self {
            Self::with_capacity_and_hasher(capacity, RandomState)
        }
    }

    impl<K, V, S> HashMap<K, V, S> {
        /// Creates an empty `HashMap` which will use the given hash builder to hash keys.
        pub const fn with_hasher(hash_builder: S) -> Self {
            Self {
                buckets: Vec::new(),
                len: 0,
                hash_builder,
            }
        }

        /// Creates an empty `HashMap` with at least the specified capacity, using `hash_builder`.
        pub fn with_capacity_and_hasher(capacity: usize, hash_builder: S) -> Self {
            if capacity == 0 {
                return Self::with_hasher(hash_builder);
            }
            let cap = Self::target_buckets(capacity);
            let mut buckets = Vec::with_capacity(cap);
            buckets.resize_with(cap, || None);
            Self {
                buckets,
                len: 0,
                hash_builder,
            }
        }

        fn target_buckets(min_items: usize) -> usize {
            let needed = min_items.saturating_mul(4).div_ceil(3).max(MIN_CAPACITY);
            needed.next_power_of_two()
        }

        /// Returns the number of elements in the map.
        pub fn len(&self) -> usize {
            self.len
        }

        /// Returns `true` if the map contains no elements.
        pub fn is_empty(&self) -> bool {
            self.len == 0
        }

        /// Returns the number of elements the map can hold without reallocating.
        pub fn capacity(&self) -> usize {
            (self.buckets.len() * 3) / 4
        }

        /// Clears the map, removing all key-value pairs.
        pub fn clear(&mut self) {
            for slot in &mut self.buckets {
                *slot = None;
            }
            self.len = 0;
        }

        /// An iterator visiting all key-value pairs in arbitrary order.
        pub fn iter(&self) -> Iter<'_, K, V> {
            Iter {
                inner: self.buckets.iter(),
            }
        }

        /// An iterator visiting all key-value pairs in arbitrary order, with mutable references to the values.
        pub fn iter_mut(&mut self) -> IterMut<'_, K, V> {
            IterMut {
                inner: self.buckets.iter_mut(),
            }
        }

        /// An iterator visiting all keys in arbitrary order.
        pub fn keys(&self) -> impl Iterator<Item = &K> {
            self.iter().map(|(k, _)| k)
        }

        /// An iterator visiting all values in arbitrary order.
        pub fn values(&self) -> impl Iterator<Item = &V> {
            self.iter().map(|(_, v)| v)
        }
    }

    impl<K, V, S> HashMap<K, V, S>
    where
        K: Eq + Hash,
        S: BuildHasher,
    {
        fn bucket_index<Q: Hash + ?Sized>(&self, key: &Q) -> usize {
            let mut hasher = self.hash_builder.build_hasher();
            key.hash(&mut hasher);
            (hasher.finish() as usize) & (self.buckets.len() - 1)
        }

        fn find_slot<Q>(&self, key: &Q) -> Option<usize>
        where
            K: Borrow<Q>,
            Q: Eq + Hash + ?Sized,
        {
            if self.buckets.is_empty() {
                return None;
            }
            let mask = self.buckets.len() - 1;
            let mut idx = self.bucket_index(key);
            while let Some((ref k, _)) = self.buckets[idx] {
                if k.borrow() == key {
                    return Some(idx);
                }
                idx = (idx + 1) & mask;
            }
            None
        }

        fn reserve_for_insert(&mut self) {
            if self.buckets.is_empty() {
                let cap = MIN_CAPACITY;
                self.buckets.resize_with(cap, || None);
                return;
            }
            if (self.len + 1) * 4 > self.buckets.len() * 3 {
                let new_cap = (self.buckets.len() * 2).max(MIN_CAPACITY);
                let old_buckets = core::mem::replace(&mut self.buckets, {
                    let mut v = Vec::with_capacity(new_cap);
                    v.resize_with(new_cap, || None);
                    v
                });
                let mask = new_cap - 1;
                for entry in old_buckets.into_iter().flatten() {
                    let mut idx = self.bucket_index(&entry.0);
                    while self.buckets[idx].is_some() {
                        idx = (idx + 1) & mask;
                    }
                    self.buckets[idx] = Some(entry);
                }
            }
        }

        /// Inserts a key-value pair into the map.
        pub fn insert(&mut self, key: K, value: V) -> Option<V> {
            self.reserve_for_insert();
            let mask = self.buckets.len() - 1;
            let mut idx = self.bucket_index(&key);
            while let Some((ref k, ref mut v)) = self.buckets[idx] {
                if *k == key {
                    return Some(core::mem::replace(v, value));
                }
                idx = (idx + 1) & mask;
            }
            self.buckets[idx] = Some((key, value));
            self.len += 1;
            None
        }

        /// Returns a reference to the value corresponding to the key.
        pub fn get<Q>(&self, key: &Q) -> Option<&V>
        where
            K: Borrow<Q>,
            Q: Eq + Hash + ?Sized,
        {
            self.find_slot(key)
                .and_then(|idx| self.buckets[idx].as_ref().map(|(_, v)| v))
        }

        /// Returns a mutable reference to the value corresponding to the key.
        pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
        where
            K: Borrow<Q>,
            Q: Eq + Hash + ?Sized,
        {
            self.find_slot(key)
                .and_then(|idx| self.buckets[idx].as_mut().map(|(_, v)| v))
        }

        /// Returns `true` if the map contains a value for the specified key.
        pub fn contains_key<Q>(&self, key: &Q) -> bool
        where
            K: Borrow<Q>,
            Q: Eq + Hash + ?Sized,
        {
            self.find_slot(key).is_some()
        }

        /// Removes a key from the map, returning the value at the key if previously in the map.
        pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
        where
            K: Borrow<Q>,
            Q: Eq + Hash + ?Sized,
        {
            let idx = self.find_slot(key)?;
            let (_, value) = self.buckets[idx].take()?;
            self.len -= 1;

            let mask = self.buckets.len() - 1;
            let mut hole = idx;
            let mut curr = (idx + 1) & mask;
            while let Some((ref k, _)) = self.buckets[curr] {
                let ideal = self.bucket_index(k);
                let dist_curr = curr.wrapping_sub(ideal) & mask;
                let dist_hole = hole.wrapping_sub(ideal) & mask;
                if dist_hole < dist_curr {
                    self.buckets.swap(hole, curr);
                    hole = curr;
                }
                curr = (curr + 1) & mask;
            }
            Some(value)
        }
    }

    impl<K, V, S> Default for HashMap<K, V, S>
    where
        S: Default,
    {
        fn default() -> Self {
            Self::with_hasher(S::default())
        }
    }

    impl<K, V, S> Clone for HashMap<K, V, S>
    where
        K: Clone,
        V: Clone,
        S: Clone,
    {
        fn clone(&self) -> Self {
            Self {
                buckets: self.buckets.clone(),
                len: self.len,
                hash_builder: self.hash_builder.clone(),
            }
        }
    }

    impl<K, V, S> fmt::Debug for HashMap<K, V, S>
    where
        K: fmt::Debug,
        V: fmt::Debug,
    {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_map().entries(self.iter()).finish()
        }
    }

    impl<K, Q, V, S> Index<&Q> for HashMap<K, V, S>
    where
        K: Eq + Hash + Borrow<Q>,
        Q: Eq + Hash + ?Sized,
        S: BuildHasher,
    {
        type Output = V;

        fn index(&self, key: &Q) -> &Self::Output {
            self.get(key).expect("no entry found for key")
        }
    }

    impl<K, V, S> FromIterator<(K, V)> for HashMap<K, V, S>
    where
        K: Eq + Hash,
        S: BuildHasher + Default,
    {
        fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
            let iter = iter.into_iter();
            let (lower, _) = iter.size_hint();
            let mut map = Self::with_capacity_and_hasher(lower, S::default());
            for (k, v) in iter {
                map.insert(k, v);
            }
            map
        }
    }

    /// An iterator over the entries of a `HashMap`.
    pub struct Iter<'a, K, V> {
        inner: core::slice::Iter<'a, Option<(K, V)>>,
    }

    impl<'a, K, V> Iterator for Iter<'a, K, V> {
        type Item = (&'a K, &'a V);

        fn next(&mut self) -> Option<Self::Item> {
            for slot in &mut self.inner {
                if let Some((k, v)) = slot {
                    return Some((k, v));
                }
            }
            None
        }
    }

    /// A mutable iterator over the entries of a `HashMap`.
    pub struct IterMut<'a, K, V> {
        inner: core::slice::IterMut<'a, Option<(K, V)>>,
    }

    impl<'a, K, V> Iterator for IterMut<'a, K, V> {
        type Item = (&'a K, &'a mut V);

        fn next(&mut self) -> Option<Self::Item> {
            for slot in &mut self.inner {
                if let Some((k, v)) = slot {
                    return Some((k, v));
                }
            }
            None
        }
    }

    /// An owning iterator over the entries of a `HashMap`.
    pub struct IntoIter<K, V> {
        inner: vec::IntoIter<Option<(K, V)>>,
    }

    impl<K, V> Iterator for IntoIter<K, V> {
        type Item = (K, V);

        fn next(&mut self) -> Option<Self::Item> {
            for slot in &mut self.inner {
                if let Some(kv) = slot {
                    return Some(kv);
                }
            }
            None
        }
    }

    impl<'a, K, V, S> IntoIterator for &'a HashMap<K, V, S> {
        type Item = (&'a K, &'a V);
        type IntoIter = Iter<'a, K, V>;

        fn into_iter(self) -> Self::IntoIter {
            self.iter()
        }
    }

    impl<'a, K, V, S> IntoIterator for &'a mut HashMap<K, V, S> {
        type Item = (&'a K, &'a mut V);
        type IntoIter = IterMut<'a, K, V>;

        fn into_iter(self) -> Self::IntoIter {
            self.iter_mut()
        }
    }

    impl<K, V, S> IntoIterator for HashMap<K, V, S> {
        type Item = (K, V);
        type IntoIter = IntoIter<K, V>;

        fn into_iter(self) -> Self::IntoIter {
            IntoIter {
                inner: self.buckets.into_iter(),
            }
        }
    }
}

pub use hash_map::HashMap;
