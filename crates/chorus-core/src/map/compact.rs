//! The web core's ordered map: entries in a plain `Vec`, and an index of where they are in key
//! order. The index ([`Order`]) knows nothing about the types, so its search, insert, split,
//! remove and iterate code exists once for every map; what is left per type is a comparison
//! and moving one entry.
//!
//! New entries go at the end of the `Vec` and a removed one is replaced by the last, so no
//! operation shifts entries. The index is cut into chunks, so an insert in the middle of a large
//! map moves a few hundred numbers, not all of them. A map filled in key order (most are: they come
//! from sorted JSON or from ids, which sort by time) needs no index at all.

use std::borrow::Borrow;
use std::cmp::Ordering;
use std::fmt;
use std::marker::PhantomData;
use std::ops::{Bound, Index, RangeBounds};

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, Serializer};

/// The most slots one chunk of the index holds. Tests take few, so that small maps have many chunks.
const CHUNK: usize = if cfg!(test) { 4 } else { 512 };

/// Where the entries are, in key order.
#[derive(Clone, Default)]
struct Order {
    len: usize,
    /// The slots, in key order; no chunk is empty. No chunks at all: the entries themselves are in
    /// key order.
    chunks: Vec<Vec<u32>>,
}

/// A place in the order: the entry `at` in `chunk`. Without chunks, `at` is the slot itself.
/// One past the end of a chunk is the same place as the start of the next.
#[derive(Clone, Copy, Default)]
struct Pos {
    chunk: usize,
    at: usize,
}

impl Order {
    const fn new() -> Order {
        Order { len: 0, chunks: Vec::new() }
    }

    fn slot(&self, p: Pos) -> usize {
        match self.chunks.get(p.chunk) {
            Some(c) => c[p.at] as usize,
            None => p.at,
        }
    }

    /// Where the entry is that compares equal, or where it would go. `cmp` compares the entry in a
    /// slot with what is looked for.
    #[inline(never)]
    fn search(&self, cmp: &mut dyn FnMut(usize) -> Ordering) -> Result<Pos, Pos> {
        // the first chunk whose last entry is not before it; after them all, the end of the last
        let (mut lo, mut hi) = (0, self.chunks.len().saturating_sub(1));
        while lo < hi {
            let mid = (lo + hi) / 2;
            match cmp(self.slot(Pos { chunk: mid, at: self.chunks[mid].len() - 1 })) {
                Ordering::Less => lo = mid + 1,
                _ => hi = mid,
            }
        }
        let chunk = lo;
        let (mut lo, mut hi) = (0, self.chunks.get(chunk).map_or(self.len, Vec::len));
        while lo < hi {
            let at = (lo + hi) / 2;
            match cmp(self.slot(Pos { chunk, at })) {
                Ordering::Less => lo = at + 1,
                Ordering::Equal => return Ok(Pos { chunk, at }),
                Ordering::Greater => hi = at,
            }
        }
        Err(Pos { chunk, at: lo })
    }

    /// How many entries come before a place.
    fn rank(&self, p: Pos) -> usize {
        self.chunks.iter().take(p.chunk).map(Vec::len).sum::<usize>() + p.at
    }

    /// Makes the index, for a map whose entries were in key order until now. The place is one of an
    /// entry, not the end.
    fn index(&mut self, p: Pos) -> Pos {
        if !self.chunks.is_empty() {
            return p;
        }
        let slots: Vec<u32> = (0..self.len as u32).collect();
        self.chunks = slots.chunks(CHUNK / 2).map(<[u32]>::to_vec).collect();
        Pos { chunk: p.at / (CHUNK / 2), at: p.at % (CHUNK / 2) }
    }

    /// Puts the entry that was just added, in the last slot, at a place [`search`](Self::search) gave.
    #[inline(never)]
    fn insert(&mut self, p: Pos) {
        let slot = self.len as u32;
        if self.chunks.is_empty() && p.at == self.len {
            self.len += 1;
            return;
        }
        let Pos { chunk, at } = self.index(p);
        self.len += 1;
        let c = &mut self.chunks[chunk];
        c.insert(at, slot);
        if c.len() > CHUNK {
            let rest = c.split_off(CHUNK / 2);
            self.chunks.insert(chunk + 1, rest);
        }
    }

    /// Takes the entry at a place out of the order and gives its slot. The caller moves the last entry
    /// into that slot and says so with [`moved`](Self::moved).
    #[inline(never)]
    fn remove(&mut self, p: Pos) -> usize {
        if self.chunks.is_empty() && p.at + 1 == self.len {
            self.len -= 1;
            return self.len;
        }
        let Pos { chunk, at } = self.index(p);
        self.len -= 1;
        let slot = self.chunks[chunk].remove(at);
        if self.chunks[chunk].is_empty() {
            self.chunks.remove(chunk);
        }
        slot as usize
    }

