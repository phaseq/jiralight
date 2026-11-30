use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const MAX_BYTES: usize = 12 * 1024 * 1024;
// Room for every issue of a large sprint: a detail is typically 2–8 KB.
const MAX_ENTRIES: usize = 256;
const MAX_ENTRY_BYTES: usize = 3 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Cache {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    entries: VecDeque<Entry>,
    bytes: usize,
    generation: u64,
}

struct Entry {
    key: String,
    value: Arc<str>,
}

impl Entry {
    fn size(&self) -> usize {
        self.key.capacity().saturating_add(self.value.len())
    }
}

impl Cache {
    pub fn lookup(&self, key: &str) -> (Option<Value>, u64) {
        let (encoded, generation) = match self.state.lock() {
            Ok(mut state) => {
                let encoded = state
                    .entries
                    .iter()
                    .position(|entry| entry.key == key)
                    .and_then(|index| state.entries.remove(index))
                    .map(|entry| {
                        let value = Arc::clone(&entry.value);
                        state.entries.push_back(entry);
                        value
                    });
                (encoded, state.generation)
            }
            Err(_) => return (None, 0),
        };
        let value = encoded.and_then(|source| serde_json::from_str(&source).ok());
        (value, generation)
    }

    /// Whether an entry exists, without marking it as recently used.
    pub fn contains(&self, key: &str) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.entries.iter().any(|entry| entry.key == key))
    }

    /// Changes whenever the cache is cleared. Pass it to `insert` to drop results that
    /// were requested before a clear.
    pub fn generation(&self) -> u64 {
        self.state.lock().map_or(0, |state| state.generation)
    }

    pub fn clear(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.entries = VecDeque::new();
            state.bytes = 0;
            state.generation = state.generation.wrapping_add(1);
        }
    }

    /// Drops an entry after an edit that changes its content, such as a new comment.
    pub fn remove(&self, key: &str) {
        if let Ok(mut state) = self.state.lock() {
            if let Some(index) = state.entries.iter().position(|entry| entry.key == key) {
                let entry = state.entries.remove(index).expect("index is in range");
                state.bytes -= entry.size();
            }
        }
    }

    pub fn insert(&self, key: String, value: &Value, generation: u64) {
        let encoded = value.to_string();
        let size = key.capacity().saturating_add(encoded.len());
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        // Refresh also invalidates requests that were in flight when it began.
        if generation != state.generation
            || size > MAX_ENTRY_BYTES
            || state.entries.iter().any(|entry| entry.key == key)
        {
            return;
        }
        while state.entries.len() >= MAX_ENTRIES || state.bytes + size > MAX_BYTES {
            let oldest = state
                .entries
                .pop_front()
                .expect("full cache contains entries");
            state.bytes -= oldest.size();
        }
        state.bytes += size;
        state.entries.push_back(Entry {
            key,
            value: Arc::from(encoded),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn full_cache_admits_new_entries_and_preserves_recently_opened_issues() {
        let cache = Cache::default();
        for index in 0..MAX_ENTRIES {
            let key = index.to_string();
            let (_, generation) = cache.lookup(&key);
            cache.insert(key, &json!(index), generation);
        }
        assert_eq!(cache.lookup("0").0, Some(json!(0)));
        let (_, generation) = cache.lookup("extra");
        cache.insert("extra".into(), &json!(true), generation);
        assert_eq!(cache.lookup("extra").0, Some(json!(true)));
        assert_eq!(cache.lookup("0").0, Some(json!(0)));
        assert!(cache.lookup("1").0.is_none());

        cache.clear();
        assert!(cache.lookup("0").0.is_none());
        cache.insert("late result".into(), &json!(true), generation);
        assert!(cache.lookup("late result").0.is_none());
        let (_, fresh_generation) = cache.lookup("fresh");
        cache.insert("fresh".into(), &json!(true), fresh_generation);
        assert_eq!(cache.lookup("fresh").0, Some(json!(true)));
    }

    #[test]
    fn payload_budget_is_enforced_across_details_and_previews() {
        let cache = Cache::default();
        let data = json!("x".repeat(2 * 1024 * 1024));
        for index in 0..8 {
            let key = index.to_string();
            let (_, generation) = cache.lookup(&key);
            cache.insert(key, &data, generation);
        }
        assert!(cache.state.lock().unwrap().bytes <= MAX_BYTES);
        assert!(cache.lookup("0").0.is_none());
        assert!(cache.lookup("7").0.is_some());
    }
}
