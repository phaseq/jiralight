use crate::{issue_key, Client, Result};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Mutex;

const MAX_ISSUES: usize = 2048;
const MAX_BATCH: usize = 4;

#[derive(Default)]
pub(crate) struct Workflows {
    entries: Mutex<VecDeque<Entry>>,
}

struct Entry {
    issue: String,
    status: String,
    options: Result<Value>,
}

impl Workflows {
    pub fn options(&self, issue: &Value) -> Result<Value> {
        let key = issue_key(issue)?;
        let status = status_id(issue);
        self.entries
            .lock()
            .map_err(|_| "Could not read saved workflow transitions.")?
            .iter()
            .find(|entry| entry.issue == key && entry.status == status)
            .map(|entry| entry.options.clone())
            .unwrap_or(Ok(Value::Null))
    }

    pub fn invalidate(&self, key: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|entry| entry.issue != key);
        }
    }

    pub fn clear_errors(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|entry| entry.options.is_ok());
        }
    }

    pub fn prefetch(&self, client: &Client, args: &Value) -> Result<Value> {
        let issues = args["issues"]
            .as_array()
            .ok_or("Missing issues for workflow lookup.")?;
        if issues.len() > MAX_BATCH {
            return Err("Too many issues in one workflow lookup.".into());
        }
        let mut missing = Vec::new();
        {
            let entries = self
                .entries
                .lock()
                .map_err(|_| "Could not read saved workflow transitions.")?;
            for issue in issues {
                let key = issue_key(issue)?;
                let status = status_id(issue);
                if !entries
                    .iter()
                    .any(|entry| entry.issue == key && entry.status == status)
                    && !missing.iter().any(|(queued, _)| *queued == key)
                {
                    missing.push((key, status));
                }
            }
        }

        let fetched = std::thread::scope(|scope| {
            let jobs: Vec<_> = missing
                .into_iter()
                .map(|(key, status)| {
                    scope.spawn(move || Entry {
                        issue: key.to_owned(),
                        status: status.to_owned(),
                        options: client.transitions(key),
                    })
                })
                .collect();
            jobs.into_iter()
                .filter_map(|job| job.join().ok())
                .collect::<Vec<_>>()
        });

        let mut entries = self
            .entries
            .lock()
            .map_err(|_| "Could not save workflow transitions.")?;
        for entry in fetched {
            entries.retain(|older| older.issue != entry.issue);
            if entries.len() >= MAX_ISSUES {
                entries.pop_front();
            }
            entries.push_back(entry);
        }
        Ok(Value::Null)
    }
}

fn status_id(issue: &Value) -> &str {
    issue["status_id"].as_str().unwrap_or_default()
}
