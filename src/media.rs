use crate::download::CachedItem;
use crate::{is_uuid, Client};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use ureq::http::Uri;

// The page renders blocks of these kinds:
//   {"kind": "text", "text", "style", "runs"?}  style: paragraph, heading, code, quote, table_row
//   {"kind": "image", "id", "alt"}  an attached image
//   {"kind": "pending_media", "id", "alt"}  a media ID that `resolve` maps to an attachment
//   {"kind": "rule"}
// A run is {"text", "href"?, "attachment"?, "media"?, "bold"?, "italic"?, "code"?, "strike"?}.
// "attachment" is the ID of an attached file, and "media" is a media ID still to resolve.
// Absent flags are false.

#[derive(Clone, Default, PartialEq)]
struct RunStyle {
    href: Option<String>,
    attachment: Option<String>,
    media: Option<String>,
    bold: bool,
    italic: bool,
    code: bool,
    strike: bool,
}

struct Run {
    text: String,
    style: RunStyle,
}

impl Run {
    fn json(&self) -> Value {
        let style = &self.style;
        let mut run = json!({"text": self.text});
        for (name, target) in [
            ("href", &style.href),
            ("attachment", &style.attachment),
            ("media", &style.media),
        ] {
            if let Some(target) = target {
                run[name] = json!(target);
            }
        }
        for (flag, set) in [
            ("bold", style.bold),
            ("italic", style.italic),
            ("code", style.code),
            ("strike", style.strike),
        ] {
            if set {
                run[flag] = json!(true);
            }
        }
        run
    }
}

/// Maps the media IDs of embedded images and files to attachment IDs. Jira only reveals an
/// attachment's media ID in the redirect of its download, so each unknown attachment
/// costs one request. Known media IDs are cached on disk for a day.
pub(crate) fn resolve(client: &Client, plan: &Value) -> Value {
    let ids: HashSet<_> = strings(&plan["ids"]).filter(|id| is_uuid(id)).collect();
    let attachments: Vec<_> = strings(&plan["attachments"])
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .collect();
    let mut resolved = serde_json::Map::new();
    let mut unknown = Vec::new();
    for &id in &attachments {
        match client.read_cached(id, CachedItem::MediaId) {
            Some(media) => {
                let media = String::from_utf8_lossy(&media).into_owned();
                if ids.contains(media.as_str()) {
                    resolved.insert(media, json!(id));
                }
            }
            None => unknown.push(id),
        }
    }
    // Probe at most four attachments at a time with the shared HTTP agent.
    std::thread::scope(|scope| {
        for batch in unknown.chunks(4) {
            if resolved.len() == ids.len() {
                break;
            }
            let probes: Vec<_> = batch
                .iter()
                .map(|&id| scope.spawn(move || Some((media_id(client, id)?, id))))
                .collect();
            for probe in probes {
                if let Ok(Some((media_id, id))) = probe.join() {
                    if ids.contains(media_id.as_str()) {
                        resolved.insert(media_id, json!(id));
                    }
                }
            }
        }
    });
    Value::Object(resolved)
}

/// Looks up an attachment's media ID with one request and caches it on disk.
/// A redirect is metadata only. Never fetch the redirected URL.
fn media_id(client: &Client, id: &str) -> Option<String> {
    let response = client.attachment(id, false, true).ok()?;
    if !response.status().is_redirection() {
        return None;
    }
    let location = response.headers().get("location")?.to_str().ok()?;
    let url: Uri = location.parse().ok()?;
    let media_id = url.path().split('/').find(|segment| is_uuid(segment))?;
    client.write_cached(id, CachedItem::MediaId, media_id.as_bytes());
    Some(media_id.to_owned())
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

pub(crate) fn is_image(attachment: &Value) -> bool {
    attachment["mimeType"]
        .as_str()
        .is_some_and(|kind| kind.starts_with("image/") && !kind.contains("svg"))
}

pub(crate) struct Media<'a> {
    site: &'a str,
    attachments: Vec<&'a Value>,
    pending: BTreeSet<String>,
}

impl<'a> Media<'a> {
    pub fn new(site: &'a str, attachments: &'a [Value]) -> Self {
        Self {
            site,
            attachments: attachments
                .iter()
                .filter(|a| a["id"].as_str().is_some())
                .collect(),
            pending: BTreeSet::new(),
        }
    }

