//! Finds issues by meaning with the `search` tool of Atlassian's MCP server (see docs/adr/README.md, "Search and Ask Rovo").
//! Each search can cost Rovo credits, so nothing here repeats a search on its own.

use crate::{board_columns, board_row, is_uuid, string, valid_issue_key, Client, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use ureq::http::Response;
use ureq::Body;

const SERVER: &str = "https://mcp.atlassian.com/v2/mcp";
const PROTOCOL: &str = "2025-06-18";
const TOOL: &str = "search";
/// Jira's limit for one bulk request.
const LIMIT: usize = 100;
const MAX_ANSWER: u64 = 8 * 1024 * 1024;
const UNREADABLE: &str = "Rovo returned an unreadable answer.";

impl Client {
    /// Returns the Jira issues that Rovo finds for a question, in Rovo's order.
    pub(crate) fn rovo_search(&self, data: &Value) -> Result<Value> {
        let text = string(data, "text")?.trim();
        if text.is_empty() {
            return Err("Describe what you are looking for.".into());
        }
        if self.rovo.is_none() {
            return Err("Add a Rovo API token in Settings.".into());
        }
        let cloud = self.cloud()?;
        let start = json!({"protocolVersion": PROTOCOL, "capabilities": {},
                           "clientInfo": {"name": "jiralight", "version": env!("CARGO_PKG_VERSION")}});
        let response = self.rovo_send(None, &request(1, "initialize", start))?;
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|id| id.to_str().ok())
            .map(str::to_owned);
        let session = session.as_deref();
        answer(response, 1)?;
        let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        self.rovo_send(session, &ready)?;
        let arguments = arguments(&self.rovo_tool(session)?["inputSchema"], text, cloud)?;
        let call = json!({"name": TOOL, "arguments": arguments});
        let result = answer(self.rovo_send(session, &request(3, "tools/call", call))?, 3)?;
        if result["isError"] == true {
            let message = result["content"][0]["text"].as_str().unwrap_or_default();
            let message: String = message.chars().take(300).collect();
            return Err(format!("Rovo could not search. {message}")
                .trim_end()
                .to_owned());
        }
        let mut found = Found {
            site: format!("{}/browse/", self.site),
            issues: format!("ari:cloud:jira:{cloud}:issue/"),
            names: Vec::new(),
        };
        // Structured results repeat the text content, so read only one of them.
        if result["structuredContent"].is_null() {
            found.collect(&result["content"]);
        } else {
            found.collect(&result["structuredContent"]);
        }
        self.issues_by_key(&found.names)
    }

    /// Loads table rows for issue keys or IDs, in the given order. Skips missing issues.
    pub(crate) fn issues_by_key(&self, names: &[String]) -> Result<Value> {
        let fields = self.field_map()?;
        let names = &names[..names.len().min(LIMIT)];
        let mut rows: Vec<(usize, Value)> = Vec::new();
        if !names.is_empty() {
            let body = json!({"issueIdsOrKeys": names, "fields": board_columns(&fields)});
            let page = self.json("POST", "rest/api/3/issue/bulkfetch", &[], Some(body))?;
            let issues = page["issues"]
                .as_array()
                .ok_or("Jira returned an unreadable issue list.")?;
            for issue in issues {
                // An answer can name one issue by both key and ID.
                if rows.iter().any(|(_, row)| row["key"] == issue["key"]) {
                    continue;
                }
                // A moved issue has a new key, so it can match no name.
                let rank = names
                    .iter()
                    .position(|name| issue["key"] == **name || issue["id"] == **name)
                    .unwrap_or(names.len());
                rows.push((rank, board_row(issue, &fields)));
            }
            rows.sort_by_key(|(rank, _)| *rank);
        }
        let rows: Vec<_> = rows.into_iter().map(|(_, row)| row).collect();
        Ok(json!({"issues": rows, "can_edit_points": fields.points.is_some()}))
    }

    /// The description of the search tool, with the inputs it takes.
    fn rovo_tool(&self, session: Option<&str>) -> Result<Value> {
        let mut cursor = json!({});
        for _ in 0..10 {
            let list = self.rovo_send(session, &request(2, "tools/list", cursor))?;
            let mut page = answer(list, 2)?;
            let tools = page["tools"].as_array_mut().ok_or(UNREADABLE)?;
            if let Some(tool) = tools.iter_mut().find(|tool| tool["name"] == TOOL) {
                return Ok(tool.take());
            }
            match page["nextCursor"].as_str().filter(|next| !next.is_empty()) {
                Some(next) => cursor = json!({"cursor": next}),
                None => break,
            }
        }
        Err("Rovo search is not available for this token. It needs the scope search:rovo:agent-interface.".into())
    }

    /// The site's cloud ID. Sites publish it without sign-in.
    fn cloud(&self) -> Result<&str> {
        if self.cloud.get().is_none() {
            let error = "Could not look up the site's Cloud ID. Enter it in Settings.";
            let response = self
                .get_public("_edge/tenant_info")
                .map_err(|_| error.to_owned())?;
            let info = crate::read_json(response, 64 * 1024).ok_or(error)?;
            let id = info["cloudId"]
                .as_str()
                .filter(|id| is_uuid(id))
                .ok_or(error)?;
            let _ = self.cloud.set(id.to_owned());
        }
        Ok(self.cloud.get().expect("cloud ID is set"))
    }

    fn get_public(&self, path: &str) -> Result<Response<Body>> {
        #[cfg(test)]
        if let Some(fixture) = &self.fixture {
            return fixture("GET", &format!("/{path}"), &[], None);
        }
        self.http
            .get(format!("{}/{path}", self.site))
            .call()
            .map_err(|error| error.to_string())
    }

    fn rovo_send(&self, session: Option<&str>, message: &Value) -> Result<Response<Body>> {
        #[cfg(test)]
        if let Some(fixture) = &self.fixture {
            let query: Vec<_> = session.map(|id| ("session", id)).into_iter().collect();
            return check(fixture("POST", "/rovo", &query, Some(message.clone()))?);
        }
        let mut request = self
            .http
            .post(SERVER)
            .header("Authorization", self.rovo.as_deref().unwrap_or_default())
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL)
            .content_type("application/json");
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        check(
            request
                .send(message.to_string())
                .map_err(|_| "Could not reach Rovo. Check your connection and try again.")?,
        )
    }
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn check(response: Response<Body>) -> Result<Response<Body>> {
    let code = response.status().as_u16();
    let guidance = match code {
        200..=299 => return Ok(response),
        401 => "Check the Rovo API token in Settings. An organization admin must also allow API tokens for the Atlassian MCP server.",
        403 => "Ask an organization admin to allow API tokens and search for the Atlassian MCP server.",
        429 => "Rovo is rate limiting requests. Wait briefly and try again.",
        _ => "Try again later.",
    };
    Err(format!("Rovo returned HTTP {code}. {guidance}"))
}

