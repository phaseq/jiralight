use crate::{Client, Result};
use chrono::{DateTime, Days, Local, NaiveDate, TimeZone, Utc};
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
    start: i64,
    end: i64,
}

impl Day {
    #[cfg(test)]
    pub(crate) fn fixture(start: &str, end: &str) -> Self {
        Self {
            start: parse_started(start).unwrap(),
            end: parse_started(end).unwrap(),
        }
    }

    pub fn current() -> Result<Self> {
        let today = Local::now().date_naive();
        let tomorrow = today.succ_opt().ok_or("Could not find tomorrow's date.")?;
        Ok(Self {
            start: first_local_instant(today)?,
            end: first_local_instant(tomorrow)?,
        })
    }

    pub fn until(self) -> i64 {
        (self.end - Utc::now().timestamp_millis()).max(1)
    }
}

fn first_local_instant(date: NaiveDate) -> Result<i64> {
    let midnight = date.and_hms_opt(0, 0, 0).ok_or("Invalid local date.")?;
    // Use the earliest side of an overlap and the first valid time after a gap.
    for minute in 0..=24 * 60 {
        let local = midnight + chrono::TimeDelta::minutes(minute);
        if let Some(time) = Local.from_local_datetime(&local).earliest() {
            return Ok(time.timestamp_millis());
        }
    }
    Err("Could not find the start of this local day.".into())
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
    let first = DateTime::from_timestamp_millis(day.start)
        .and_then(|date| date.date_naive().checked_sub_days(Days::new(1)))
        .ok_or("Invalid worklog window.")?;
    let last = DateTime::from_timestamp_millis(day.end)
        .and_then(|date| date.date_naive().checked_add_days(Days::new(1)))
        .ok_or("Invalid worklog window.")?;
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
    let lower = day.start.saturating_sub(1).to_string();
    let upper = day.end.to_string();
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
                .and_then(parse_started)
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

fn parse_started(value: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(value)
        .or_else(|_| DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .ok()
        .map(|date| date.timestamp_millis())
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
