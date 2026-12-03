//! Global weighted LRU cache shared across `MmapEngine` and sharded `DiskIndexedExtension`s.
use crate::FeatureRecord;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct CacheInner {
    entries: HashMap<(u32, u64), (Arc<FeatureRecord>, usize, u64)>,
    lru: VecDeque<((u32, u64), u64)>,
    weight: usize,
    clock: u64,
}

fn evict_to_budget(cache: &mut CacheInner, budget: usize) {
    if budget == 0 {
        cache.entries.clear();
        cache.lru.clear();
        cache.weight = 0;
        return;
    }
    while cache.weight > budget {
        let Some((key, stamp)) = cache.lru.pop_front() else {
            break;
        };
        if let Some((_, _, used)) = cache.entries.get(&key) {
            if *used == stamp {
                if let Some((_, old_weight, _)) = cache.entries.remove(&key) {
                    cache.weight -= old_weight;
                }
            }
        }
    }
}

/// Thread-safe weighted LRU cache keyed by `(engine_id, feature_offset)`.
/// Keeps total decoded geometry memory across base `.fgb` and all extension shards
/// bounded by a single configurable budget.
pub struct SharedGeometryCache {
    inner: Mutex<CacheInner>,
    budget_bytes: AtomicUsize,
    decodes: AtomicUsize,
}

impl SharedGeometryCache {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(CacheInner::default()),
            budget_bytes: AtomicUsize::new(budget_bytes),
            decodes: AtomicUsize::new(0),
        }
    }

    pub fn get(&self, engine_id: u32, offset: u64) -> Option<Arc<FeatureRecord>> {
        let mut cache = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        cache.clock += 1;
        let clock = cache.clock;
        if let Some((record, _, used)) = cache.entries.get_mut(&(engine_id, offset)) {
            let record = Arc::clone(record);
            *used = clock;
            cache.lru.push_back(((engine_id, offset), clock));
            return Some(record);
        }
        None
    }

    pub fn record_decode(&self) {
        self.decodes.fetch_add(1, Ordering::Relaxed);
    }

    pub fn insert(
        &self,
        engine_id: u32,
        offset: u64,
        record: Arc<FeatureRecord>,
        weight: usize,
    ) -> Arc<FeatureRecord> {
        let budget = self.budget_bytes.load(Ordering::Relaxed);
        let mut cache = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((existing, _, _)) = cache.entries.get(&(engine_id, offset)) {
            return Arc::clone(existing);
        }
        if budget > 0 && weight <= budget {
            evict_to_budget(&mut cache, budget.saturating_sub(weight));
            cache.clock += 1;
            let clock = cache.clock;
            cache.weight += weight;
            cache.lru.push_back(((engine_id, offset), clock));
            cache
                .entries
                .insert((engine_id, offset), (Arc::clone(&record), weight, clock));
        }
        record
    }

    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes.load(Ordering::Relaxed)
    }

    pub fn set_budget_bytes(&self, bytes: usize) {
        self.budget_bytes.store(bytes, Ordering::Relaxed);
        let mut cache = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        evict_to_budget(&mut cache, bytes);
    }

    pub fn clear(&self) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = CacheInner::default();
    }

    /// Returns `(entries, weight_bytes, budget_bytes, total_decodes)`.
    pub fn stats(&self) -> (usize, usize, usize, usize) {
        let cache = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (
            cache.entries.len(),
            cache.weight,
            self.budget_bytes.load(Ordering::Relaxed),
            self.decodes.load(Ordering::Relaxed),
        )
    }
}
