mod cache;
mod comment;
mod download;
mod inbox;
mod media;
mod people;
mod prefetch;
mod rovo;
mod search;
#[cfg(test)]
mod tests;
mod workflows;
mod worklogs;

use base64::{engine::general_purpose::STANDARD, Engine};
use jiff::{tz::TimeZone, Timestamp};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use ureq::http::{Response, Uri};
use ureq::{Agent, Body};

type Result<T> = std::result::Result<T, String>;

pub struct Settings {
    site: String,
    email: String,
    token: String,
    board: u64,
    cloud_id: String,
    /// Separate API token for Rovo search. Empty turns Rovo off.
    rovo_token: String,
}

pub struct Client {
    /// Site origin without a trailing slash, such as `https://team.atlassian.net`.
    site: String,
    /// API base without a trailing slash. Scoped tokens use the Atlassian API gateway.
    api: String,
    authorization: String,
    board: u64,
    http: Agent,
    fields: Mutex<Option<Fields>>,
    /// Key of the board's project. See `search`.
    project: OnceLock<String>,
    /// Authorization for Rovo search, if set up. See `rovo`.
    rovo: Option<String>,
    cloud: OnceLock<String>,
    cache: cache::Cache,
    workflows: workflows::Workflows,
    worklogs: worklogs::Worklogs,
    people: people::People,
    inbox: inbox::Inbox,
    /// Cache for attachments opened in a viewer. See `download::opened_files`.
    files: std::path::PathBuf,
    #[cfg(test)]
    fixture: Option<tests::Transport>,
}

#[derive(Clone, Default)]
struct Fields {
    sprint: Option<String>,
    points: Option<String>,
    customer: Option<String>,
    merged: Option<String>,
    changelog: Option<String>,
    board_estimates_points: bool,
}

impl Client {
    pub fn from_json(settings: &str) -> Result<Self> {
        let invalid = "Invalid connection settings.";
        let data: Value = serde_json::from_str(settings).map_err(|_| invalid)?;
        let text = |key: &str| data[key].as_str().unwrap_or_default().to_owned();
        Self::new(Settings {
            site: text("site"),
            email: text("email"),
            token: text("token"),
            board: data["board"].as_u64().ok_or(invalid)?,
            cloud_id: text("cloud_id"),
            rovo_token: text("rovo_token"),
        })
    }

    /// Keeps the notification read marks in `path`. See `inbox`.
    pub fn set_inbox_file(&self, path: std::path::PathBuf) {
        self.inbox.set_file(path);
    }