    /// The entry at a place is in another slot now.
    fn moved(&mut self, p: Pos, slot: usize) {
        self.chunks[p.chunk][p.at] = slot as u32;
    }

    /// The swaps that put the entries themselves in key order, for a caller that makes them at once:
    /// the index is gone after this.
    fn unwind(&mut self) -> Vec<(usize, usize)> {
        crate::sort::swaps(std::mem::take(&mut self.chunks).concat())
    }

    fn walk(&self) -> Walk<'_> {
        let back = match self.chunks.len() {
            0 => Pos { chunk: 0, at: self.len },
            chunk => Pos { chunk, at: 0 },
        };
        Walk { order: self, front: Pos::default(), back, left: self.len }
    }
}

/// The slots between two places, in key order, from either end.
#[derive(Clone)]
struct Walk<'a> {
    order: &'a Order,
    front: Pos,
    back: Pos,
    left: usize,
}

impl Walk<'_> {
    /// Counts what is left between the two ends.
    #[inline(never)]
    fn measure(&mut self) {
        self.left = self.order.rank(self.back).saturating_sub(self.order.rank(self.front));
    }

    #[inline(never)]
    fn next(&mut self) -> Option<usize> {
        self.left = self.left.checked_sub(1)?;
        if self.order.chunks.get(self.front.chunk).is_some_and(|c| self.front.at == c.len()) {
            self.front = Pos { chunk: self.front.chunk + 1, at: 0 };
        }
        let slot = self.order.slot(self.front);
        self.front.at += 1;
        Some(slot)
    }

    #[inline(never)]
    fn next_back(&mut self) -> Option<usize> {
        self.left = self.left.checked_sub(1)?;
        if self.back.at == 0 {
            let chunk = self.back.chunk - 1;
            self.back = Pos { chunk, at: self.order.chunks[chunk].len() };
        }
        self.back.at -= 1;
        Some(self.order.slot(self.back))
    }
}

/// `BTreeMap`, compact on wasm ([`crate::map`]).
pub struct Map<K, V> {
    entries: Vec<(K, V)>,
    order: Order,
}

impl<K, V> Map<K, V> {
    pub const fn new() -> Self {
        Map { entries: Vec::new(), order: Order::new() }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Map::new();
    }

    pub fn iter(&self) -> Iter<'_, K, V> {
        Iter { entries: &self.entries, walk: self.order.walk() }
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &K> + ExactSizeIterator + Clone {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &V> + ExactSizeIterator + Clone {
        self.iter().map(|(_, v)| v)
    }

    pub fn iter_mut(&mut self) -> IterMut<'_, K, V> {
        self.in_order();
        IterMut(self.entries.iter_mut())
    }

    pub fn values_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut V> + ExactSizeIterator {
        self.iter_mut().map(|(_, v)| v)
    }

    pub fn into_keys(self) -> impl DoubleEndedIterator<Item = K> + ExactSizeIterator {
        self.into_iter().map(|(k, _)| k)
    }

    pub fn into_values(self) -> impl DoubleEndedIterator<Item = V> + ExactSizeIterator {
        self.into_iter().map(|(_, v)| v)
    }

    pub fn first_key_value(&self) -> Option<(&K, &V)> {
        self.iter().next()
    }

    pub fn last_key_value(&self) -> Option<(&K, &V)> {
        self.iter().next_back()
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&K, &mut V) -> bool) {
        self.in_order();
        self.entries.retain_mut(|(k, v)| keep(k, v));
        self.order.len = self.entries.len();
    }

    /// Puts the entries themselves in key order.
    fn in_order(&mut self) {
        if !self.order.chunks.is_empty() {
            for (a, b) in self.order.unwind() {
                self.entries.swap(a, b);
            }
        }
    }
}

impl<K: Ord, V> Map<K, V> {
    fn find<Q: Ord + ?Sized>(&self, key: &Q) -> Result<Pos, Pos>
    where
        K: Borrow<Q>,
    {
        self.order.search(&mut |slot| self.entries[slot].0.borrow().cmp(key))
    }

    /// Puts a new entry at the place [`find`](Self::find) gave and returns its slot.
    fn put(&mut self, at: Pos, key: K, value: V) -> usize {
        self.order.insert(at);
        self.entries.push((key, value));
        self.entries.len() - 1
    }

