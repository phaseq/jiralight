use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 12 * 1024 * 1024;
const MAX_ENTRIES: usize = 64;
const MAX_ENTRY_BYTES: usize = 3 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Cache {
    shared: Arc<(Mutex<State>, Condvar)>,
}

#[derive(Default)]
struct State {
    entries: VecDeque<Entry>,
    bytes: usize,
    started: bool,
    closed: bool,
}

struct Entry {
    key: String,
    value: Arc<str>,
    expires: Instant,
}

impl Entry {
    fn size(&self) -> usize {
        self.key.capacity() + self.value.len()
    }
}

impl State {
    fn remove(&mut self, index: usize) -> Entry {
        let entry = self.entries.remove(index).expect("existing cache entry");
        self.bytes -= entry.size();
        entry
    }

    fn expire(&mut self, now: Instant) {
        self.entries.retain(|entry| {
            if entry.expires > now {
                return true;
            }
            self.bytes -= entry.size();
            false
        });
    }

    fn locate(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|entry| entry.key == key)
    }
}

impl Cache {
    pub fn get(&self, key: &str) -> Option<Value> {
        let value = {
            let mut state = self.shared.0.lock().ok()?;
            state.expire(Instant::now());
            let index = state.locate(key)?;
            let entry = state.entries.remove(index)?;
            let value = Arc::clone(&entry.value);
            state.entries.push_back(entry);
            value
        };
        serde_json::from_str(&value).ok()
    }

    pub fn remove(&self, key: &str) {
        if let Ok(mut state) = self.shared.0.lock() {
            if let Some(index) = state.locate(key) {
                state.remove(index);
            }
        }
    }

    pub fn invalidate_details(&self) {
        if let Ok(mut state) = self.shared.0.lock() {
            let State { entries, bytes, .. } = &mut *state;
            entries.retain(|entry| {
                if entry.key.starts_with("issue:") {
                    *bytes -= entry.size();
                    false
                } else {
                    true
                }
            });
        }
    }

    pub fn insert(&self, key: String, value: &Value, ttl: Duration) {
        let encoded = value.to_string();
        if key.capacity().saturating_add(encoded.len()) > MAX_ENTRY_BYTES {
            self.remove(&key);
            return;
        }
        let now = Instant::now();
        let entry = Entry {
            key,
            value: Arc::from(encoded),
            expires: now + ttl,
        };
        let Ok(mut state) = self.shared.0.lock() else {
            return;
        };
        state.expire(now);
        if let Some(index) = state.locate(&entry.key) {
            state.remove(index);
        }
        while state.entries.len() >= MAX_ENTRIES || state.bytes + entry.size() > MAX_BYTES {
            state.remove(0);
        }
        state.bytes += entry.size();
        state.entries.push_back(entry);
        if !state.started {
            let shared = Arc::clone(&self.shared);
            state.started = std::thread::Builder::new()
                .name("Jira cache expiry".into())
                .spawn(move || expire_when_due(&shared))
                .is_ok();
        }
        self.shared.1.notify_one();
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.0.lock() {
            state.closed = true;
            self.shared.1.notify_one();
        }
    }
}

fn expire_when_due(shared: &(Mutex<State>, Condvar)) {
    let (lock, wake) = shared;
    let Ok(mut state) = lock.lock() else { return };
    while !state.closed {
        let now = Instant::now();
        state.expire(now);
        let deadline = state.entries.iter().map(|entry| entry.expires).min();
        let next = match deadline {
            Some(deadline) => wake
                .wait_timeout(state, deadline.saturating_duration_since(Instant::now()))
                .map(|(guard, _)| guard)
                .ok(),
            None => wake.wait(state).ok(),
        };
        let Some(next) = next else { return };
        state = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn least_recently_used_entries_are_evicted_and_idle_entries_expire() {
        let cache = Cache::default();
        for index in 0..MAX_ENTRIES {
            cache.insert(index.to_string(), &json!(index), Duration::from_secs(60));
        }
        assert_eq!(cache.get("0"), Some(json!(0)));
        cache.insert("extra".into(), &json!(true), Duration::from_secs(60));
        assert!(cache.get("1").is_none());
        assert_eq!(cache.get("0"), Some(json!(0)));

        cache.insert(
            "expires".into(),
            &json!("temporary"),
            Duration::from_millis(10),
        );
        let timeout = Instant::now() + Duration::from_secs(1);
        while cache.shared.0.lock().unwrap().locate("expires").is_some() {
            assert!(
                Instant::now() < timeout,
                "idle cache entry remained after expiry"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn payload_budget_is_enforced_across_details_and_previews() {
        let cache = Cache::default();
        let data = json!("x".repeat(2 * 1024 * 1024));
        for index in 0..8 {
            cache.insert(index.to_string(), &data, Duration::from_secs(60));
        }
        assert!(cache.shared.0.lock().unwrap().bytes <= MAX_BYTES);
        assert!(cache.get("0").is_none());
        assert!(cache.get("7").is_some());
    }
}
