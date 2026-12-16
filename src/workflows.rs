use crate::{issue_key, Client, Result};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::sync::Mutex;

const MAX_ISSUES: usize = 2048;
const MAX_BATCH: usize = 4;

/// The transitions each issue offers in its current status, kept for the session.
#[derive(Default)]
pub(crate) struct Workflows {
    entries: Mutex<VecDeque<Entry>>,
}

struct Entry {
    issue: String,
    status: String,
    options: Value,
}

impl Workflows {
    pub fn invalidate(&self, key: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|entry| entry.issue != key);
        }
    }

    /// Returns the transitions of up to four issues by issue key, as `{"options"}` or
    /// `{"error"}`. Missing ones load in parallel. A failed lookup is tried again next time.
    pub fn options(&self, client: &Client, args: &Value) -> Result<Value> {
        let issues = args["issues"]
            .as_array()
            .ok_or("Missing issues for workflow lookup.")?;
        if issues.len() > MAX_BATCH {
            return Err("Too many issues in one workflow lookup.".into());
        }
        let mut found = Map::new();
        let mut missing = Vec::new();
        {
            let entries = self
                .entries
                .lock()
                .map_err(|_| "Could not read saved workflow transitions.")?;
            for issue in issues {
                let key = issue_key(issue)?;
                let status = issue["status_id"].as_str().unwrap_or_default();
                let saved = entries
                    .iter()
                    .find(|entry| entry.issue == key && entry.status == status);
                if let Some(entry) = saved {
                    found.insert(key.to_owned(), json!({"options": entry.options}));
                } else if !missing.iter().any(|(queued, _)| *queued == key) {
                    missing.push((key, status));
                }
            }
        }

        let fetched: Vec<_> = std::thread::scope(|scope| {
            let jobs: Vec<_> = missing
                .into_iter()
                .map(|(key, status)| (key, status, scope.spawn(move || client.transitions(key))))
                .collect();
            jobs.into_iter()
                .map(|(key, status, job)| {
                    let failed = || Err("Could not load the available states.".into());
                    (key, status, job.join().unwrap_or_else(|_| failed()))
                })
                .collect()
        });

        let mut entries = self
            .entries
            .lock()
            .map_err(|_| "Could not save workflow transitions.")?;
        for (key, status, outcome) in fetched {
            let result = match outcome {
                Ok(options) => {
                    entries.retain(|older| older.issue != key);
                    if entries.len() >= MAX_ISSUES {
                        entries.pop_front();
                    }
                    let result = json!({"options": options});
                    entries.push_back(Entry {
                        issue: key.to_owned(),
                        status: status.to_owned(),
                        options,
                    });
                    result
                }
                Err(error) => json!({"error": error}),
            };
            found.insert(key.to_owned(), result);
        }
        Ok(Value::Object(found))
    }
}