    fn take_at(&mut self, at: Pos) -> (K, V) {
        let slot = self.order.remove(at);
        let last = self.entries.len() - 1;
        if slot != last {
            // the last entry fills the gap
            let Ok(p) = self.find(&self.entries[last].0) else { unreachable!("an entry is in its map") };
            self.order.moved(p, slot);
        }
        self.entries.swap_remove(slot)
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self.find(&key) {
            Ok(p) => {
                let slot = self.order.slot(p);
                Some(std::mem::replace(&mut self.entries[slot].1, value))
            }
            Err(p) => {
                self.put(p, key, value);
                None
            }
        }
    }

    pub fn entry(&mut self, key: K) -> Entry<'_, K, V> {
        match self.find(&key) {
            Ok(at) => Entry::Occupied(OccupiedEntry { map: self, at }),
            Err(at) => Entry::Vacant(VacantEntry { map: self, at, key }),
        }
    }

    pub fn get_key_value<Q: Ord + ?Sized>(&self, key: &Q) -> Option<(&K, &V)>
    where
        K: Borrow<Q>,
    {
        let (k, v) = &self.entries[self.order.slot(self.find(key).ok()?)];
        Some((k, v))
    }

    pub fn get<Q: Ord + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.get_key_value(key).map(|(_, v)| v)
    }

    pub fn get_mut<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
    {
        let slot = self.order.slot(self.find(key).ok()?);
        Some(&mut self.entries[slot].1)
    }

    pub fn contains_key<Q: Ord + ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.find(key).is_ok()
    }

    pub fn remove_entry<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<(K, V)>
    where
        K: Borrow<Q>,
    {
        let at = self.find(key).ok()?;
        Some(self.take_at(at))
    }

    pub fn remove<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        self.remove_entry(key).map(|(_, v)| v)
    }

    /// A range that ends before it starts is empty (`BTreeMap` panics).
    pub fn range<Q: Ord + ?Sized>(&self, range: impl RangeBounds<Q>) -> Iter<'_, K, V>
    where
        K: Borrow<Q>,
    {
        // the place before a bound's key, or past it
        let place = |bound: &Q, past: bool| {
            let side = if past { Ordering::Less } else { Ordering::Greater };
            self.order.search(&mut |slot| self.entries[slot].0.borrow().cmp(bound).then(side)).unwrap_or_else(|p| p)
        };
        let mut walk = self.order.walk();
        match range.start_bound() {
            Bound::Unbounded => {}
            Bound::Included(b) => walk.front = place(b, false),
            Bound::Excluded(b) => walk.front = place(b, true),
        }
        match range.end_bound() {
            Bound::Unbounded => {}
            Bound::Included(b) => walk.back = place(b, true),
            Bound::Excluded(b) => walk.back = place(b, false),
        }
        walk.measure();
        Iter { entries: &self.entries, walk }
    }
}

pub struct Iter<'a, K, V> {
    entries: &'a [(K, V)],
    walk: Walk<'a>,
}

impl<K, V> Clone for Iter<'_, K, V> {
    fn clone(&self) -> Self {
        Iter { entries: self.entries, walk: self.walk.clone() }
    }
}

impl<'a, K, V> Iterator for Iter<'a, K, V> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        let (k, v) = &self.entries[self.walk.next()?];
        Some((k, v))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.walk.left, Some(self.walk.left))
    }
}

impl<K, V> DoubleEndedIterator for Iter<'_, K, V> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let (k, v) = &self.entries[self.walk.next_back()?];
        Some((k, v))
    }
}

impl<K, V> ExactSizeIterator for Iter<'_, K, V> {}

pub struct IterMut<'a, K, V>(std::slice::IterMut<'a, (K, V)>);

impl<'a, K, V> Iterator for IterMut<'a, K, V> {
    type Item = (&'a K, &'a mut V);

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|(k, v)| (&*k, v))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<K, V> DoubleEndedIterator for IterMut<'_, K, V> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(|(k, v)| (&*k, v))
    }
}

impl<K, V> ExactSizeIterator for IterMut<'_, K, V> {}

pub enum Entry<'a, K, V> {
    Vacant(VacantEntry<'a, K, V>),
    Occupied(OccupiedEntry<'a, K, V>),
}

pub struct VacantEntry<'a, K, V> {
    map: &'a mut Map<K, V>,
    at: Pos,
    key: K,
}

pub struct OccupiedEntry<'a, K, V> {
    map: &'a mut Map<K, V>,
    at: Pos,
}