    pub fn blocks(&mut self, body: &Value) -> Value {
        let mut writer = Writer {
            blocks: Vec::new(),
            runs: Vec::new(),
            media: self,
            style: "paragraph",
            list_depth: 0,
            table_row: None,
        };
        if let Some(text) = body.as_str() {
            writer.autolink(text, RunStyle::default());
        } else {
            writer.node(body, 0);
        }
        writer.flush();
        Value::Array(writer.blocks)
    }

    /// Finds an attachment by its ID, or by its name if no other attachment shares it.
    fn find(&self, id: &str, name: Option<&str>) -> Option<&'a Value> {
        let attachments = || self.attachments.iter().copied();
        attachments()
            .find(|a| a["id"].as_str() == Some(id) || a["mediaId"].as_str() == Some(id))
            .or_else(|| {
                let mut named = attachments().filter(|a| a["filename"].as_str() == name);
                let first = named.next().filter(|_| name.is_some())?;
                named.next().is_none().then_some(first)
            })
    }

    pub fn plan(&self) -> Value {
        if self.pending.is_empty() {
            return Value::Null;
        }
        let attachments: Vec<_> = self
            .attachments
            .iter()
            .filter(|a| !a["mediaId"].is_string())
            .filter_map(|a| a["id"].as_str())
            .collect();
        json!({"ids": self.pending, "attachments": attachments})
    }
}

struct Writer<'a, 'b> {
    blocks: Vec<Value>,
    runs: Vec<Run>,
    media: &'a mut Media<'b>,
    style: &'static str,
    list_depth: usize,
    table_row: Option<Vec<Vec<Run>>>,
}

impl Writer<'_, '_> {
    fn push(&mut self, text: &str, style: RunStyle) {
        if text.is_empty() {
            return;
        }
        if let Some(previous) = self.runs.last_mut().filter(|run| run.style == style) {
            previous.text.push_str(text);
        } else {
            self.runs.push(Run {
                text: text.to_owned(),
                style,
            });
        }
    }

    fn plain(&mut self, text: &str) {
        self.push(text, RunStyle::default());
    }

    fn flush(&mut self) {
        let mut runs = std::mem::take(&mut self.runs);
        while let Some(last) = runs.last_mut().filter(|_| self.style != "code") {
            last.text
                .truncate(last.text.trim_end_matches(['\n', '\r', ' ', '\t']).len());
            if !last.text.is_empty() {
                break;
            }
            runs.pop();
        }
        if runs.is_empty() {
            return;
        }
        let text: String = runs.iter().map(|run| run.text.as_str()).collect();
        let mut block = json!({"kind": "text", "text": text, "style": self.style});
        if runs.len() > 1 || runs[0].style != RunStyle::default() {
            block["runs"] = runs.iter().map(Run::json).collect();
        }
        self.blocks.push(block);
    }

    fn children(&mut self, node: &Value, depth: usize) {
        for child in node["content"].as_array().into_iter().flatten() {
            self.node(child, depth + 1);
        }
    }