    pub fn new(settings: Settings) -> Result<Self> {
        let uri: Uri = settings
            .site
            .trim()
            .parse()
            .map_err(|_| "Enter a Jira Cloud site URL, such as https://team.atlassian.net.")?;
        let host = uri_host(&uri)
            .filter(|host| host.ends_with(".atlassian.net"))
            .filter(|_| uri.scheme_str() == Some("https") && uri.port().is_none())
            .ok_or("Enter the HTTPS address of your Jira Cloud site.")?;
        let site = format!("https://{host}");
        let email = settings.email.trim();
        let token = settings.token.trim();
        if email.is_empty() || token.is_empty() || settings.board == 0 {
            return Err("Enter your Jira email, API token, and numeric board ID.".into());
        }
        let cloud_id = settings.cloud_id.trim();
        let api = if cloud_id.is_empty() {
            site.clone()
        } else {
            if !is_uuid(cloud_id) {
                return Err("Enter a valid Cloud ID for a scoped API token.".into());
            }
            format!("https://api.atlassian.com/ex/jira/{cloud_id}")
        };
        let basic = |token: &str| format!("Basic {}", STANDARD.encode(format!("{email}:{token}")));
        let rovo_token = settings.rovo_token.trim();
        let cloud = OnceLock::new();
        if !cloud_id.is_empty() {
            let _ = cloud.set(cloud_id.to_owned());
        }
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(120)))
            .timeout_connect(Some(Duration::from_secs(10)))
            .max_redirects(0)
            .build();
        Ok(Self {
            site,
            api,
            authorization: basic(token),
            board: settings.board,
            http: config.into(),
            fields: Mutex::new(None),
            project: OnceLock::new(),
            rovo: (!rovo_token.is_empty()).then(|| basic(rovo_token)),
            cloud,
            cache: cache::Cache::default(),
            workflows: workflows::Workflows::default(),
            worklogs: worklogs::Worklogs::default(),
            people: people::People::default(),
            inbox: inbox::Inbox::default(),
            files: download::opened_files(&host),
            #[cfg(test)]
            fixture: None,
        })
    }

    pub fn call(&self, command: &str, data: &Value) -> Result<Value> {
        match command {
            "sprints" => self.sprints(data["selected"].as_u64().filter(|id| *id != 0)),
            "clear_cache" => {
                self.cache.clear();
                Ok(Value::Null)
            }
            "issues" => self.issues(if data["backlog"] == true {
                None
            } else {
                Some(number(data, "sprint")?)
            }),
            "search" => self.search(data),
            "rovo_search" => self.rovo_search(data),
            "issues_by_key" => {
                let keys: Vec<String> = data["keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|key| valid_issue_key(key))
                    .map(str::to_owned)
                    .collect();
                self.issues_by_key(&keys)
            }
            "cached_detail" => {
                let key = issue_key(data)?;
                let (detail, _) = self.cache.lookup(&format!("issue:{key}"));
                Ok(with_board_fields(detail.unwrap_or_default(), data))
            }
            "detail" => {
                let key = issue_key(data)?;
                self.cached(format!("issue:{key}"), || self.detail(key))
            }
            "transition_options" => self.workflows.options(self, data),
            "today_work" => self.worklogs.today(self, worklogs::Day::current()?),
            "today_rollover" => Ok(json!(worklogs::Day::current()?.until())),
            "assign" => self.assign(issue_key(data)?, data),
            "transition" | "points" | "worklog" => {
                let key = issue_key(data)?;
                let saved = match command {
                    "transition" => {
                        let outcome = self.transition(key, data);
                        self.workflows.invalidate(key);
                        if outcome.is_ok() {
                            self.cache.remove(&format!("issue:{key}"));
                        }
                        outcome
                    }
                    "points" => self.points(key, data),
                    _ => self.worklog(key, data),
                }?;
                if command == "worklog" {
                    self.worklogs.record(key);
                }
                Ok(saved)
            }
            "comment" => self.comment(issue_key(data)?, data),
            "prepare_comment" => {
                let body = self.comment_body(data, true)?;
                let blocks = media::Media::new(&self.site, &[]).blocks(&body);
                Ok(json!({"body": body, "blocks": blocks}))
            }
            "changelog" => self.changelog(issue_key(data)?, data),
            "users" => self.people.load(self),
            "inbox" => self.inbox.list(self),
            "inbox_read" => self.inbox.mark(data),
            "download" => self.download(data),
            "attachment_file" => self.attachment_file(data),
            "download_all" => self.download_all(data),
            "preview" => self.preview(data),
            "prefetch_details" => self.prefetch_details(data),
            "resolve_media" => {
                self.cached(format!("media:{data}"), || Ok(media::resolve(self, data)))
            }
            _ => Err("Unknown Jira operation.".into()),
        }
    }

    fn cached(&self, key: String, load: impl FnOnce() -> Result<Value>) -> Result<Value> {
        let (cached, generation) = self.cache.lookup(&key);
        if let Some(value) = cached {
            return Ok(value);
        }
        let value = load()?;
        self.cache.insert(key, &value, generation);
        Ok(value)
    }

    /// Sends a request to a path relative to the API base. ureq percent-encodes the query.
    fn send(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        payload: Option<Value>,
    ) -> Result<Response<Body>> {
        #[cfg(test)]
        if let Some(fixture) = &self.fixture {
            return fixture(method, &format!("/{path}"), query, payload);
        }
        let url = format!("{}/{path}", self.api);
        let query = query.iter().copied();
        let response = match method {
            "GET" => self
                .http
                .get(&url)
                .query_pairs(query)
                .header("Authorization", &self.authorization)
                .header("Accept", "application/json")
                .call(),
            "PUT" | "POST" => {
                let request = if method == "PUT" {
                    self.http.put(&url)
                } else {
                    self.http.post(&url)
                };
                request
                    .query_pairs(query)
                    .header("Authorization", &self.authorization)
                    .header("Accept", "application/json")
                    .content_type("application/json")
                    .send(payload.unwrap_or(Value::Null).to_string())
            }
            _ => return Err("Invalid Jira request method.".into()),
        };
        response.map_err(|_| "Could not reach Jira. Check your connection and try again.".into())
    }

    fn json(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        payload: Option<Value>,
    ) -> Result<Value> {
        let response = self.send(method, path, query, payload)?;
        if !response.status().is_success() {
            return Err(api_error(response));
        }
        if response.status().as_u16() == 204 {
            return Ok(Value::Null);
        }
        read_json(response, 32 * 1024 * 1024)
            .ok_or_else(|| "Jira returned an unreadable response.".into())
    }

    fn field_map(&self) -> Result<Fields> {
        let mut saved = self
            .fields
            .lock()
            .map_err(|_| "Could not load Jira fields.")?;
        if let Some(fields) = saved.as_ref() {
            return Ok(fields.clone());
        }
        let config = self.json(
            "GET",
            &format!("rest/agile/1.0/board/{}/configuration", self.board),
            &[],
            None,
        );
        let config = match config {
            Ok(config) => config,
            Err(error) if error.starts_with("Jira returned HTTP 403") => Value::Null,
            Err(error) => return Err(error),
        };
        let catalog = self.json("GET", "rest/api/3/field", &[], None)?;
        let all = catalog
            .as_array()
            .ok_or("Jira returned an unreadable field list.")?;
        let project_id = config.pointer("/location/projectId").and_then(|id| {
            id.as_u64()
                .map(|n| n.to_string())
                .or_else(|| id.as_str().map(str::to_owned))
        });
        let discover = |names: &[&str], schema: &str| {
            let matching: Vec<_> = all
                .iter()
                .filter(|field| {
                    field["id"].as_str().is_some_and(valid_custom_id)
                        && (field["name"].as_str().is_some_and(|label| {
                            names.iter().any(|name| label.eq_ignore_ascii_case(name))
                        }) || (!schema.is_empty()
                            && field["schema"]["custom"].as_str() == Some(schema)))
                })
                .collect();
            let scoped: Vec<_> = matching
                .iter()
                .copied()
                .filter(|field| {
                    let scope = &field["scope"]["project"]["id"];
                    project_id.as_ref().is_some_and(|project| {
                        scope.as_str() == Some(project)
                            || project
                                .parse::<u64>()
                                .ok()
                                .is_some_and(|id| scope.as_u64() == Some(id))
                    })
                })
                .collect();
            let global: Vec<_> = matching
                .iter()
                .copied()
                .filter(|field| field["scope"].is_null())
                .collect();
            let selected = match scoped.as_slice() {
                [field] => Some(*field),
                [] => match global.as_slice() {
                    [field] => Some(*field),
                    _ => None,
                },
                _ => None,
            };
            selected.and_then(|field| field["id"].as_str().map(str::to_owned))
        };
        let configured_points = config
            .pointer("/estimation/field/fieldId")
            .and_then(Value::as_str)
            .filter(|id| valid_custom_id(id))
            .filter(|id| {
                all.iter().any(|field| {
                    field["id"].as_str() == Some(id)
                        && field["schema"]["type"].as_str() == Some("number")
                })
            });
        let fields = Fields {
            sprint: discover(&["Sprint"], "com.pyxis.greenhopper.jira:gh-sprint"),
            points: configured_points.map(str::to_owned).or_else(|| {
                discover(
                    &["Story Points", "Story point estimate"],
                    "com.pyxis.greenhopper.jira:jsw-story-points",
                )
            }),
            customer: discover(&["Customer"], ""),
            merged: discover(&["Merged to"], ""),
            changelog: discover(&["Changelog"], ""),
            board_estimates_points: configured_points.is_some()
                && config["estimation"]["type"] == "field",
        };
        *saved = Some(fields.clone());
        Ok(fields)
    }

    fn sprints(&self, selected: Option<u64>) -> Result<Value> {
        // The sprint's issues need the board's fields next, so look them up meanwhile.
        // A failure here is reported by the request that needs the fields.
        std::thread::scope(|scope| {
            scope.spawn(|| self.field_map().ok());
            self.sprint_list(selected)
        })
    }

    fn sprint_list(&self, selected: Option<u64>) -> Result<Value> {
        let path = format!("rest/agile/1.0/board/{}/sprint", self.board);
        let mut start = 0;
        let mut sprints = Vec::new();
        loop {
            let page = self.json(
                "GET",
                &path,
                &[
                    ("state", "active,future"),
                    ("startAt", &start.to_string()),
                    ("maxResults", "50"),
                ],
                None,
            )?;
            let values = page["values"]
                .as_array()
                .ok_or("Jira returned an unreadable sprint list.")?;
            for sprint in values {
                sprints.push(
                    json!({"id": sprint["id"], "name": sprint["name"], "state": sprint["state"]}),
                );
            }
            start += values.len();
            if page["isLast"] == true || values.is_empty() {
                break;
            }
        }
        sprints.sort_by_key(|sprint| sprint["state"] != "active");
        if let Some(id) = selected.filter(|id| !sprints.iter().any(|entry| entry["id"] == *id)) {
            if let Ok(saved) = self.json("GET", &format!("rest/agile/1.0/sprint/{id}"), &[], None) {
                if saved["id"] == id && saved["name"].is_string() {
                    sprints.push(json!({"id": id, "name": saved["name"], "state": saved["state"]}));
                }
            }
        }
        Ok(json!(sprints))
    }

    /// Returns a sprint's issues, or the backlog's (issues without a sprint) for `None`.
    fn issues(&self, sprint: Option<u64>) -> Result<Value> {
        let fields = self.field_map()?;
        let columns = board_columns(&fields).join(",");
        if sprint.is_none() {
            return self.backlog(&fields, &columns);
        }
        let path = format!(
            "rest/software/1.0/board/{}/sprint/{}/issue",
            self.board,
            sprint.unwrap_or_default()
        );
        let mut next = None;
        let mut issues = Vec::new();
        loop {
            let mut query = vec![("fields", columns.as_str()), ("maxResults", "100")];
            if let Some(token) = next.as_deref() {
                query.push(("nextPageToken", token));
            }
            let page = self.json("GET", &path, &query, None)?;
            for issue in page["issues"]
                .as_array()
                .ok_or("Jira returned an unreadable issue list.")?
            {
                issues.push(board_row(issue, &fields));
            }
            let token = page["nextPageToken"]
                .as_str()
                .filter(|token| !token.is_empty());
            if page["isLast"] == true || token.is_none() {
                break;
            }
            if token == next.as_deref() {
                return Err("Jira repeated an issue page. Refresh the sprint to try again.".into());
            }
            next = token.map(str::to_owned);
        }
        Ok(json!({"issues": issues, "can_edit_points": fields.points.is_some()}))
    }

    /// Returns the board's backlog: its open issues that are in no sprint.
    fn backlog(&self, fields: &Fields, columns: &str) -> Result<Value> {
        let path = format!("rest/agile/1.0/board/{}/backlog", self.board);
        let mut start = 0;
        let mut issues = Vec::new();
        loop {
            let page = self.json(
                "GET",
                &path,
                &[
                    ("fields", columns),
                    ("startAt", &start.to_string()),
                    ("maxResults", "100"),
                ],
                None,
            )?;
            let values = page["issues"]
                .as_array()
                .ok_or("Jira returned an unreadable backlog.")?;
            issues.extend(values.iter().map(|issue| board_row(issue, fields)));
            start += values.len();
            if values.is_empty()
                || page["total"]
                    .as_u64()
                    .is_some_and(|total| start as u64 >= total)
            {
                break;
            }
        }
        Ok(json!({"issues": issues, "can_edit_points": fields.points.is_some()}))
    }

    fn detail(&self, key: &str) -> Result<Value> {
        let path = format!("rest/api/3/issue/{key}");
        // Only the comment resource reports reply threads, so load it alongside the issue.
        let (issue, comments) = std::thread::scope(|scope| {
            let comments = scope.spawn(|| self.comments(&path));
            let issue = self.issue_fields(&path);
            let comments = comments
                .join()
                .unwrap_or_else(|_| Err("Could not load Jira comments.".into()));
            (issue, comments)
        });
        let ((issue, fields), comments) = (issue?, comments?);
        Ok(self.compose_detail(key, &issue["fields"], &comments, &fields))
    }

    /// Builds the details the apps show from an issue's fields and its comment list.
    fn compose_detail(
        &self,
        key: &str,
        data: &Value,
        comments: &[Value],
        fields: &Fields,
    ) -> Value {
        let attachments = data["attachment"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut media = media::Media::new(&self.site, attachments);
        let description = media.blocks(&data["description"]);
        let comments: Vec<_> = threads(comments)
            .into_iter()
            .map(|(comment, thread)| {
                let author = &comment["author"];
                json!({
                    "id": comment["id"], "thread": thread, "reply": comment["id"] != thread,
                    "author": author["displayName"], "author_id": author["accountId"],
                    "created": comment["created"].as_str().and_then(timestamp).map(Timestamp::as_millisecond),
                    "blocks": media.blocks(&comment["body"])
                })
            })
            .collect();
        let priority = display(&data["priority"]);
        let changelog = plain_text(field(data, &fields.changelog));
        json!({
            "key": key, "summary": data["summary"], "status": data["status"]["name"],
            "priority": priority,
            "url": format!("{}/browse/{key}", self.site),
            "description": description,
            "comments": comments,
            "inline_media": media.plan(),
            // Null when the board has no Changelog field. Formatted values lose
            // their formatting when edited as plain text.
            "changelog": fields.changelog.as_ref().map(|_| &changelog.0),
            "changelog_formatted": changelog.1,
            "attachments": attachments.iter().map(|a| json!({
                "id": a["id"], "name": a["filename"], "size": a["size"], "image": media::is_image(a)
            })).collect::<Vec<_>>(),
            "fields": [
                ["Fix versions", &display(&data["fixVersions"])],
                ["Merged to", &display(field(data, &fields.merged))],
                ["Changelog", &changelog.0],
                ["Assignee", &display(&data["assignee"])],
                ["Reporter", &display(&data["reporter"])],
                ["Priority", &priority],
                ["Customer", &display(field(data, &fields.customer))],
                ["Sprint", &display(field(data, &fields.sprint))],
                ["Story Points", &display(field(data, &fields.points))]
            ]
        })
    }

    fn issue_fields(&self, path: &str) -> Result<(Value, Fields)> {
        let fields = self.field_map()?;
        let columns = detail_columns(&fields).join(",");
        let issue = self.json("GET", path, &[("fields", &columns)], None)?;
        Ok((issue, fields))
    }

    fn comments(&self, issue_path: &str) -> Result<Vec<Value>> {
        let path = format!("{issue_path}/comment");
        let mut comments = Vec::new();
        loop {
            let page = self.json(
                "GET",
                &path,
                &[
                    ("startAt", &comments.len().to_string()),
                    ("maxResults", "100"),
                    ("orderBy", "created"),
                ],
                None,
            )?;
            let values = page["comments"]
                .as_array()
                .ok_or("Jira returned an unreadable comment list.")?;
            comments.extend(values.iter().cloned());
            if values.is_empty()
                || page["total"]
                    .as_u64()
                    .is_some_and(|total| comments.len() as u64 >= total)
            {
                return Ok(comments);
            }
        }
    }

    fn transitions(&self, key: &str) -> Result<Value> {
        let data = self.json(
            "GET",
            &format!("rest/api/3/issue/{key}/transitions"),
            &[("expand", "transitions.fields")],
            None,
        )?;
        let transitions = data["transitions"]
            .as_array()
            .ok_or("Jira returned an unreadable transition list.")?;
        let changelog = self.field_map()?.changelog;
        Ok(json!(transitions.iter().map(|transition| {
            let mut required = Vec::new();
            for (key, meta) in transition["fields"].as_object().into_iter().flatten() {
                // The app offers the Changelog on every transition that shows it.
                if meta["required"] != true || meta["hasDefaultValue"] == true || Some(key) == changelog.as_ref() {
                    continue;
                }
                let label = meta["name"].as_str().unwrap_or(key);
                let choices: Vec<_> = meta["allowedValues"].as_array().into_iter().flatten().filter_map(|choice| {
                    let label = display(choice);
                    if label.is_empty() {
                        return None;
                    }
                    let value = if choice.is_string() || choice.is_number() {
                        choice.clone()
                    } else if let Some(id) = choice["id"].as_str() {
                        json!({"id": id})
                    } else {
                        let id = choice["accountId"].as_str()?;
                        json!({"accountId": id})
                    };
                    Some(json!({"label": label, "value": value}))
                }).collect();
                let kind = if meta["schema"]["type"] == "array" {
                    "unsupported"
                } else if !choices.is_empty() {
                    "choice"
                } else if meta["schema"]["type"] == "string" {
                    if key == "description" || meta["schema"]["custom"].as_str().is_some_and(|s| s.ends_with(":textarea")) {
                        "document"
                    } else {
                        "text"
                    }
                } else if meta["schema"]["type"] == "number" {
                    "number"
                } else {
                    "unsupported"
                };
                required.push(json!({"key": key, "label": label, "kind": kind, "options": choices}));
            }
            // A workflow validator can require the Changelog without marking it required here.
            let offers_changelog = changelog.as_ref().is_some_and(|id| transition["fields"].get(id).is_some());
            json!({"id": transition["id"], "name": transition["name"], "status": transition["to"]["name"],
                   "required": required, "changelog": offers_changelog})
        }).collect::<Vec<_>>()))
    }

    fn transition(&self, key: &str, data: &Value) -> Result<Value> {
        let id = string(data, "id")?;
        let mut payload = json!({"transition": {"id": id}});
        if let Some(fields) = data["fields"].as_object() {
            let mut values = serde_json::Map::new();
            for (name, entry) in fields {
                let value = match entry["kind"].as_str() {
                    Some("choice") => entry["value"].clone(),
                    Some("text") => json!(string(entry, "value")?.trim()),
                    Some("document") => document(string(entry, "value")?.trim()),
                    Some("number") => {
                        let value = string(entry, "value")?
                            .trim()
                            .parse::<f64>()
                            .ok()
                            .filter(|value| value.is_finite())
                            .ok_or("Enter a valid number for this transition.")?;
                        json!(value)
                    }
                    _ => {
                        return Err(
                            "Complete this transition in Jira to enter the required fields.".into(),
                        )
                    }
                };
                values.insert(name.clone(), value);
            }
            payload["fields"] = Value::Object(values);
        }
        if let Some(text) = data["changelog"].as_str() {
            let id = self.changelog_field()?;
            payload["fields"][id] = text_document(text.trim());
        }
        self.json(
            "POST",
            &format!("rest/api/3/issue/{key}/transitions"),
            &[],
            Some(payload),
        )
    }

    /// Sets the assignee to a person's account ID, or clears it when `accountId` is null.
    fn assign(&self, key: &str, data: &Value) -> Result<Value> {
        let account = match data.get("accountId") {
            Some(Value::Null) => Value::Null,
            Some(Value::String(id)) if !id.is_empty() => json!(id),
            _ => return Err("Choose a person to assign, or Unassigned.".into()),
        };
        let saved = self.json(
            "PUT",
            &format!("rest/api/3/issue/{key}/assignee"),
            &[],
            Some(json!({"accountId": account})),
        )?;
        self.cache.remove(&format!("issue:{key}"));
        Ok(saved)
    }

    fn points(&self, key: &str, data: &Value) -> Result<Value> {
        let points = string(data, "value")?.trim();
        let value = if points.is_empty() {
            Value::Null
        } else {
            let points = points
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n >= 0.0)
                .ok_or("Enter a nonnegative number of story points, or leave it blank to clear.")?;
            json!(points)
        };
        let fields = self.field_map()?;
        let id = fields
            .points
            .ok_or("Jira did not identify a unique story points field for this board.")?;
        let update = self.json(
            "PUT",
            &format!("rest/api/3/issue/{key}"),
            &[],
            Some(json!({"fields": { (id): value }})),
        );
        if fields.board_estimates_points
            && !value.is_null()
            && update
                .as_ref()
                .is_err_and(|error| error.starts_with("Jira returned HTTP 400"))
        {
            return self.json(
                "PUT",
                &format!("rest/agile/1.0/issue/{key}/estimation"),
                &[("boardId", &self.board.to_string())],
                Some(json!({"value": points})),
            );
        }
        update
    }

    fn worklog(&self, key: &str, data: &Value) -> Result<Value> {
        let duration = string(data, "time")?.trim();
        if duration.is_empty() {
            return Err("Enter a duration such as 30m or 1h 15m.".into());
        }
        let mut worklog = json!({"timeSpent": duration});
        if let Some(started) = data["started"].as_i64() {
            // Jira expects a local time with a numeric offset, such as 2026-11-30T09:00:00.000+0100.
            let started = Timestamp::from_millisecond(started)
                .map_err(|_| "Enter a valid start time.")?
                .to_zoned_datetime(TimeZone::system());
            worklog["started"] = json!(started.strftime("%Y-%m-%dT%H:%M:%S%.3f%z").to_string());
        }
        if let Some(comment) = data["comment"]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            worklog["comment"] = document(comment);
        }
        self.json(
            "POST",
            &format!("rest/api/3/issue/{key}/worklog"),
            &[("adjustEstimate", "leave")],
            Some(worklog),
        )
    }

    /// Replaces the issue's Changelog. Empty text clears it.
    fn changelog(&self, key: &str, data: &Value) -> Result<Value> {
        let id = self.changelog_field()?;
        let value = text_document(string(data, "text")?.trim());
        let path = format!("rest/api/3/issue/{key}");
        self.json("PUT", &path, &[], Some(json!({"fields": { (id): value }})))?;
        self.cache.remove(&format!("issue:{key}"));
        Ok(Value::Null)
    }

    fn changelog_field(&self) -> Result<String> {
        self.field_map()?
            .changelog
            .ok_or_else(|| "Jira did not identify a Changelog field for this board.".into())
    }

    fn comment_body(&self, data: &Value, markdown: bool) -> Result<Value> {
        let text = string(data, "text")?;
        if text.trim().is_empty() {
            return Err("Enter a comment.".into());
        }
        let chosen: Vec<_> = data["mentions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|person| {
                Some(people::Person {
                    id: person["id"].as_str().filter(|id| !id.is_empty())?.into(),
                    name: person["name"].as_str()?.into(),
                })
            })
            .collect();
        let known = self.people.known();
        Ok(if markdown {
            comment::document(text, &chosen, known)
        } else {
            people::document(text.trim(), &chosen, known)
        })
    }

    /// A reply names its thread's top-level comment.
    fn comment(&self, key: &str, data: &Value) -> Result<Value> {
        let body = match data.get("prepared_body") {
            Some(body)
                if body["type"] == "doc"
                    && body["version"] == 1
                    && body["content"]
                        .as_array()
                        .is_some_and(|content| !content.is_empty()) =>
            {
                body.clone()
            }
            Some(_) => return Err("The prepared comment is invalid.".into()),
            None => self.comment_body(data, false)?,
        };
        let thread = match data["thread"].as_str() {
            Some(id) => Some(id.parse::<u64>().map_err(|_| "Invalid comment thread.")?),
            None => None,
        };
        let mut payload = json!({"body": body});
        if let Some(thread) = thread {
            payload["parentId"] = json!(thread);
        }
        let path = format!("rest/api/3/issue/{key}/comment");
        let created = self.json("POST", &path, &[], Some(payload))?;
        self.cache.remove(&format!("issue:{key}"));
        let Some(thread) = thread else {
            return Ok(json!({"reply": false, "threaded": false}));
        };
        // Report whether Jira attached the reply, so the app can explain a top-level result.
        let mut parent = created["parentId"].clone();
        if parent.is_null() {
            if let Some(id) = created["id"].as_str() {
                parent = self
                    .json("GET", &format!("{path}/{id}"), &[], None)
                    .map(|comment| comment["parentId"].clone())
                    .unwrap_or_default();
            }
        }
        Ok(
            json!({"reply": true, "threaded": comment_id(&parent).as_deref() == Some(&thread.to_string())}),
        )
    }

    fn attachment(&self, id: &str, preview: bool, redirect: bool) -> Result<Response<Body>> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Invalid Jira attachment ID.".into());
        }
        let kind = if preview { "thumbnail" } else { "content" };
        let mut query = vec![("redirect", if redirect { "true" } else { "false" })];
        if preview {
            query.extend([
                ("width", "900"),
                ("height", "900"),
                ("fallbackToDefault", "false"),
            ]);
        }
        self.send(
            "GET",
            &format!("rest/api/3/attachment/{kind}/{id}"),
            &query,
            None,
        )
    }

    /// Fetches a preview for the browser. The browser owns this cache.
    pub fn browser_preview(&self, id: &str) -> Result<Vec<u8>> {
        self.image_bytes(id, true)
    }

    /// Fetches a bounded original image for an inline browser view.
    pub fn browser_image(&self, id: &str) -> Result<Vec<u8>> {
        self.image_bytes(id, false)
    }

    /// Streams an attachment to the browser under the current Jira credentials.
    pub fn browser_attachment(&self, id: &str) -> Result<impl std::io::Read + Send> {
        let response = self.attachment(id, false, false)?;
        if !response.status().is_success() {
            return Err(api_error(response));
        }
        Ok(response.into_body().into_reader())
    }

    /// Returns an image preview as base64. Previews are cached on disk for a day,
    /// because an attachment's content never changes.
    fn preview(&self, data: &Value) -> Result<Value> {
        let id = download::attachment_id(data)?;
        if let Some(bytes) = self.read_cached(id, download::CachedItem::Preview) {
            return Ok(json!(STANDARD.encode(bytes)));
        }
        let bytes = self.image_bytes(id, true)?;
        self.write_cached(id, download::CachedItem::Preview, &bytes);
        Ok(json!(STANDARD.encode(bytes)))
    }

    fn image_bytes(&self, id: &str, preview: bool) -> Result<Vec<u8>> {
        let limit = if preview { 6 } else { 16 } * 1024 * 1024;
        let mut response = self.attachment(id, preview, false)?;
        if preview && !response.status().is_success() {
            response = self.attachment(id, false, false)?;
        }
        if !response.status().is_success() {
            return Err(api_error(response));
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok());
        if content_type.is_some_and(|value| value.contains("svg") || value.contains("text/")) {
            return Err("This image format is available in Jira.".into());
        }
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|_| "Image exceeds the download limit or could not be read.".into())
    }
}