impl<'a, K: Ord, V> Entry<'a, K, V> {
    pub fn or_insert_with(self, value: impl FnOnce() -> V) -> &'a mut V {
        match self {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(value()),
        }
    }

    pub fn or_insert(self, value: V) -> &'a mut V {
        self.or_insert_with(|| value)
    }

    pub fn or_default(self) -> &'a mut V
    where
        V: Default,
    {
        self.or_insert_with(V::default)
    }

    pub fn and_modify(mut self, change: impl FnOnce(&mut V)) -> Self {
        if let Entry::Occupied(e) = &mut self {
            change(e.get_mut());
        }
        self
    }

    pub fn key(&self) -> &K {
        match self {
            Entry::Occupied(e) => e.key(),
            Entry::Vacant(e) => &e.key,
        }
    }
}

impl<'a, K: Ord, V> VacantEntry<'a, K, V> {
    pub fn insert(self, value: V) -> &'a mut V {
        let slot = self.map.put(self.at, self.key, value);
        &mut self.map.entries[slot].1
    }
}

impl<'a, K: Ord, V> OccupiedEntry<'a, K, V> {
    fn slot(&self) -> usize {
        self.map.order.slot(self.at)
    }

    pub fn key(&self) -> &K {
        &self.map.entries[self.slot()].0
    }

    pub fn get(&self) -> &V {
        &self.map.entries[self.slot()].1
    }

    pub fn get_mut(&mut self) -> &mut V {
        let slot = self.slot();
        &mut self.map.entries[slot].1
    }

    pub fn into_mut(self) -> &'a mut V {
        let slot = self.slot();
        &mut self.map.entries[slot].1
    }

    pub fn insert(&mut self, value: V) -> V {
        std::mem::replace(self.get_mut(), value)
    }

    pub fn remove(self) -> V {
        self.map.take_at(self.at).1
    }
}

impl<K, V> Default for Map<K, V> {
    fn default() -> Self {
        Map::new()
    }
}

impl<K: Clone, V: Clone> Clone for Map<K, V> {
    fn clone(&self) -> Self {
        Map { entries: self.entries.clone(), order: self.order.clone() }
    }
}

impl<K: PartialEq, V: PartialEq> PartialEq for Map<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().zip(other).all(|(a, b)| a == b)
    }
}

impl<K: Eq, V: Eq> Eq for Map<K, V> {}

impl<K: PartialOrd, V: PartialOrd> PartialOrd for Map<K, V> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        self.iter().partial_cmp(other.iter())
    }
}

impl<K: Ord, V: Ord> Ord for Map<K, V> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.iter().cmp(other.iter())
    }
}

impl<K: fmt::Debug, V: fmt::Debug> fmt::Debug for Map<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self).finish()
    }
}

impl<K: Borrow<Q> + Ord, Q: Ord + ?Sized, V> Index<&Q> for Map<K, V> {
    type Output = V;

    fn index(&self, key: &Q) -> &V {
        self.get(key).expect("no entry found for key")
    }
}

impl<K: Ord, V> Extend<(K, V)> for Map<K, V> {
    fn extend<I: IntoIterator<Item = (K, V)>>(&mut self, iter: I) {
        for (k, v) in iter {
            self.insert(k, v);
        }
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for Map<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = Map::new();
        map.extend(iter);
        map
    }
}

impl<K: Ord, V, const N: usize> From<[(K, V); N]> for Map<K, V> {
    fn from(entries: [(K, V); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl<K, V> IntoIterator for Map<K, V> {
    type Item = (K, V);
    type IntoIter = std::vec::IntoIter<(K, V)>;

    fn into_iter(mut self) -> Self::IntoIter {
        self.in_order();
        self.entries.into_iter()
    }
}

impl<'a, K, V> IntoIterator for &'a Map<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = Iter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, K, V> IntoIterator for &'a mut Map<K, V> {
    type Item = (&'a K, &'a mut V);
    type IntoIter = IterMut<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<K: Serialize, V: Serialize> Serialize for Map<K, V> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(self)
    }
}

impl<'de, K: Deserialize<'de> + Ord, V: Deserialize<'de>> Deserialize<'de> for Map<K, V> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Entries<K, V>(PhantomData<(K, V)>);

        impl<'de, K: Deserialize<'de> + Ord, V: Deserialize<'de>> Visitor<'de> for Entries<K, V> {
            type Value = Map<K, V>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut from: A) -> Result<Self::Value, A::Error> {
                let mut map = Map::new();
                while let Some((k, v)) = from.next_entry()? {
                    map.insert(k, v);
                }
                Ok(map)
            }
        }
        d.deserialize_map(Entries(PhantomData))
    }
}

/// `BTreeSet`, compact on wasm ([`crate::map`]).
pub struct Set<T>(Map<T, ()>);

impl<T> Set<T> {
    pub const fn new() -> Self {
        Set(Map::new())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn iter(&self) -> SetIter<'_, T> {
        SetIter(self.0.iter())
    }

    pub fn first(&self) -> Option<&T> {
        self.iter().next()
    }