    fn node(&mut self, node: &Value, depth: usize) {
        if depth > 64 {
            return;
        }
        match node["type"].as_str() {
            Some("text") => {
                let text = node["text"].as_str().unwrap_or_default();
                let mut style = RunStyle::default();
                for mark in node["marks"].as_array().into_iter().flatten() {
                    match mark["type"].as_str() {
                        Some("link") => {
                            style.href = mark["attrs"]["href"]
                                .as_str()
                                .and_then(|href| web_url(self.media.site, href))
                        }
                        Some("strong") => style.bold = true,
                        Some("em") => style.italic = true,
                        Some("code") => style.code = true,
                        Some("strike") => style.strike = true,
                        _ => {}
                    }
                }
                if self.style != "code" && !style.code && style.href.is_none() {
                    self.autolink(text, style);
                } else {
                    self.push(text, style);
                }
            }
            Some("hardBreak") => self.plain("\n"),
            Some("mention") => {
                let attrs = &node["attrs"];
                let text = attrs["text"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .unwrap_or("@User");
                let href = attrs["id"]
                    .as_str()
                    .and_then(|id| profile_url(self.media.site, id));
                self.push(
                    text,
                    RunStyle {
                        href,
                        ..Default::default()
                    },
                );
            }
            Some("emoji" | "status" | "placeholder") => {
                let attrs = &node["attrs"];
                if let Some(text) = attrs["text"]
                    .as_str()
                    .or_else(|| attrs["shortName"].as_str())
                {
                    self.plain(text);
                }
            }
            Some("inlineCard" | "blockCard" | "embedCard") => {
                let attrs = &node["attrs"];
                if let Some(url) = attrs["url"]
                    .as_str()
                    .or_else(|| attrs["data"]["url"].as_str())
                    .or_else(|| attrs["data"]["@id"].as_str())
                {
                    let href = web_url(self.media.site, url);
                    let text = attrs["data"]["name"].as_str().unwrap_or(url);
                    self.push(
                        text,
                        RunStyle {
                            href,
                            ..Default::default()
                        },
                    );
                }
                if node["type"] != "inlineCard" {
                    self.flush();
                }
            }
            Some("rule") => {
                self.flush();
                self.blocks.push(json!({"kind": "rule"}));
            }
            Some("heading" | "codeBlock") => {
                self.flush();
                let style = if node["type"] == "heading" {
                    "heading"
                } else {
                    "code"
                };
                let previous = std::mem::replace(&mut self.style, style);
                self.children(node, depth);
                self.flush();
                self.style = previous;
            }
            Some("paragraph") => {
                let before = self.blocks.len();
                self.children(node, depth);
                if self.table_row.is_some() {
                    self.plain(" ");
                } else {
                    self.flush();
                    if self.style == "paragraph"
                        && self.list_depth == 0
                        && self.blocks.len() > before
                    {
                        self.blocks.last_mut().unwrap()["paragraph_end"] = json!(true);
                    }
                }
            }
            Some("blockquote" | "panel") => {
                self.flush();
                let previous = std::mem::replace(&mut self.style, "quote");
                self.children(node, depth);
                self.flush();
                self.style = previous;
            }
            Some("bulletList" | "orderedList") => {
                self.flush();
                let ordered = node["type"] == "orderedList";
                let first = node["attrs"]["order"].as_u64().unwrap_or(1);
                for (i, child) in node["content"].as_array().into_iter().flatten().enumerate() {
                    self.plain(&"    ".repeat(self.list_depth.min(6)));
                    if ordered {
                        self.plain(&format!("{}. ", first.saturating_add(i as u64)));
                    } else {
                        self.plain("• ");
                    }
                    self.list_depth += 1;
                    self.children(child, depth + 1);
                    self.list_depth -= 1;
                    self.flush();
                }
            }
            Some("taskItem" | "blockTaskItem") => {
                self.flush();
                self.plain(if node["attrs"]["state"] == "DONE" {
                    "☑  "
                } else {
                    "☐  "
                });
                self.children(node, depth);
                self.flush();
            }
            Some("tableRow") if self.table_row.is_none() => {
                self.flush();
                self.table_row = Some(Vec::new());
                self.children(node, depth);
                let row = self.table_row.take().unwrap_or_default();
                for (index, cell) in row.into_iter().enumerate() {
                    if index > 0 {
                        self.plain("  │  ");
                    }
                    let mut cell = cell;
                    if let Some(last) = cell.last_mut() {
                        last.text.truncate(last.text.trim_end().len());
                    }
                    for run in cell {
                        self.push(&run.text, run.style);
                    }
                }
                let previous = std::mem::replace(&mut self.style, "table_row");
                self.flush();
                self.style = previous;
            }
            Some("tableCell" | "tableHeader") if self.table_row.is_some() => {
                self.children(node, depth);
                let mut runs = std::mem::take(&mut self.runs);
                if node["type"] == "tableHeader" {
                    for run in &mut runs {
                        run.style.bold = true;
                    }
                }
                if let Some(row) = &mut self.table_row {
                    row.push(runs);
                }
            }
            Some("media" | "mediaInline") => self.embed(node),
            _ => self.children(node, depth),
        }
    }

    fn autolink(&mut self, text: &str, style: RunStyle) {
        let mut rest = text;
        while let Some(start) = rest.find("http") {
            self.push(&rest[..start], style.clone());
            rest = &rest[start..];
            let has_scheme = rest.starts_with("https://") || rest.starts_with("http://");
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
                .unwrap_or(rest.len());
            let token = &rest[..end];
            let url = trim_url_end(token);
            if let Some(href) = has_scheme.then(|| web_url(self.media.site, url)).flatten() {
                let mut linked = style.clone();
                linked.href = Some(href);
                self.push(url, linked);
                self.push(&token[url.len()..], style.clone());
                rest = &rest[end..];
            } else {
                self.push("http", style.clone());
                rest = &rest[4..];
            }
        }
        self.push(rest, style);
    }

    /// Adds an embedded image as a preview block and any other file as a link.
    /// Jira places `mediaInline` nodes within a sentence, so those are always links.
    fn embed(&mut self, node: &Value) {
        let attrs = &node["attrs"];
        let inline = node["type"] == "mediaInline";
        let id = attrs["id"].as_str().unwrap_or_default();
        let alt = attrs["alt"].as_str().filter(|alt| !alt.trim().is_empty());
        if let Some(url) = attrs["url"].as_str().filter(|_| id.is_empty()) {
            let style = RunStyle {
                href: web_url(self.media.site, url),
                ..Default::default()
            };
            return self.file(alt.unwrap_or(url), style, inline);
        }
        match self.media.find(id, alt) {
            Some(attachment) => {
                let id = attachment["id"].as_str().unwrap_or_default();
                let name = attachment["filename"].as_str().or(alt);
                let name = name.unwrap_or("Attachment");
                if is_image(attachment) && !inline {
                    self.block(json!({"kind": "image", "id": id, "alt": name}));
                } else {
                    let style = RunStyle {
                        attachment: Some(id.to_owned()),
                        ..Default::default()
                    };
                    self.file(name, style, inline);
                }
            }
            None => {
                if is_uuid(id) {
                    self.media.pending.insert(id.to_owned());
                }
                let name = alt.unwrap_or("Attachment");
                if inline {
                    let style = RunStyle {
                        media: Some(id.to_owned()),
                        ..Default::default()
                    };
                    self.file(name, style, inline);
                } else {
                    self.block(json!({"kind": "pending_media", "id": id, "alt": name}));
                }
            }
        }
    }

    /// Adds a file link. Outside a sentence, a list item, or a table cell it gets its own line.
    fn file(&mut self, name: &str, style: RunStyle, inline: bool) {
        let own_line = !inline && self.table_row.is_none();
        if own_line && self.list_depth == 0 {
            self.flush();
        }
        self.push(name, style);
        if own_line {
            self.flush();
        }
    }

    fn block(&mut self, block: Value) {
        // Text collected in a table row stays in its cell.
        if self.table_row.is_none() {
            self.flush();
        }
        self.blocks.push(block);
    }
}

/// Returns an absolute HTTP or HTTPS address without credentials, or None for other links.
fn web_url(site: &str, href: &str) -> Option<String> {
    let href = href.trim();
    let absolute = if href.starts_with('/') && !href.starts_with("//") {
        format!("{site}{href}")
    } else {
        href.to_owned()
    };
    // Encode characters that browsers accept but URI parsers reject, such as spaces.
    let mut encoded = String::with_capacity(absolute.len());
    for byte in absolute.bytes() {
        if byte <= b' ' || byte >= 0x7f || br#""<>\^`{|}"#.contains(&byte) {
            encoded.push_str(&format!("%{byte:02X}"));
        } else {
            encoded.push(byte as char);
        }
    }
    let uri: Uri = encoded.parse().ok()?;
    crate::uri_host(&uri).map(|_| encoded)
}

fn profile_url(site: &str, account: &str) -> Option<String> {
    if account.is_empty() || account == "." || account == ".." {
        return None;
    }
    let mut profile = format!("{site}/jira/people/");
    for byte in account.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@".contains(&byte) {
            profile.push(byte as char);
        } else {
            profile.push_str(&format!("%{byte:02X}"));
        }
    }
    Some(profile)
}

fn trim_url_end(token: &str) -> &str {
    let mut token = token.trim_end_matches(['.', ',', ';', '!', '?', ']', '}']);
    while token.ends_with(')') && token.matches(')').count() > token.matches('(').count() {
        token = token.strip_suffix(')').unwrap_or(token);
    }
    token
}
