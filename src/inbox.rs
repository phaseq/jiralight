//! Notifications: comments that mention the user, and new comments on issues the user
//! reported, is assigned to, or watches.
//!
//! Mentions are found only in comments of issues in the board's project or in the user's
//! involvement set. Mentions in issue descriptions are not checked.

use crate::{comment_id, plain_text, timestamp, Client, Result};
use jiff::Timestamp;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Issues updated within this many days are checked for comments.
const DAYS: i64 = 14;
/// Issues checked per refresh, most recently updated first.
const ISSUES: usize = 150;
/// Notifications returned to the page. The unread count still includes all of them.
const LIMIT: usize = 200;
/// Read marks are kept this many days after they were set. A comment cannot show up
/// in the window again after that, because the window is shorter.
const KEEP_READ_DAYS: i64 = 60;
const DAY: i64 = 86_400;
const SNIPPET: usize = 240;

#[derive(Default)]
pub(crate) struct Inbox {
    account: Mutex<Option<String>>,
    /// Comments of issues already checked, by issue key, with the issue's update time.
    checked: Mutex<HashMap<String, Checked>>,
    /// Comment IDs marked as read, with the time they were marked.
    read: Mutex<HashMap<String, i64>>,
    file: OnceLock<PathBuf>,
}

#[derive(Clone)]
struct Checked {
    updated: String,
    notes: Vec<Note>,
}

#[derive(Clone)]
struct Note {
    id: String,
    author_id: String,
    author: String,
    created: Timestamp,
    text: String,
    mention: bool,
}

struct Candidate {
    key: String,
    issue_id: String,
    description: Value,
    summary: String,
    status: String,
    assignee: String,
    updated: String,
    involved: bool,
    /// Comments that the search returned with the issue, if that list is complete.
    embedded: Option<Vec<Value>>,
}