    pub fn last(&self) -> Option<&T> {
        self.iter().next_back()
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        self.0.retain(|t, ()| keep(t));
    }
}

impl<T: Ord> Set<T> {
    /// Adds a value; false if it was there already.
    pub fn insert(&mut self, value: T) -> bool {
        self.0.insert(value, ()).is_none()
    }

    pub fn contains<Q: Ord + ?Sized>(&self, value: &Q) -> bool
    where
        T: Borrow<Q>,
    {
        self.0.contains_key(value)
    }

    pub fn get<Q: Ord + ?Sized>(&self, value: &Q) -> Option<&T>
    where
        T: Borrow<Q>,
    {
        self.0.get_key_value(value).map(|(t, ())| t)
    }

    pub fn take<Q: Ord + ?Sized>(&mut self, value: &Q) -> Option<T>
    where
        T: Borrow<Q>,
    {
        self.0.remove_entry(value).map(|(t, ())| t)
    }

    pub fn remove<Q: Ord + ?Sized>(&mut self, value: &Q) -> bool
    where
        T: Borrow<Q>,
    {
        self.0.remove(value).is_some()
    }

    pub fn range<Q: Ord + ?Sized>(&self, range: impl RangeBounds<Q>) -> SetIter<'_, T>
    where
        T: Borrow<Q>,
    {
        SetIter(self.0.range(range))
    }

    pub fn intersection<'a>(&'a self, other: &'a Set<T>) -> impl Iterator<Item = &'a T> + Clone {
        self.iter().filter(|t| other.contains(*t))
    }

    pub fn difference<'a>(&'a self, other: &'a Set<T>) -> impl Iterator<Item = &'a T> + Clone {
        self.iter().filter(|t| !other.contains(*t))
    }

    pub fn is_subset(&self, other: &Set<T>) -> bool {
        self.iter().all(|t| other.contains(t))
    }

    pub fn is_superset(&self, other: &Set<T>) -> bool {
        other.is_subset(self)
    }

    pub fn is_disjoint(&self, other: &Set<T>) -> bool {
        !self.iter().any(|t| other.contains(t))
    }
}

pub struct SetIter<'a, T>(Iter<'a, T, ()>);

impl<T> Clone for SetIter<'_, T> {
    fn clone(&self) -> Self {
        SetIter(self.0.clone())
    }
}

impl<'a, T> Iterator for SetIter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        self.0.next().map(|(t, ())| t)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<T> DoubleEndedIterator for SetIter<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(|(t, ())| t)
    }
}

impl<T> ExactSizeIterator for SetIter<'_, T> {}

pub struct SetIntoIter<T>(std::vec::IntoIter<(T, ())>);

impl<T> Iterator for SetIntoIter<T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        self.0.next().map(|(t, ())| t)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<T> DoubleEndedIterator for SetIntoIter<T> {
    fn next_back(&mut self) -> Option<T> {
        self.0.next_back().map(|(t, ())| t)
    }
}

impl<T> ExactSizeIterator for SetIntoIter<T> {}

impl<T> Default for Set<T> {
    fn default() -> Self {
        Set::new()
    }
}

impl<T: Clone> Clone for Set<T> {
    fn clone(&self) -> Self {
        Set(self.0.clone())
    }
}

impl<T: PartialEq> PartialEq for Set<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<T: Eq> Eq for Set<T> {}

impl<T: PartialOrd> PartialOrd for Set<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        self.0.partial_cmp(&other.0)
    }
}

impl<T: Ord> Ord for Set<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0)
    }
}

impl<T: fmt::Debug> fmt::Debug for Set<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self).finish()
    }
}

impl<T: Ord> Extend<T> for Set<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        for t in iter {
            self.insert(t);
        }
    }
}

impl<T: Ord> FromIterator<T> for Set<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut set = Set::new();
        set.extend(iter);
        set
    }
}

impl<T: Ord, const N: usize> From<[T; N]> for Set<T> {
    fn from(values: [T; N]) -> Self {
        values.into_iter().collect()
    }
}

impl<T> IntoIterator for Set<T> {
    type Item = T;
    type IntoIter = SetIntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        SetIntoIter(self.0.into_iter())
    }
}

impl<'a, T> IntoIterator for &'a Set<T> {
    type Item = &'a T;
    type IntoIter = SetIter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<T: Serialize> Serialize for Set<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self)
    }
}

