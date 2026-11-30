mod cache;
mod download;
mod media;
#[cfg(test)]
mod tests;
mod workflows;
mod worklogs;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::ffi::{c_char, CStr, CString};
use std::sync::Mutex;
use std::time::Duration;
use ureq::http::Response;
use ureq::{Agent, Body};
use url::Url;

type Result<T> = std::result::Result<T, String>;

#[derive(Deserialize)]
pub struct Settings {
    site: String,
    email: String,
    token: String,
    board: u64,
    #[serde(default)]
    cloud_id: String,
}

pub struct Client {
    site: Url,
    api: Url,
    authorization: String,
    board: u64,
    http: Agent,
    fields: Mutex<Option<Fields>>,
    cache: cache::Cache,
    workflows: workflows::Workflows,
    worklogs: worklogs::Worklogs,
    #[cfg(test)]
    fixture: Option<tests::Transport>,
}

#[derive(Clone, Default)]
struct Fields {
    sprint: Option<String>,
    points: Option<String>,
    customer: Option<String>,
    merged: Option<String>,
    board_estimates_points: bool,
}

impl Client {
    pub fn from_json(settings: &str) -> Result<Self> {
        Self::new(serde_json::from_str(settings).map_err(|_| "Invalid connection settings.")?)
    }

    pub fn new(settings: Settings) -> Result<Self> {
        let site = Url::parse(settings.site.trim())
            .map_err(|_| "Enter a Jira Cloud site URL, such as https://team.atlassian.net.")?;
        let valid_site = site.scheme() == "https"
            && site
                .host_str()
                .is_some_and(|host| host.ends_with(".atlassian.net"))
            && site.username().is_empty()
            && site.password().is_none()
            && site.port().is_none();
        if !valid_site {
            return Err("Enter the HTTPS address of your Jira Cloud site.".into());
        }
        let site = Url::parse(&site.origin().ascii_serialization()).map_err(|e| e.to_string())?;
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
            Url::parse(&format!("https://api.atlassian.com/ex/jira/{cloud_id}/"))
                .map_err(|e| e.to_string())?
        };
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(120)))
            .timeout_connect(Some(Duration::from_secs(10)))
            .max_redirects(0)
            .build();
        Ok(Self {
            site,
            api,
            authorization: format!("Basic {}", STANDARD.encode(format!("{email}:{token}"))),
            board: settings.board,
            http: config.into(),
            fields: Mutex::new(None),
            cache: cache::Cache::default(),
            workflows: workflows::Workflows::default(),
            worklogs: worklogs::Worklogs::default(),
            #[cfg(test)]
            fixture: None,
        })
    }

    pub fn call(&self, command: &str, data: &Value) -> Result<Value> {
        match command {
            "sprints" => self.sprints(data["selected"].as_u64().filter(|id| *id != 0)),
            "clear_cache" => {
                self.cache.clear();
                self.workflows.clear_errors();
                Ok(Value::Null)
            }
            "issues" => self.issues(number(data, "sprint")?),
            "cached_detail" => {
                let key = issue_key(data)?;
                let (detail, _) = self.cache.lookup(&format!("issue:{key}"));
                Ok(with_board_fields(detail.unwrap_or_default(), data))
            }
            "detail" => {
                let key = issue_key(data)?;
                self.cached(format!("issue:{key}"), || self.detail(key))
            }
            "transition_options" => self.workflows.options(data),
            "prefetch_transitions" => self.workflows.prefetch(self, data),
            "today_work" => self.worklogs.today(self, worklogs::Day::current()?),
            "today_rollover" => Ok(json!(worklogs::Day::current()?.until())),
            "transition" | "points" | "worklog" => {
                let key = issue_key(data)?;
                let saved = match command {
                    "transition" => {
                        let outcome = self.transition(key, data);
                        self.workflows.invalidate(key);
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
            "download" => self.download(data),
            "download_all" => self.download_all(data),
            "preview" => self.cached(format!("preview:{}", string(data, "id")?), || {
                self.preview(data)
            }),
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

    fn send(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        payload: Option<Value>,
    ) -> Result<Response<Body>> {
        let mut url = self.api.join(path).map_err(|_| "Invalid Jira API path.")?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        #[cfg(test)]
        if let Some(fixture) = &self.fixture {
            return fixture(method, &url, payload);
        }
        let response = match method {
            "GET" => self
                .http
                .get(url.as_str())
                .header("Authorization", &self.authorization)
                .header("Accept", "application/json")
                .call(),
            "PUT" => self
                .http
                .put(url.as_str())
                .header("Authorization", &self.authorization)
                .header("Accept", "application/json")
                .send_json(payload.unwrap_or(Value::Null)),
            "POST" => self
                .http
                .post(url.as_str())
                .header("Authorization", &self.authorization)
                .header("Accept", "application/json")
                .send_json(payload.unwrap_or(Value::Null)),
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
        let mut response = self.send(method, path, query, payload)?;
        if !response.status().is_success() {
            return Err(api_error(response));
        }
        if response.status().as_u16() == 204 {
            return Ok(Value::Null);
        }
        response
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_json()
            .map_err(|_| "Jira returned an unreadable response.".into())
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
            board_estimates_points: configured_points.is_some()
                && config["estimation"]["type"] == "field",
        };
        *saved = Some(fields.clone());
        Ok(fields)
    }

    fn sprints(&self, selected: Option<u64>) -> Result<Value> {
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

    fn issues(&self, sprint: u64) -> Result<Value> {
        let fields = self.field_map()?;
        let mut columns = vec!["summary", "status", "assignee", "priority"];
        columns.extend(fields.points.as_deref());
        let columns = columns.join(",");
        let path = format!(
            "rest/software/1.0/board/{}/sprint/{sprint}/issue",
            self.board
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
                let data = &issue["fields"];
                issues.push(json!({
                    "key": issue["key"], "summary": data["summary"], "status": data["status"]["name"],
                    "assignee": data["assignee"]["displayName"], "assignee_id": data["assignee"]["accountId"],
                    "status_id": data["status"]["id"],
                    "priority": data["priority"]["name"],
                    "points": field(data, &fields.points)
                }));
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

    fn detail(&self, key: &str) -> Result<Value> {
        let fields = self.field_map()?;
        let mut columns = vec![
            "summary",
            "description",
            "comment",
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
        ] {
            columns.extend(custom.as_deref());
        }
        let path = format!("rest/api/3/issue/{key}");
        let issue = self.json("GET", &path, &[("fields", &columns.join(","))], None)?;
        let data = &issue["fields"];
        let comments = self.comments(&path, &data["comment"])?;
        let attachments = data["attachment"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut images = media::Images::new(&self.site, attachments);
        let description = images.blocks(&data["description"]);
        let comments: Vec<_> = comments
            .iter()
            .map(|comment| {
                json!({
                    "author": comment["author"]["displayName"], "created": comment["created"],
                    "blocks": images.blocks(&comment["body"])
                })
            })
            .collect();
        let priority = display(&data["priority"]);
        Ok(json!({
            "key": key, "summary": data["summary"], "status": data["status"]["name"],
            "priority": priority,
            "url": self.site.join(&format!("browse/{key}")).map_err(|e| e.to_string())?.as_str(),
            "description": description,
            "comments": comments,
            "inline_media": images.plan(),
            "attachments": attachments.iter().map(|a| json!({
                "id": a["id"], "name": a["filename"], "size": a["size"]
            })).collect::<Vec<_>>(),
            "fields": [
                ["Fix versions", &display(&data["fixVersions"])],
                ["Merged to", &display(field(data, &fields.merged))],
                ["Assignee", &display(&data["assignee"])],
                ["Reporter", &display(&data["reporter"])],
                ["Priority", &priority],
                ["Customer", &display(field(data, &fields.customer))],
                ["Sprint", &display(field(data, &fields.sprint))],
                ["Story Points", &display(field(data, &fields.points))]
            ]
        }))
    }

    fn comments(&self, issue_path: &str, embedded: &Value) -> Result<Vec<Value>> {
        let path = format!("{issue_path}/comment");
        let mut comments = Vec::new();
        // An embedded page can be partial. Keep it when it starts at zero and
        // continue at the first unread comment using Jira's pagination.
        let mut embedded = (embedded["startAt"].as_u64().unwrap_or(0) == 0)
            .then_some(embedded)
            .filter(|page| {
                page["comments"].as_array().is_some_and(|comments| {
                    !comments.is_empty() || page["total"].as_u64() == Some(0)
                })
            });
        loop {
            let fetched;
            let page = if let Some(page) = embedded.take() {
                page
            } else {
                fetched = self.json(
                    "GET",
                    &path,
                    &[
                        ("startAt", &comments.len().to_string()),
                        ("maxResults", "100"),
                    ],
                    None,
                )?;
                &fetched
            };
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
        Ok(json!(transitions.iter().map(|transition| {
            let mut required = Vec::new();
            for (key, meta) in transition["fields"].as_object().into_iter().flatten() {
                if meta["required"] != true || meta["hasDefaultValue"] == true {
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
            json!({"id": transition["id"], "name": transition["name"], "status": transition["to"]["name"], "required": required})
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
        self.json(
            "POST",
            &format!("rest/api/3/issue/{key}/transitions"),
            &[],
            Some(payload),
        )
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
        if let Some(started) = data["started"].as_str().filter(|value| !value.is_empty()) {
            worklog["started"] = json!(started);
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

    fn preview(&self, data: &Value) -> Result<Value> {
        let id = string(data, "id")?;
        let limit = 6 * 1024 * 1024;
        let mut response = self.attachment(id, true, false)?;
        if !response.status().is_success() {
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
        let bytes = response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|_| "Image preview exceeds the download limit or could not be read.")?;
        Ok(json!(STANDARD.encode(bytes)))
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

fn api_error(mut response: Response<Body>) -> String {
    let code = response.status().as_u16();
    let data: Value = response
        .body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_json()
        .unwrap_or(Value::Null);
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
    json!({"type": "doc", "version": 1, "content": text.lines().map(|line| {
        if line.is_empty() {
            json!({"type": "paragraph"})
        } else {
            json!({"type": "paragraph", "content": [{"type": "text", "text": line}]})
        }
    }).collect::<Vec<_>>()})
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
    if key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid Jira issue key.".into());
    }
    Ok(key)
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

/// # Safety
/// Incoming pointers must refer to valid NUL-terminated UTF-8 strings.
#[no_mangle]
pub unsafe extern "C" fn jira_session_new(
    settings: *const c_char,
    error: *mut *mut c_char,
) -> *mut Client {
    let settings = unsafe { read_string(settings) };
    match settings.and_then(Client::from_json) {
        Ok(client) => Box::into_raw(Box::new(client)),
        Err(message) => {
            if !error.is_null() {
                unsafe {
                    *error = output_string(message);
                }
            }
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// Pass a live client and valid NUL-terminated UTF-8 strings. Free the result with jira_string_free.
#[no_mangle]
pub unsafe extern "C" fn jira_session_call(
    client: *const Client,
    command: *const c_char,
    data: *const c_char,
) -> *mut c_char {
    let run = || {
        let client = unsafe { client.as_ref() }.ok_or("Connect to Jira first.")?;
        let command = unsafe { read_string(command) }?;
        let data = unsafe { read_string(data) }?;
        let data = serde_json::from_str(data).map_err(|_| "Invalid Jira request.")?;
        client.call(command, &data)
    };
    let result = match run() {
        Ok(value) => json!({"value": value}),
        Err(error) => json!({"error": error}),
    };
    output_string(result.to_string())
}

/// # Safety
/// Pass a client previously returned by jira_session_new exactly once, after all calls have finished.
#[no_mangle]
pub unsafe extern "C" fn jira_session_free(client: *mut Client) {
    if !client.is_null() {
        drop(unsafe { Box::from_raw(client) });
    }
}

/// # Safety
/// Pass an allocated result string from a JiraLight bridge function exactly once.
#[no_mangle]
pub unsafe extern "C" fn jira_string_free(text: *mut c_char) {
    if !text.is_null() {
        drop(unsafe { CString::from_raw(text) });
    }
}

unsafe fn read_string<'a>(input: *const c_char) -> Result<&'a str> {
    if input.is_null() {
        return Err("Missing Jira request.".into());
    }
    unsafe { CStr::from_ptr(input) }
        .to_str()
        .map_err(|_| "Invalid Jira request encoding.".into())
}

fn output_string(text: String) -> *mut c_char {
    CString::new(text.replace('\0', "�"))
        .expect("NULs removed")
        .into_raw()
}
