//! .NET's `Dictionary` and `HashSet` enumeration order. The original translator iterates both, and that order decides SPIR-V ids, so every
//! collection it enumerates has to be one of these.
//!
//! The rule: entries live in slots in insertion order; a removal frees its slot, and the next new key takes the slot freed last.
//! `clear` starts over. Setting the value of a present key keeps its slot.

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;

/// `Dictionary<K, V>`. A clone keeps the holes and the free list (the C# copies no set or dictionary, so nothing depends on the other choice).
#[derive(Clone)]
pub struct NetMap<K, V> {
    slots: Vec<Option<(K, V)>>,
    free: Vec<usize>,
    // Only ever looked up: std's iteration order must not leak out.
    index: HashMap<K, usize>,
}

impl<K: Hash + Eq + Clone, V> NetMap<K, V> {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            index: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.index.contains_key(key)
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        let slot = *self.index.get(key)?;
        self.slots[slot].as_ref().map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        let slot = *self.index.get(key)?;
        self.slots[slot].as_mut().map(|(_, v)| v)
    }

    /// The C#'s `map[key] = value`. Returns the value replaced.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        if let Some(present) = self.get_mut(&key) {
            return Some(std::mem::replace(present, value));
        }
        self.push(key, value);
        None
    }

    /// The C#'s `TryAdd`: a present key keeps its value.
    pub fn try_add(&mut self, key: K, value: V) -> bool {
        let new = !self.index.contains_key(&key);
        if new {
            self.push(key, value);
        }
        new
    }

    fn push(&mut self, key: K, value: V) {
        let slot = match self.free.pop() {
            Some(slot) => slot,
            None => {
                self.slots.push(None);
                self.slots.len() - 1
            }
        };
        self.index.insert(key.clone(), slot);
        self.slots[slot] = Some((key, value));
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        let slot = self.index.remove(key)?;
        self.free.push(slot);
        self.slots[slot].take().map(|(_, v)| v)
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.free.clear();
        self.index.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.slots.iter().flatten().map(|(k, v)| (k, v))
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, v)| v)
    }
}

impl<K: Hash + Eq + Clone, V> Default for NetMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Hash + Eq + Clone + fmt::Debug, V: fmt::Debug> fmt::Debug for NetMap<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// `HashSet<T>`.
#[derive(Clone)]
pub struct NetSet<T>(NetMap<T, ()>);

impl<T: Hash + Eq + Clone> NetSet<T> {
    pub fn new() -> Self {
        Self(NetMap::new())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, value: &T) -> bool {
        self.0.contains_key(value)
    }

    /// `Add`: false when the value was there.
    pub fn insert(&mut self, value: T) -> bool {
        self.0.try_add(value, ())
    }

    pub fn remove(&mut self, value: &T) -> bool {
        self.0.remove(value).is_some()
    }

    pub fn clear(&mut self) {
        self.0.clear()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.0.keys()
    }
}

impl<T: Hash + Eq + Clone> Default for NetSet<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// `UnionWith`.
impl<T: Hash + Eq + Clone> Extend<T> for NetSet<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, values: I) {
        for value in values {
            self.insert(value);
        }
    }
}

impl<T: Hash + Eq + Clone> FromIterator<T> for NetSet<T> {
    fn from_iter<I: IntoIterator<Item = T>>(values: I) -> Self {
        let mut set = Self::new();
        set.extend(values);
        set
    }
}

impl<T: Hash + Eq + Clone + fmt::Debug> fmt::Debug for NetSet<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}