impl Inbox {
    /// Loads the read marks from `path` and saves them there from now on.
    pub fn set_file(&self, path: PathBuf) {
        let marks: HashMap<String, i64> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|data| {
                data["read"].as_object().map(|map| {
                    map.iter()
                        .filter_map(|(id, at)| Some((id.clone(), at.as_i64()?)))
                        .collect()
                })
            })
            .unwrap_or_default();
        if let Ok(mut read) = self.read.lock() {
            *read = marks;
        }
        let _ = self.file.set(path);
    }

    fn account(&self, client: &Client) -> Result<String> {
        let mut saved = self
            .account
            .lock()
            .map_err(|_| "Could not load the Jira account.")?;
        if let Some(account) = saved.as_ref() {
            return Ok(account.clone());
        }
        let profile = client.json("GET", "rest/api/3/myself", &[], None)?;
        let account = profile["accountId"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or("Jira did not identify your account.")?
            .to_owned();
        *saved = Some(account.clone());
        Ok(account)
    }

    /// Lists the notifications, newest first, with the number of unread ones.
    pub fn list(&self, client: &Client) -> Result<Value> {
        let me = self.account(client)?;
        let mut found = BTreeMap::new();
        search(
            client,
            &format!("(reporter = currentUser() OR assignee = currentUser() OR watcher = currentUser()) AND updated >= -{DAYS}d"),
            true,
            &mut found,
        )?;
        if let Some(project) = client.project_key() {
            search(
                client,
                &format!(r#"project = "{project}" AND updated >= -{DAYS}d"#),
                false,
                &mut found,
            )?;
        }
        let mut candidates: Vec<Candidate> = found.into_values().collect();
        candidates.sort_by_key(|candidate| std::cmp::Reverse(timestamp(&candidate.updated)));
        candidates.truncate(ISSUES);

        let known = self
            .checked
            .lock()
            .map_err(|_| "Could not load notifications.")?
            .clone();
        let mut checked: Vec<(&Candidate, Vec<Note>)> = Vec::new();
        let mut pending = Vec::new();
        for candidate in &candidates {
            if let Some(comments) = &candidate.embedded {
                checked.push((candidate, notes_of(comments, &me)));
                continue;
            }
            match known.get(&candidate.key) {
                Some(entry) if entry.updated == candidate.updated => {
                    checked.push((candidate, entry.notes.clone()))
                }
                _ => pending.push(candidate),
            }
        }
        for batch in pending.chunks(4) {
            let scanned: Vec<(&Candidate, Result<Vec<Note>>)> = std::thread::scope(|scope| {
                let jobs: Vec<_> = batch
                    .iter()
                    .map(|candidate| {
                        let me = &me;
                        scope.spawn(move || (*candidate, scan(client, &candidate.key, me)))
                    })
                    .collect();
                jobs.into_iter()
                    .map(|job| job.join().map_err(|_| "Could not read Jira comments.".into()))
                    .collect::<Result<Vec<_>>>()
            })?;
            let mut saved = self
                .checked
                .lock()
                .map_err(|_| "Could not load notifications.")?;
            for (candidate, notes) in scanned {
                // An issue whose comments cannot be read is retried on the next refresh.
                let Ok(notes) = notes else { continue };
                saved.insert(
                    candidate.key.clone(),
                    Checked {
                        updated: candidate.updated.clone(),
                        notes: notes.clone(),
                    },
                );
                checked.push((candidate, notes));
            }
        }
        if let Ok(mut saved) = self.checked.lock() {
            let keys: Vec<&str> = candidates.iter().map(|c| c.key.as_str()).collect();
            saved.retain(|key, _| keys.contains(&key.as_str()));
        }

        let cutoff = Timestamp::now().as_second() - DAYS * DAY;
        let read = self
            .read
            .lock()
            .map_err(|_| "Could not load notification state.")?
            .clone();
        let mut items = Vec::new();
        for (candidate, notes) in &checked {
            if mentions(&candidate.description, &me) {
                let updated = timestamp(&candidate.updated).unwrap_or_else(Timestamp::now);
                // A changed description counts as new, so its mention is unread again.
                let id = format!("desc-{}-{}", candidate.issue_id, updated.as_millisecond());
                let read_flag = read.contains_key(&id);
                items.push((
                    updated,
                    json!({
                        "id": id, "key": candidate.key, "summary": candidate.summary,
                        "status": candidate.status, "assignee": candidate.assignee,
                        "author": "Description", "created": updated.as_millisecond(),
                        "text": preview(&candidate.description, &me), "reason": "mention",
                        "read": read_flag, "comment": null, "description": true,
                    }),
                ));
            }
            let involved = candidate.involved;
            for note in notes {
                if note.author_id == me || note.created.as_second() < cutoff {
                    continue;
                }
                let reason = if note.mention {
                    "mention"
                } else if involved {
                    "comment"
                } else {
                    continue;
                };
                items.push((
                    note.created,
                    json!({
                        "id": note.id, "key": candidate.key, "summary": candidate.summary,
                        "status": candidate.status, "assignee": candidate.assignee,
                        "author": note.author, "created": note.created.as_millisecond(),
                        "text": note.text, "reason": reason,
                        "read": read.contains_key(&note.id),
                        "comment": note.id, "description": false,
                    }),
                ));
            }
        }
        items.sort_by_key(|(created, _)| std::cmp::Reverse(*created));
        let unread = items
            .iter()
            .filter(|(_, item)| item["read"] == false)
            .count();
        let items: Vec<Value> = items
            .into_iter()
            .take(LIMIT)
            .map(|(_, item)| item)
            .collect();
        Ok(json!({"items": items, "unread": unread}))
    }

    /// Marks comments as read or unread. Marks are saved next to the settings.
    pub fn mark(&self, data: &Value) -> Result<Value> {
        let ids: Vec<&str> = data["ids"]
            .as_array()
            .ok_or("Choose the notifications to mark.")?
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| valid_mark_id(id))
            .take(500)
            .collect();
        let read = data["read"]
            .as_bool()
            .ok_or("Choose whether the notifications are read or unread.")?;
        let now = Timestamp::now().as_second();
        let mut marks = self
            .read
            .lock()
            .map_err(|_| "Could not save notification state.")?;
        marks.retain(|_, marked| now - *marked < KEEP_READ_DAYS * DAY);
        for id in ids {
            if read {
                marks.insert(id.to_owned(), now);
            } else {
                marks.remove(id);
            }
        }
        if let Some(path) = self.file.get() {
            save(path, &marks)?;
        }
        Ok(Value::Null)
    }
}

fn save(path: &PathBuf, marks: &HashMap<String, i64>) -> Result<()> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, json!({"read": marks}).to_string())
        .and_then(|_| std::fs::rename(&temporary, path))
        .map_err(|error| format!("Could not save notification state. {error}"))
}