impl<'de, T: Deserialize<'de> + Ord> Deserialize<'de> for Set<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Values<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de> + Ord> Visitor<'de> for Values<T> {
            type Value = Set<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut from: A) -> Result<Self::Value, A::Error> {
                let mut set = Set::new();
                while let Some(t) = from.next_element()? {
                    set.insert(t);
                }
                Ok(set)
            }
        }
        d.deserialize_seq(Values(PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::{BTreeMap, BTreeSet, btree_map};

    #[derive(Clone, Debug)]
    enum Op {
        Insert(String, i32),
        Remove(String),
        Extend(Vec<(String, i32)>),
        Entry(String, i32, u8),
        GetMut(String, i32),
        Range(Bound<String>, Bound<String>, u8),
        Retain(i32),
        AddToAll(i32),
        Rebuild,
        Serde,
        Clear,
    }

    /// Few enough keys that they meet, enough for many chunks.
    fn key() -> impl Strategy<Value = String> {
        (0..60u32).prop_map(|n| format!("k{n}"))
    }

    fn bound() -> impl Strategy<Value = Bound<String>> {
        prop_oneof![key().prop_map(Bound::Included), key().prop_map(Bound::Excluded), Just(Bound::Unbounded)]
    }

    fn op() -> impl Strategy<Value = Op> {
        let value = -50..50i32;
        prop_oneof![
            10 => (key(), value.clone()).prop_map(|(k, v)| Op::Insert(k, v)),
            6 => key().prop_map(Op::Remove),
            2 => prop::collection::vec((key(), value.clone()), 0..20).prop_map(Op::Extend),
            8 => (key(), value.clone(), 0..8u8).prop_map(|(k, v, how)| Op::Entry(k, v, how)),
            2 => (key(), value.clone()).prop_map(|(k, v)| Op::GetMut(k, v)),
            5 => (bound(), bound(), 0..8u8).prop_map(|(a, b, ends)| Op::Range(a, b, ends)),
            1 => (2..5i32).prop_map(Op::Retain),
            1 => value.prop_map(Op::AddToAll),
            1 => Just(Op::Rebuild),
            1 => Just(Op::Serde),
            1 => Just(Op::Clear),
        ]
    }

    /// Takes from both ends as the bits of `ends` say, then the rest from the front.
    fn both_ends<T>(mut it: impl DoubleEndedIterator<Item = T>, ends: u8) -> Vec<T> {
        let mut out = Vec::new();
        for bit in 0..3 {
            out.extend(if ends >> bit & 1 == 1 { it.next_back() } else { it.next() });
        }
        out.extend(it);
        out
    }

    /// The index names every slot once, in key order, with no empty chunk.
    fn sound(m: &Map<String, i32>) {
        assert_eq!(m.order.len, m.entries.len());
        let mut slots: Vec<usize> = m.order.walk_all();
        assert!(slots.windows(2).all(|w| m.entries[w[0]].0 < m.entries[w[1]].0), "{slots:?}");
        slots.sort_unstable();
        assert_eq!(slots, (0..m.entries.len()).collect::<Vec<_>>());
        assert!(m.order.chunks.iter().all(|c| !c.is_empty() && c.len() <= CHUNK));
    }

    impl Order {
        fn walk_all(&self) -> Vec<usize> {
            let mut walk = self.walk();
            std::iter::from_fn(|| walk.next()).collect()
        }
    }

    fn same(m: &Map<String, i32>, s: &BTreeMap<String, i32>) {
        sound(m);
        assert_eq!((m.len(), m.is_empty()), (s.len(), s.is_empty()));
        assert!(m.iter().eq(s.iter()));
        assert!(m.iter().rev().eq(s.iter().rev()));
        assert!(m.keys().eq(s.keys()) && m.values().eq(s.values()));
        assert_eq!(m.iter().size_hint(), s.iter().size_hint());
        assert_eq!((m.first_key_value(), m.last_key_value()), (s.first_key_value(), s.last_key_value()));
        for n in 0..61 {
            let k = format!("k{n}");
            assert_eq!(m.get(k.as_str()), s.get(k.as_str()));
            assert_eq!(m.get_key_value(&k), s.get_key_value(&k));
            assert_eq!(m.contains_key(k.as_str()), s.contains_key(k.as_str()));
        }
        assert_eq!(format!("{m:?}"), format!("{s:?}"));
        assert_eq!(serde_json::to_string(m).unwrap(), serde_json::to_string(s).unwrap());
    }

    fn apply(m: &mut Map<String, i32>, s: &mut BTreeMap<String, i32>, op: &Op) {
        match op.clone() {
            Op::Insert(k, v) => assert_eq!(m.insert(k.clone(), v), s.insert(k, v)),
            Op::Remove(k) => assert_eq!(m.remove_entry(k.as_str()), s.remove_entry(k.as_str())),
            Op::Extend(all) => {
                m.extend(all.clone());
                s.extend(all);
            }
            Op::Entry(k, v, how) => {
                assert_eq!(m.entry(k.clone()).key(), s.entry(k.clone()).key());
                match how {
                    0 => assert_eq!(m.entry(k.clone()).or_insert(v), s.entry(k).or_insert(v)),
                    1 => assert_eq!(m.entry(k.clone()).or_default(), s.entry(k).or_default()),
                    2 => {
                        *m.entry(k.clone()).and_modify(|x| *x *= 2).or_insert_with(|| v) += 1;
                        *s.entry(k).and_modify(|x| *x *= 2).or_insert_with(|| v) += 1;
                    }
                    3 => {
                        m.entry(k.clone()).and_modify(|x| *x += v);
                        s.entry(k).and_modify(|x| *x += v);
                    }
                    _ => match (m.entry(k.clone()), s.entry(k)) {
                        (Entry::Vacant(a), btree_map::Entry::Vacant(b)) => {
                            if how == 4 {
                                *a.insert(v) += 1;
                                *b.insert(v) += 1;
                            }
                        }
                        (Entry::Occupied(mut a), btree_map::Entry::Occupied(mut b)) => {
                            assert_eq!((a.key(), a.get()), (b.key(), b.get()));
                            assert_eq!(a.get_mut(), b.get_mut());
                            match how {
                                4 => assert_eq!(a.remove(), b.remove()),
                                5 => assert_eq!(a.insert(v), b.insert(v)),
                                _ => assert_eq!(a.into_mut(), b.into_mut()),
                            }
                        }
                        _ => panic!("one has the key, the other does not"),
                    },
                }
            }
            Op::GetMut(k, v) => {
                assert_eq!(m.get_mut(k.as_str()), s.get_mut(k.as_str()));
                if let (Some(a), Some(b)) = (m.get_mut(&k), s.get_mut(&k)) {
                    (*a, *b) = (v, v);
                }
            }
            Op::Range(a, b, ends) => {
                // the ranges `BTreeMap` takes: not backwards, and not empty between two excluded ends
                let backwards = match (&a, &b) {
                    (Bound::Excluded(a), Bound::Excluded(b)) => a >= b,
                    (Bound::Included(a) | Bound::Excluded(a), Bound::Included(b) | Bound::Excluded(b)) => a > b,
                    _ => false,
                };
                let range = (a.as_ref().map(String::as_str), b.as_ref().map(String::as_str));
                if backwards {
                    assert_eq!(m.range::<str>(range).count(), 0);
                } else {
                    let (ours, std) = (m.range::<str>(range), s.range::<str, _>(range));
                    assert_eq!(ours.size_hint().0, std.clone().count());
                    assert_eq!(both_ends(ours, ends), both_ends(std, ends));
                }
            }
            Op::Retain(n) => {
                let (mut a, mut b) = (Vec::new(), Vec::new());
                m.retain(|k, v| {
                    a.push(k.clone());
                    *v += 1;
                    *v % n != 0
                });
                s.retain(|k, v| {
                    b.push(k.clone());
                    *v += 1;
                    *v % n != 0
                });
                assert_eq!(a, b, "visited in the same order");
            }
            Op::AddToAll(n) => {
                assert!(both_ends(m.iter_mut(), 5).into_iter().eq(both_ends(s.iter_mut(), 5)));
                m.values_mut().for_each(|v| *v += n);
                s.values_mut().for_each(|v| *v += n);
            }
            Op::Rebuild => {
                assert!(m.clone().into_keys().eq(s.clone().into_keys()));
                assert!(m.clone().into_values().rev().eq(s.clone().into_values().rev()));
                let mut entries: Vec<_> = std::mem::take(m).into_iter().collect();
                assert!(entries.iter().cloned().eq(std::mem::take(s)));
                entries.reverse();
                *m = entries.iter().cloned().collect();
                *s = entries.into_iter().collect();
            }
            Op::Serde => {
                let text = serde_json::to_string(m).unwrap();
                let value = serde_json::to_value(&*m).unwrap();
                assert_eq!(value, serde_json::to_value(&*s).unwrap());
                assert_eq!(*m, serde_json::from_str(&text).unwrap());
                assert_eq!(*m, Map::deserialize(&value).unwrap());
                *m = serde_json::from_value(value).unwrap();
            }
            Op::Clear => {
                m.clear();
                s.clear();
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// Any run of changes leaves the same map as `BTreeMap`, and every answer on the way is the same.
        #[test]
        fn the_map_is_the_standard_map(ops in prop::collection::vec(op(), 1..80)) {
            let (mut m, mut s) = (Map::new(), BTreeMap::new());
            for op in &ops {
                apply(&mut m, &mut s, op);
                same(&m, &s);
            }
        }

        #[test]
        fn the_set_is_the_standard_set(
            a in prop::collection::vec((any::<bool>(), key()), 0..60),
            b in prop::collection::vec(key(), 0..60),
            range in (bound(), any::<u8>()),
        ) {
            let (mut m, mut s) = (Set::new(), BTreeSet::new());
            for (add, k) in a {
                if add {
                    prop_assert_eq!(m.insert(k.clone()), s.insert(k));
                } else {
                    prop_assert_eq!(m.contains(k.as_str()), s.contains(k.as_str()));
                    prop_assert_eq!(m.get(k.as_str()), s.get(k.as_str()));
                    prop_assert_eq!(m.remove(k.as_str()), s.remove(k.as_str()));
                }
                prop_assert_eq!(m.len(), s.len());
                prop_assert_eq!((m.first(), m.last(), m.is_empty()), (s.first(), s.last(), s.is_empty()));
            }
            prop_assert!(m.iter().eq(s.iter()) && m.iter().rev().eq(s.iter().rev()));
            prop_assert!(m.clone().into_iter().eq(s.clone()) && m.clone().into_iter().rev().eq(s.iter().rev().cloned()));
            prop_assert_eq!(format!("{m:?}"), format!("{s:?}"));
            let json = serde_json::to_value(&m).unwrap();
            prop_assert_eq!(&json, &serde_json::to_value(&s).unwrap());
            prop_assert_eq!(&m, &serde_json::from_value(json).unwrap());
            let after = (range.0.as_ref().map(String::as_str), Bound::Unbounded);
            prop_assert_eq!(both_ends(m.range::<str>(after), range.1), both_ends(s.range::<str, _>(after), range.1));

            let (n, t): (Set<String>, BTreeSet<String>) = (b.iter().cloned().collect(), b.into_iter().collect());
            prop_assert!(m.intersection(&n).eq(s.intersection(&t)) && m.difference(&n).eq(s.difference(&t)));
            prop_assert_eq!((m.is_subset(&n), m.is_superset(&n)), (s.is_subset(&t), s.is_superset(&t)));
            prop_assert_eq!(m.is_disjoint(&n), s.is_disjoint(&t));
            prop_assert_eq!((m == n, m.cmp(&n)), (s == t, s.cmp(&t)));
            prop_assert_eq!(m.partial_cmp(&n), s.partial_cmp(&t));
            m.retain(|k| !n.contains(k));
            s.retain(|k| !t.contains(k));
            m.extend(n);
            s.extend(t);
            prop_assert!(m.iter().eq(s.iter()));
        }

        /// Two maps compare as the standard ones do, whatever order they were filled in.
        #[test]
        fn maps_compare_the_same(
            a in prop::collection::vec((0..5u8, 0..3u8), 0..8),
            b in prop::collection::vec((0..5u8, 0..3u8), 0..8),
        ) {
            let (m, n): (Map<_, _>, Map<_, _>) = (a.iter().copied().collect(), b.iter().copied().collect());
            let (s, t): (BTreeMap<_, _>, BTreeMap<_, _>) = (a.into_iter().collect(), b.into_iter().collect());
            prop_assert_eq!((m == n, m.cmp(&n)), (s == t, s.cmp(&t)));
            prop_assert_eq!(m.partial_cmp(&n), s.partial_cmp(&t));
        }
    }

    /// What does not parse fails with the same words.
    #[test]
    fn the_errors_are_the_standard_ones() {
        for text in ["[1]", "7", "null", r#"{"a":"x"}"#, r#"{"a":1,"#, r#"{"a":1,"a":2}"#, r#"{"a":1.5}"#, ""] {
            let ours = serde_json::from_str::<Map<String, i32>>(text);
            let std = serde_json::from_str::<BTreeMap<String, i32>>(text);
            assert_eq!(
                ours.map(|m| format!("{m:?}")).map_err(|e| e.to_string()),
                std.map(|m| format!("{m:?}")).map_err(|e| e.to_string()),
                "{text}"
            );
        }
        for text in [r#"{"a":1}"#, "7", r#"["a",1]"#, r#"["b","a","b"]"#, r#"["a""#] {
            let ours = serde_json::from_str::<Set<String>>(text);
            let std = serde_json::from_str::<BTreeSet<String>>(text);
            assert_eq!(
                ours.map(|m| format!("{m:?}")).map_err(|e| e.to_string()),
                std.map(|m| format!("{m:?}")).map_err(|e| e.to_string()),
                "{text}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "no entry found for key")]
    fn indexing_a_missing_key_panics() {
        let m = Map::from([("a", 1)]);
        assert_eq!(m["a"], 1);
        let _ = m["b"];
    }
}
