use crate::{detail_columns, valid_issue_key, Client, Fields, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Jira requests running at the same time for one task (see docs/adr/README.md, "Background loading and prefetching").
const WORKERS: usize = 4;

impl Client {
    /// Loads the details of a sprint's issues into the memory cache, so opening them
    /// needs no request. Inline images are not prefetched; they load when an issue opens.
    ///
    /// One search returns the issues' fields with their embedded comments. Those lack
    /// the reply threads, so one bulk request adds the `parentId` of all comments.
    /// Issues without comments are cached first. `keys`, if given, limits the work to
    /// those issues. The work stops early when the cache is cleared.
    pub(crate) fn prefetch_details(&self, data: &Value) -> Result<Value> {
        let generation = self.cache.generation();
        // The backlog has no sprint to search; its issues are found by key.
        let sprint = if data["backlog"] == true {
            None
        } else {
            Some(crate::number(data, "sprint")?)
        };
        let only: Option<Vec<&str>> = data["keys"].as_array().map(|keys| {
            keys.iter()
                .filter_map(Value::as_str)
                .filter(|key| valid_issue_key(key))
                .collect()
        });
        // After an edit the apps reload the sprint; skip the search when nothing is missing.
        if only.as_ref().is_some_and(|keys| {
            !keys.is_empty()
                && keys
                    .iter()
                    .all(|key| self.cache.contains(&format!("issue:{key}")))
        }) {
            return Ok(json!({"details": 0}));
        }
        let fields = self.field_map()?;
        let jql = match (sprint, &only) {
            (Some(sprint), _) => format!("sprint = {sprint}"),
            (None, Some(keys)) if !keys.is_empty() => format!("key in ({})", keys.join(",")),
            _ => return Ok(json!({"details": 0})),
        };
        let issues: Vec<Value> = self
            .sprint_issues(&jql, &fields)?
            .into_iter()
            .filter(|issue| {
                let key = issue["key"].as_str().unwrap_or_default();
                valid_issue_key(key)
                    && only.as_ref().is_none_or(|keys| keys.contains(&key))
                    && !self.cache.contains(&format!("issue:{key}"))
            })
            .collect();
        let mut details = 0;
        let store = |issue: &Value, comments: &[Value]| {
            let key = issue["key"].as_str().unwrap_or_default();
            let detail = self.compose_detail(key, &issue["fields"], comments, &fields);
            self.cache
                .insert(format!("issue:{key}"), &detail, generation);
        };
        // Issues without comments are complete now.
        let (quiet, discussed): (Vec<&Value>, Vec<&Value>) = issues
            .iter()
            .partition(|issue| issue["fields"]["comment"]["total"].as_u64() == Some(0));
        for issue in &quiet {
            store(issue, &[]);
            details += 1;
        }
        // Embedded comment pages can be partial. Those issues load their comments directly.
        let (complete, partial): (Vec<&Value>, Vec<&Value>) =
            discussed.into_iter().partition(|issue| {
                let comments = &issue["fields"]["comment"];
                let embedded = comments["comments"].as_array().map_or(0, Vec::len) as u64;
                comments["total"].as_u64() == Some(embedded)
            });
        if self.cache.generation() != generation {
            return Ok(json!({"details": details}));
        }
        let embedded: Vec<&Value> = complete
            .iter()
            .flat_map(|issue| {
                issue["fields"]["comment"]["comments"]
                    .as_array()
                    .into_iter()
                    .flatten()
            })
            .collect();
        let parents = self.comment_parents(&embedded)?;
        for issue in &complete {
            let comments: Vec<Value> = issue["fields"]["comment"]["comments"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|comment| {
                    let mut comment = comment.clone();
                    if let Some(parent) = comment["id"].as_str().and_then(|id| parents.get(id)) {
                        comment["parentId"] = parent.clone();
                    }
                    comment
                })
                .collect();
            store(issue, &comments);
            details += 1;
        }
        let loaded = AtomicUsize::new(details);
        each_parallel(&partial, |issue| {
            let key = issue["key"].as_str().unwrap_or_default();
            if self.cache.generation() == generation {
                if let Ok(comments) = self.comments(&format!("rest/api/3/issue/{key}")) {
                    store(issue, &comments);
                    loaded.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
        Ok(json!({"details": loaded.into_inner()}))
    }

    /// Returns the sprint's issues with the fields the details need and their comments.
    fn sprint_issues(&self, jql: &str, fields: &Fields) -> Result<Vec<Value>> {
        let mut columns = detail_columns(fields);
        columns.push("comment");
        let mut body = json!({"jql": jql, "fields": columns, "maxResults": 100});
        let mut issues = Vec::new();
        for _ in 0..50 {
            let page = self.json("POST", "rest/api/3/search/jql", &[], Some(body.clone()))?;
            issues.extend(page["issues"].as_array().into_iter().flatten().cloned());
            match page["nextPageToken"]
                .as_str()
                .filter(|token| !token.is_empty())
            {
                Some(token) if page["isLast"] != true => body["nextPageToken"] = json!(token),
                _ => break,
            }
        }
        Ok(issues)
    }

    /// Returns the parent comment ID of each reply among `comments`, by comment ID.
    /// Embedded comments omit it, but the bulk comment resource includes it.
    fn comment_parents(&self, comments: &[&Value]) -> Result<HashMap<String, Value>> {
        let ids: Vec<u64> = comments
            .iter()
            .filter_map(|comment| comment["id"].as_str()?.parse().ok())
            .collect();
        let mut parents = HashMap::new();
        // The body takes only the IDs; paging goes in the query.
        for chunk in ids.chunks(1000) {
            let mut start = 0;
            for _ in 0..50 {
                let query = [
                    ("startAt", start.to_string()),
                    ("maxResults", "1000".to_owned()),
                ];
                let query: Vec<_> = query
                    .iter()
                    .map(|(name, value)| (*name, value.as_str()))
                    .collect();
                let body = json!({"ids": chunk});
                let page = self.json("POST", "rest/api/3/comment/list", &query, Some(body))?;
                let values = page["values"]
                    .as_array()
                    .ok_or("Jira returned an unreadable comment list.")?;
                for comment in values {
                    if let (Some(id), parent) = (comment["id"].as_str(), &comment["parentId"]) {
                        if !parent.is_null() {
                            parents.insert(id.to_owned(), parent.clone());
                        }
                    }
                }
                start += values.len();
                if page["isLast"] != false || values.is_empty() {
                    break;
                }
            }
        }
        Ok(parents)
    }
}

/// Runs `job` for each item in order, with up to `WORKERS` items in progress. A worker
/// takes the next item as soon as it finishes, so one slow request does not hold up others.
fn each_parallel<T: Sync>(items: &[T], job: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(items.len()) {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    job(item);
                }
            });
        }
    });
}