/// Reads the result of request `id`. The server answers with JSON or an event stream.
fn answer(response: Response<Body>, id: u64) -> Result<Value> {
    let stream = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    let mut body = BufReader::new(response.into_body().into_reader().take(MAX_ANSWER));
    if !stream {
        let message = serde_json::from_reader(body).map_err(|_| UNREADABLE)?;
        return outcome(message);
    }
    let (mut data, mut line) = (String::new(), String::new());
    loop {
        line.clear();
        let length = body.read_line(&mut line).map_err(|_| UNREADABLE)?;
        let text = line.trim_end_matches(['\r', '\n']);
        if let Some(part) = text.strip_prefix("data:") {
            data.push_str(part);
            data.push('\n');
        } else if text.is_empty() {
            // A blank line ends an event. Skip progress messages and stop at the answer,
            // because the server may keep the stream open.
            let message: Value = serde_json::from_str(&data).unwrap_or_default();
            if message["id"] == id {
                return outcome(message);
            }
            data.clear();
        }
        if length == 0 {
            return Err(UNREADABLE.into());
        }
    }
}

fn outcome(mut message: Value) -> Result<Value> {
    if let Some(error) = message["error"]["message"].as_str() {
        let error: String = error.chars().take(300).collect();
        return Err(format!("Rovo could not search. {error}"));
    }
    message
        .get_mut("result")
        .map(Value::take)
        .ok_or_else(|| UNREADABLE.into())
}

/// Fills in the tool's inputs as its schema describes them. The tool is in beta, so an
/// unknown required input gets a clear error before the search can cost anything.
fn arguments(schema: &Value, text: &str, cloud: &str) -> Result<Value> {
    let mut arguments = json!({"query": text});
    if !schema["properties"]["cloudId"].is_null() {
        arguments["cloudId"] = json!(cloud);
    }
    let required = schema["required"].as_array().into_iter().flatten();
    for name in required.filter_map(Value::as_str) {
        if arguments.get(name).is_none() {
            return Err(format!(
                "Rovo search changed and now needs \"{name}\". JiraLight must be updated."
            ));
        }
    }
    Ok(arguments)
}

/// Issue keys and IDs named in an answer, in order of first mention.
struct Found {
    /// Address of an issue on the connected site, up to the key.
    site: String,
    /// Atlassian resource name of an issue on the connected site, up to the ID.
    issues: String,
    names: Vec<String>,
}

impl Found {
    fn collect(&mut self, value: &Value) {
        match value {
            Value::Array(values) => values.iter().for_each(|value| self.collect(value)),
            Value::Object(values) => values.values().for_each(|value| self.collect(value)),
            // Tools often return JSON as text.
            Value::String(text) => match serde_json::from_str::<Value>(text) {
                Ok(inner @ (Value::Array(_) | Value::Object(_))) => self.collect(&inner),
                _ => self.scan(text),
            },
            _ => {}
        }
    }

    fn scan(&mut self, text: &str) {
        let mut found: Vec<(usize, &str)> = Vec::new();
        for prefix in [&self.site, &self.issues] {
            for (start, _) in text.match_indices(prefix.as_str()) {
                let rest = &text[start + prefix.len()..];
                let end = rest
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                    .unwrap_or(rest.len());
                found.push((start, &rest[..end]));
            }
        }
        found.sort_unstable();
        for (_, name) in found {
            if valid_issue_key(name) && !self.names.iter().any(|known| known == name) {
                self.names.push(name.to_owned());
            }
        }
    }
}