/// Adds the issues that a search finds. `involved` marks issues the user is part of.
fn search(
    client: &Client,
    jql: &str,
    involved: bool,
    found: &mut BTreeMap<String, Candidate>,
) -> Result<()> {
    let mut body = json!({"jql": jql, "fields": ["summary", "updated", "comment", "status", "assignee", "description"], "maxResults": 100});
    // Three pages cover the most recently updated issues. Older ones are not checked.
    for _ in 0..3 {
        let page = client.json("POST", "rest/api/3/search/jql", &[], Some(body.clone()))?;
        for issue in page["issues"]
            .as_array()
            .ok_or("Jira returned an unreadable issue list.")?
        {
            let key = crate::issue_key(issue)?.to_owned();
            let embedded = embedded_comments(&issue["fields"]["comment"]);
            let candidate = found.entry(key.clone()).or_insert_with(|| Candidate {
                key,
                issue_id: issue["id"].as_str().unwrap_or_default().to_owned(),
                description: issue["fields"]["description"].clone(),
                embedded: embedded.clone(),
                summary: issue["fields"]["summary"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                status: issue["fields"]["status"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                assignee: issue["fields"]["assignee"]["displayName"]
                    .as_str()
                    .unwrap_or("Unassigned")
                    .to_owned(),
                updated: issue["fields"]["updated"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                involved: false,
            });
            candidate.involved |= involved;
            if candidate.embedded.is_none() {
                candidate.embedded = embedded;
            }
        }
        match page["nextPageToken"].as_str().filter(|token| !token.is_empty()) {
            Some(token) if page["isLast"] != true => body["nextPageToken"] = json!(token),
            _ => break,
        }
    }
    Ok(())
}

/// The comments that a search result carries, if Jira included all of them.
fn embedded_comments(field: &Value) -> Option<Vec<Value>> {
    let comments = field["comments"].as_array()?;
    (field["total"].as_u64()? <= comments.len() as u64).then(|| comments.clone())
}

/// Reads an issue's comments and notes which ones mention the account.
fn scan(client: &Client, key: &str, account: &str) -> Result<Vec<Note>> {
    let comments = client.comments(&format!("rest/api/3/issue/{key}"))?;
    Ok(notes_of(&comments, account))
}

fn notes_of(comments: &[Value], account: &str) -> Vec<Note> {
    comments
        .iter()
        .filter_map(|comment| {
            Some(Note {
                id: comment_id(&comment["id"])?,
                author_id: comment["author"]["accountId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                author: comment["author"]["displayName"]
                    .as_str()
                    .unwrap_or("Unknown")
                    .to_owned(),
                created: timestamp(comment["created"].as_str()?)?,
                text: preview(&comment["body"], account),
                mention: mentions(&comment["body"], account),
            })
        })
        .collect()
}

/// Whether an Atlassian document mentions the account.
fn mentions(node: &Value, account: &str) -> bool {
    (node["type"] == "mention" && node["attrs"]["id"].as_str() == Some(account))
        || node["content"]
            .as_array()
            .is_some_and(|children| children.iter().any(|child| mentions(child, account)))
}

/// Comment IDs are digits. Description mentions are `desc-` followed by digits and dashes.
fn valid_mark_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The name of the first mention of the account, as written in the document.
fn mention_name(node: &Value, account: &str) -> Option<String> {
    if node["type"] == "mention" && node["attrs"]["id"].as_str() == Some(account) {
        return node["attrs"]["text"].as_str().map(str::to_owned);
    }
    node["content"]
        .as_array()?
        .iter()
        .find_map(|child| mention_name(child, account))
}

/// Text for a comment or description: the words around the first mention of the account,
/// or the start of the text when the account is not mentioned.
fn preview(doc: &Value, account: &str) -> String {
    let (text, _) = plain_text(doc);
    if let Some(name) = mention_name(doc, account) {
        if let Some(at) = text.find(&name) {
            let before: Vec<char> = text[..at].chars().collect();
            let start = before.len().saturating_sub(60);
            let lead = if start > 0 { "…" } else { "" };
            let after: String = text[at..].chars().take(SNIPPET).collect();
            let tail = if text[at..].chars().count() > SNIPPET { "…" } else { "" };
            let around: String = before[start..].iter().collect();
            return format!("{lead}{around}{after}{tail}");
        }
    }
    snippet(&text)
}

fn snippet(text: &str) -> String {
    let mut short: String = text.chars().take(SNIPPET).collect();
    if text.chars().count() > SNIPPET {
        short.push('…');
    }
    short
}
