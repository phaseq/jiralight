use crate::{timestamp, Client, Result};
use jiff::{tz::Offset, Timestamp, ZonedDateTime};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Worklogs {
    account: Mutex<Option<String>>,
    recent: Mutex<HashMap<String, Instant>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Day {
    start: Timestamp,
    end: Timestamp,
}

impl Day {
    #[cfg(test)]
    pub(crate) fn fixture(start: &str, end: &str) -> Self {
        Self {
            start: timestamp(start).unwrap(),
            end: timestamp(end).unwrap(),
        }
    }

    pub fn current() -> Result<Self> {
        let today = ZonedDateTime::now();
        let start = today.start_of_day().map_err(|e| e.to_string())?;
        let end = today
            .date()
            .tomorrow()
            .and_then(|date| date.to_zoned_datetime(today.time_zone().clone()))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            start: start.timestamp(),
            end: end.timestamp(),
        })
    }

    pub fn until(self) -> i64 {
        (self.end.as_millisecond() - Timestamp::now().as_millisecond()).max(1)
    }
}

impl Worklogs {
    pub fn record(&self, issue: &str) {
        if let Ok(mut recent) = self.recent.lock() {
            let now = Instant::now();
            recent.retain(|_, recorded| now.duration_since(*recorded) < Duration::from_secs(900));
            recent.insert(issue.to_owned(), now);
        }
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

    pub fn today(&self, client: &Client, day: Day) -> Result<Value> {
        let account = self.account(client)?;
        let mut issues = search_issues(client, day)?;
        {
            // Search indexes may lag behind a worklog just posted by this client.
            let mut recent = self
                .recent
                .lock()
                .map_err(|_| "Could not load recent worklogs.")?;
            recent.retain(|_, recorded| recorded.elapsed() < Duration::from_secs(900));
            issues.extend(recent.keys().cloned());
        }
        let issues: Vec<_> = issues.into_iter().collect();
        let mut total = 0u64;
        for batch in issues.chunks(4) {
            let subtotal = std::thread::scope(|scope| {
                let jobs: Vec<_> = batch
                    .iter()
                    .map(|issue| {
                        let account = &account;
                        scope.spawn(move || issue_total(client, issue, account, day))
                    })
                    .collect();
                jobs.into_iter().try_fold(0u64, |total, job| {
                    let value = job.join().map_err(|_| "Could not read Jira worklogs.")??;
                    Ok::<_, String>(total.saturating_add(value))
                })
            })?;
            total = total.saturating_add(subtotal);
        }
        Ok(json!({"seconds": total, "display": format_time(total)}))
    }
}

fn search_issues(client: &Client, day: Day) -> Result<BTreeSet<String>> {
    // JQL exposes calendar dates for worklogs. Cover time zone differences in
    // the search and use exact local-midnight instants when counting worklogs.
    let first = Offset::UTC.to_datetime(day.start).date().yesterday();
    let last = Offset::UTC.to_datetime(day.end).date().tomorrow();
    let (first, last) = (
        first.map_err(|e| e.to_string())?,
        last.map_err(|e| e.to_string())?,
    );
    let dates = format!(r#"worklogDate >= "{first}" AND worklogDate <= "{last}""#);
    let preferred = format!("worklogAuthor = currentUser() AND {dates}");
    match search_candidates(client, &preferred) {
        Err(error)
            if error.starts_with("Jira returned HTTP 400")
                && error.to_ascii_lowercase().contains("worklogauthor") =>
        {
            search_candidates(client, &dates)
        }
        result => result,
    }
}

fn search_candidates(client: &Client, jql: &str) -> Result<BTreeSet<String>> {
    let mut body = json!({"jql": jql, "fields": ["key"], "maxResults": 100});
    let mut issues = BTreeSet::new();
    let mut seen_tokens = HashSet::new();
    loop {
        let page = client.json("POST", "rest/api/3/search/jql", &[], Some(body.clone()))?;
        for entry in page["issues"]
            .as_array()
            .ok_or("Jira returned an unreadable worklog search.")?
        {
            issues.insert(crate::issue_key(entry)?.to_owned());
        }
        let next = page["nextPageToken"]
            .as_str()
            .filter(|token| !token.is_empty());
        if page["isLast"] == true || next.is_none() {
            return Ok(issues);
        }
        let next = next.unwrap_or_default();
        if !seen_tokens.insert(next.to_owned()) {
            return Err("Jira repeated a worklog search page.".into());
        }
        body["nextPageToken"] = json!(next);
    }
}

fn issue_total(client: &Client, issue: &str, account: &str, day: Day) -> Result<u64> {
    let path = format!("rest/api/3/issue/{issue}/worklog");
    let lower = (day.start.as_millisecond() - 1).to_string();
    let upper = day.end.as_millisecond().to_string();
    let mut total = 0u64;
    let mut offset = 0;
    let mut seen = HashSet::new();
    loop {
        let page = client.json(
            "GET",
            &path,
            &[
                ("startAt", &offset.to_string()),
                ("maxResults", "100"),
                ("startedAfter", &lower),
                ("startedBefore", &upper),
            ],
            None,
        )?;
        let logs = page["worklogs"]
            .as_array()
            .ok_or("Jira returned unreadable worklogs.")?;
        let mut new_logs = 0;
        for log in logs {
            let id = log["id"]
                .as_str()
                .ok_or("Jira returned a worklog without an ID.")?;
            if !seen.insert(id.to_owned()) {
                continue;
            }
            new_logs += 1;
            if log["author"]["accountId"].as_str() != Some(account) {
                continue;
            }
            let started = log["started"]
                .as_str()
                .and_then(timestamp)
                .ok_or("Jira returned an invalid worklog date.")?;
            if (day.start..day.end).contains(&started) {
                let seconds = log["timeSpentSeconds"]
                    .as_u64()
                    .ok_or("Jira returned an invalid worklog duration.")?;
                total = total.saturating_add(seconds);
            }
        }
        offset += logs.len();
        if logs.is_empty()
            || page["total"]
                .as_u64()
                .is_some_and(|count| offset as u64 >= count)
        {
            return Ok(total);
        }
        if new_logs == 0 {
            return Err("Jira repeated a worklog page.".into());
        }
    }
}

fn format_time(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = seconds / 60 % 60;
    match (hours, minutes, seconds) {
        (0, 0, 0) => "0m".into(),
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, _) => format!("{minutes}m"),
        (hours, 0, _) => format!("{hours}h"),
        (hours, minutes, _) => format!("{hours}h {minutes}m"),
    }
}