// Sprint rows carry the metadata Jira just confirmed after a board edit.
fn with_board_fields(mut detail: Value, row: &Value) -> Value {
    if !detail.is_object() {
        return detail;
    }
    for key in ["summary", "status", "priority"] {
        if let Some(value) = row.get(key).filter(|value| value.is_string()) {
            detail[key] = value.clone();
        }
    }
    if let Some(fields) = detail["fields"].as_array_mut() {
        for field in fields {
            let key = match field[0].as_str() {
                Some("Assignee") => "assignee",
                Some("Priority") if row["priority"].is_string() => "priority",
                Some("Story Points") => "points",
                _ => continue,
            };
            if let Some(value) = row.get(key) {
                field[1] = json!(display(value));
            }
        }
    }
    detail
}

fn read_json(mut response: Response<Body>, limit: u64) -> Option<Value> {
    let bytes = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn api_error(response: Response<Body>) -> String {
    let code = response.status().as_u16();
    let data = read_json(response, 64 * 1024).unwrap_or_default();
    let mut messages: Vec<&str> = data["errorMessages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    messages.extend(
        data["errors"]
            .as_object()
            .into_iter()
            .flat_map(|errors| errors.values())
            .filter_map(Value::as_str),
    );
    let guidance = match code {
        401 => "Check your Jira email, API token, and Cloud ID.",
        403 => "Check your Jira permissions and token scopes.",
        429 => "Jira is rate limiting requests. Wait briefly and try again.",
        _ => "",
    };
    let details = if messages.is_empty() {
        guidance.to_owned()
    } else {
        messages.join(" ")
    };
    format!("Jira returned HTTP {code}. {details}")
        .trim_end()
        .to_owned()
}

fn document(text: &str) -> Value {
    people::document(text, &[], &[])
}

/// A Jira document for text, or null to clear the field.
fn text_document(text: &str) -> Value {
    if text.is_empty() {
        Value::Null
    } else {
        document(text)
    }
}

/// Returns a Jira document as plain text with one line per paragraph, and whether
/// it has formatting that plain text cannot keep, such as lists or links.
fn plain_text(value: &Value) -> (String, bool) {
    fn inline(node: &Value, text: &mut String, formatted: &mut bool) {
        match node["type"].as_str() {
            Some("text") => {
                text.push_str(node["text"].as_str().unwrap_or_default());
                *formatted |= node["marks"]
                    .as_array()
                    .is_some_and(|marks| !marks.is_empty());
            }
            Some("hardBreak") => text.push('\n'),
            // A mention keeps its name, such as "@Alex", in its attributes.
            Some("mention" | "emoji") => {
                text.push_str(node["attrs"]["text"].as_str().unwrap_or_default())
            }
            _ => {
                *formatted = true;
                for child in node["content"].as_array().into_iter().flatten() {
                    inline(child, text, formatted);
                }
            }
        }
    }
    if let Some(text) = value.as_str() {
        return (text.to_owned(), false);
    }
    let (mut text, mut formatted) = (String::new(), false);
    for (index, block) in value["content"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if index > 0 {
            text.push('\n');
        }
        formatted |= block["type"] != "paragraph";
        for child in block["content"].as_array().into_iter().flatten() {
            inline(child, &mut text, &mut formatted);
        }
    }
    (text, formatted)
}

/// Orders comments as Jira shows them: each top-level comment followed by its replies.
/// Jira threads are one level deep, so a reply joins the thread of its top-level ancestor.
/// Returns each comment with the ID of its thread's top-level comment.
fn threads(comments: &[Value]) -> Vec<(&Value, String)> {
    let parents: HashMap<String, Option<String>> = comments
        .iter()
        .filter_map(|c| Some((comment_id(&c["id"])?, comment_id(&c["parentId"]))))
        .collect();
    let mut groups: Vec<(String, Vec<&Value>)> = Vec::new();
    for comment in comments {
        let Some(mut root) = comment_id(&comment["id"]) else {
            continue;
        };
        // A missing parent, such as a deleted comment, leaves the reply at the top level.
        for _ in 0..16 {
            match parents.get(&root) {
                Some(Some(parent)) if parents.contains_key(parent) => root = parent.clone(),
                _ => break,
            }
        }
        let is_root = comment_id(&comment["id"]).as_ref() == Some(&root);
        match groups.iter_mut().find(|(id, _)| *id == root) {
            Some((_, members)) if is_root => members.insert(0, comment),
            Some((_, members)) => members.push(comment),
            None => groups.push((root, vec![comment])),
        }
    }
    groups
        .into_iter()
        .flat_map(|(root, members)| members.into_iter().map(move |c| (c, root.clone())))
        .collect()
}

/// Jira returns comment IDs as strings and parent IDs as numbers.
fn comment_id(value: &Value) -> Option<String> {
    match value {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

/// Parses Jira timestamps such as 2026-11-30T09:00:00.000+0100.
fn timestamp(value: &str) -> Option<Timestamp> {
    value.parse().ok()
}

/// Returns the lowercase host of an HTTP or HTTPS address without credentials.
pub fn site_host(site: &str) -> Option<String> {
    uri_host(&site.trim().parse().ok()?)
}

fn uri_host(uri: &Uri) -> Option<String> {
    let authority = uri.authority()?;
    let host = authority.host();
    (matches!(uri.scheme_str(), Some("http" | "https"))
        && !host.is_empty()
        && !authority.as_str().contains('@'))
    .then(|| host.to_ascii_lowercase())
}

/// The issue fields a table row needs.
fn board_columns(fields: &Fields) -> Vec<&str> {
    let mut columns = vec!["summary", "status", "assignee", "priority"];
    columns.extend(fields.points.as_deref());
    columns
}

/// Builds a table row from an issue with the fields of `board_columns`.
fn board_row(issue: &Value, fields: &Fields) -> Value {
    let data = &issue["fields"];
    json!({
        "id": issue["id"], "key": issue["key"], "summary": data["summary"],
        "status": data["status"]["name"], "status_id": data["status"]["id"],
        "assignee": data["assignee"]["displayName"], "assignee_id": data["assignee"]["accountId"],
        "priority": data["priority"]["name"],
        "points": field(data, &fields.points)
    })
}

/// The issue fields the details need.
fn detail_columns(fields: &Fields) -> Vec<&str> {
    let mut columns = vec![
        "summary",
        "description",
        "attachment",
        "fixVersions",
        "assignee",
        "reporter",
        "priority",
        "status",
    ];
    for custom in [
        &fields.sprint,
        &fields.points,
        &fields.customer,
        &fields.merged,
        &fields.changelog,
    ] {
        columns.extend(custom.as_deref());
    }
    columns
}

fn field<'a>(data: &'a Value, id: &Option<String>) -> &'a Value {
    id.as_ref()
        .and_then(|id| data.get(id))
        .unwrap_or(&Value::Null)
}

fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Array(values) => values
            .iter()
            .map(display)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(_) => ["displayName", "name", "value", "label", "key", "objectKey"]
            .iter()
            .find_map(|name| value.get(name))
            .map(display)
            .unwrap_or_default(),
        Value::Null => String::new(),
    }
}

fn string<'a>(data: &'a Value, key: &str) -> Result<&'a str> {
    data[key].as_str().ok_or_else(|| format!("Missing {key}."))
}

fn number(data: &Value, key: &str) -> Result<u64> {
    data[key]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or_else(|| format!("Invalid {key}."))
}

fn issue_key(data: &Value) -> Result<&str> {
    let key = string(data, "key")?;
    if !valid_issue_key(key) {
        return Err("Invalid Jira issue key.".into());
    }
    Ok(key)
}

fn valid_issue_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_custom_id(id: &str) -> bool {
    id.strip_prefix("customfield_")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
