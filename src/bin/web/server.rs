mod settings;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jiralight::Client;
use serde_json::{json, Value};
use settings::Settings;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const ADDRESS: &str = "127.0.0.1:43753";
const ORIGIN: &str = "http://127.0.0.1:43753";
const MAX_JSON: usize = 256 * 1024;
type Reply = Response<Box<dyn Read + Send>>;
type Result<T> = std::result::Result<T, String>;

struct State {
    launch: String,
    cookie: String,
    csrf: String,
    connection: Mutex<Connection>,
    prepared: Mutex<VecDeque<Prepared>>,
}

struct Connection {
    settings: Settings,
    client: Option<Arc<Client>>,
    /// Whether Rovo search is set up.
    rovo: bool,
}

struct Prepared {
    id: String,
    client: Arc<Client>,
    payload: Value,
}

pub fn run() -> Result<()> {
    let server =
        Server::http(ADDRESS).map_err(|error| format!("Could not listen on {ADDRESS}. {error}"))?;
    let settings = Settings::load();
    let client = settings
        .token()
        .and_then(|token| {
            settings
                .client(&token, settings.rovo_token().as_deref())
                .ok()
        })
        .map(Arc::new);
    let rovo = settings.rovo_token().is_some();
    let state = State {
        launch: secret()?,
        cookie: secret()?,
        csrf: secret()?,
        connection: Mutex::new(Connection {
            settings,
            client,
            rovo,
        }),
        prepared: Mutex::new(VecDeque::new()),
    };
    println!("{ORIGIN}/#{}", state.launch);
    io::stdout().flush().map_err(|error| error.to_string())?;
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for mut request in server.incoming_requests() {
                    let response = state.handle(&mut request)
                        .with_header(header("X-Content-Type-Options", "nosniff"))
                        .with_header(header("Referrer-Policy", "no-referrer"))
                        .with_header(header("Content-Security-Policy",
                            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"));
                    let _ = request.respond(response);
                }
            });
        }
    });
    Ok(())
}

impl State {
    fn handle(&self, request: &mut Request) -> Reply {
        if request_header(request, "Host") != Some(ADDRESS) {
            return error(400, "Use the localhost address printed by JiraLight.");
        }
        let path = request.url().to_owned();
        if request.method() == &Method::Get {
            match path.as_str() {
                "/" => {
                    return bytes(
                        200,
                        "text/html; charset=utf-8",
                        include_bytes!("index.html").to_vec(),
                    )
                }
                "/app.js" => {
                    return bytes(
                        200,
                        "text/javascript; charset=utf-8",
                        include_bytes!("app.js").to_vec(),
                    )
                }
                "/style.css" => {
                    return bytes(
                        200,
                        "text/css; charset=utf-8",
                        include_bytes!("style.css").to_vec(),
                    )
                }
                "/favicon.ico" => {
                    return bytes(
                        200,
                        "image/x-icon",
                        include_bytes!("../../../icon/JiraLight.ico").to_vec(),
                    )
                }
                _ => {}
            }
            if path.starts_with("/media/") {
                if !self.authenticated(request)
                    || request_header(request, "Sec-Fetch-Site")
                        .is_some_and(|site| !matches!(site, "same-origin" | "none"))
                {
                    return error(403, "Open the link printed by JiraLight.");
                }
                return self.media(request, &path);
            }
            return error(404, "Page not found.");
        }

        let Some(command) = path.strip_prefix("/api/") else {
            return error(404, "Page not found.");
        };
        if request.method() != &Method::Post {
            return error(405, "Use POST for JiraLight requests.");
        }
        if request_header(request, "Origin") != Some(ORIGIN)
            || request_header(request, "Content-Type") != Some("application/json")
        {
            return error(403, "This request must come from the JiraLight page.");
        }
        if command == "session" {
            return self.session(request);
        }
        if !self.authenticated(request)
            || request_header(request, "X-JiraLight-CSRF") != Some(&self.csrf)
        {
            return error(403, "Open the link printed by JiraLight.");
        }
        match read_json(request).and_then(|data| self.api(command, &data)) {
            Ok(data) => json_reply(200, &data),
            Err(message) => error(400, &message),
        }
    }

    fn authenticated(&self, request: &Request) -> bool {
        request_header(request, "Cookie").is_some_and(|cookies| {
            cookies.split(';').any(|cookie| {
                cookie.trim().strip_prefix("jiralight_session=") == Some(self.cookie.as_str())
            })
        })
    }

    fn session(&self, request: &mut Request) -> Reply {
        let data = match read_json(request) {
            Ok(data) => data,
            Err(message) => return error(400, &message),
        };
        if !self.authenticated(request) && data["launch"].as_str() != Some(&self.launch) {
            return error(403, "Open the link printed by JiraLight in the terminal.");
        }
        let connection = self.connection.lock().unwrap();
        json_reply(
            200,
            &json!({"csrf": self.csrf, "settings": connection.settings.public(),
            "scope": connection.settings.scope(), "connected": connection.client.is_some(),
            "rovo": connection.rovo}),
        )
        .with_header(header(
            "Set-Cookie",
            &format!(
                "jiralight_session={}; Path=/; HttpOnly; SameSite=Strict",
                self.cookie
            ),
        ))
    }

    fn client(&self) -> Result<(Arc<Client>, String)> {
        let connection = self.connection.lock().unwrap();
        let client = connection
            .client
            .clone()
            .ok_or("Connect to Jira in Settings.")?;
        Ok((client, connection.settings.scope()))
    }

    fn api(&self, command: &str, data: &Value) -> Result<Value> {
        if command == "settings" {
            let settings = Settings::from_json(data);
            let mut connection = self.connection.lock().unwrap();
            // An empty token field keeps the saved token.
            let typed = |field: &str| {
                let token = data[field].as_str().map(str::trim);
                token.filter(|token| !token.is_empty()).map(str::to_owned)
            };
            let token = typed("token")
                .or_else(|| settings.token())
                .ok_or("Enter your Jira API token.")?;
            let new_rovo = typed("rovo_token");
            let rovo = new_rovo.clone().or_else(|| settings.rovo_token());
            let client = settings.client(&token, rovo.as_deref())?;
            settings.save(&token)?;
            if let Some(token) = new_rovo {
                settings.save_rovo(&token)?;
            }
            let rovo = rovo.is_some();
            let result =
                json!({"settings": settings.public(), "scope": settings.scope(), "rovo": rovo});
            *connection = Connection {
                settings,
                client: Some(Arc::new(client)),
                rovo,
            };
            self.prepared.lock().unwrap().clear();
            return Ok(result);
        }

        let (client, _) = self.client()?;
        match command {
            "sprints" | "issues" | "search" | "rovo_search" | "issues_by_key" | "cached_detail"
            | "detail" | "clear_cache" | "prefetch_details" | "resolve_media" | "today_work"
            | "today_rollover" | "users" | "points" | "transition_options" | "transition"
            | "changelog" | "assign" => client.call(command, data),
            "worklog" => {
                let mut payload = data.clone();
                if let Some(started) = data["local_started"]
                    .as_str()
                    .filter(|value| !value.is_empty())
                {
                    let time = jiff::civil::DateTime::strptime("%Y-%m-%dT%H:%M", started)
                        .and_then(|time| time.to_zoned_datetime(jiff::tz::TimeZone::system()))
                        .map_err(|_| "Enter a valid local start time.")?;
                    payload["started"] = json!(time.timestamp().as_millisecond());
                }
                client.call(command, &payload)
            }
            "prepare_comment" => {
                let prepared = client.call(command, data)?;
                let id = secret()?;
                let mut entries = self.prepared.lock().unwrap();
                if entries.len() == 32 {
                    entries.pop_front();
                }
                entries.push_back(Prepared {
                    id: id.clone(), client,
                    payload: json!({"key": data["key"], "thread": data["thread"], "prepared_body": prepared["body"]}),
                });
                Ok(json!({"id": id, "blocks": prepared["blocks"]}))
            }
            "comment" => {
                let mut entries = self.prepared.lock().unwrap();
                let index = entries
                    .iter()
                    .position(|entry| {
                        Some(entry.id.as_str()) == data["id"].as_str()
                            && Arc::ptr_eq(&client, &entry.client)
                    })
                    .ok_or("Prepare the current comment again.")?;
                let entry = entries.remove(index).unwrap();
                drop(entries);
                let result = client.call(command, &entry.payload);
                if result.is_err() {
                    let mut entries = self.prepared.lock().unwrap();
                    if entries.len() == 32 {
                        entries.pop_front();
                    }
                    entries.push_back(entry);
                }
                result
            }
            _ => Err("Unknown JiraLight command.".into()),
        }
    }

    fn media(&self, request: &Request, path: &str) -> Reply {
        let (client, scope) = match self.client() {
            Ok(value) => value,
            Err(message) => return error(403, &message),
        };
        let parts: Vec<_> = path.split('/').collect();
        match parts.as_slice() {
            ["", "media", account, "preview", id] if *account == scope && attachment_id(id) => {
                let etag = format!("\"{account}-{id}-preview-v1\"");
                let response = if request_header(request, "If-None-Match") == Some(etag.as_str()) {
                    Response::empty(304).boxed()
                } else {
                    let image = match client.browser_preview(id) {
                        Ok(data) => data,
                        Err(message) => return error(404, &message),
                    };
                    let Some(mime) = image_type(&image) else {
                        return error(415, "Open this image in Jira.");
                    };
                    Response::from_data(image)
                        .with_header(header("Content-Type", mime))
                        .boxed()
                };
                response
                    .with_header(header("Cache-Control", "private, max-age=3600"))
                    .with_header(header("ETag", &etag))
            }
            ["", "media", account, variant @ ("file" | "view"), id, name]
                if *account == scope && attachment_id(id) && safe_encoded_filename(name) =>
            {
                if *variant == "view" {
                    match client.browser_image(id) {
                        Ok(image) => {
                            if let Some(mime) = image_type(&image) {
                                return bytes(200, mime, image);
                            }
                        }
                        Err(message) => return error(404, &message),
                    }
                }
                match client.browser_attachment(id) {
                    Ok(reader) => Response::new(
                        StatusCode(200),
                        vec![
                            header("Content-Type", "application/octet-stream"),
                            header(
                                "Content-Disposition",
                                &format!("attachment; filename*=UTF-8''{name}"),
                            ),
                            header("Cache-Control", "no-store"),
                        ],
                        Box::new(reader) as Box<dyn Read + Send>,
                        None,
                        None,
                    ),
                    Err(message) => error(404, &message),
                }
            }
            _ => error(404, "Attachment not found."),
        }
    }
}

fn secret() -> Result<String> {
    let mut random = [0; 24];
    getrandom::getrandom(&mut random)
        .map_err(|error| format!("Could not start a local session. {error}"))?;
    Ok(URL_SAFE_NO_PAD.encode(random))
}

fn read_json(request: &mut Request) -> Result<Value> {
    let mut body = Vec::new();
    request
        .as_reader()
        .take(MAX_JSON as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|_| "Could not read the request.")?;
    if body.len() > MAX_JSON {
        return Err("The request is too large.".into());
    }
    let data: Value = serde_json::from_slice(&body).map_err(|_| "Invalid JSON request.")?;
    if !data.is_object() {
        return Err("Expected a JSON object.".into());
    }
    Ok(data)
}

fn attachment_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn safe_encoded_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 1024
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"%.-_~".contains(&byte))
}

fn image_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [137, 80, 78, 71, 13, 10, 26, 10, ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [b'B', b'M', ..] => Some("image/bmp"),
        _ => None,
    }
}

fn request_header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    let mut values = request
        .headers()
        .iter()
        .filter(|header| header.field.equiv(name));
    let value = values.next()?.value.as_str();
    values.next().is_none().then_some(value)
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("ASCII HTTP header")
}

fn bytes(status: u16, mime: &str, body: Vec<u8>) -> Reply {
    Response::from_data(body)
        .with_status_code(status)
        .with_header(header("Content-Type", mime))
        .with_header(header("Cache-Control", "no-store"))
        .boxed()
}

fn json_reply(status: u16, data: &Value) -> Reply {
    bytes(
        status,
        "application/json; charset=utf-8",
        data.to_string().into_bytes(),
    )
}

fn error(status: u16, message: &str) -> Reply {
    json_reply(status, &json!({"error": message}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;

    fn test_state() -> State {
        let settings = Settings::from_json(&json!({
            "site": "https://example.atlassian.net", "email": "jira@example.net", "board": "1"
        }));
        let client = Arc::new(settings.client("fixture-token", None).unwrap());
        State {
            launch: "fixture-launch".into(),
            cookie: "fixture-cookie".into(),
            csrf: "fixture-csrf".into(),
            connection: Mutex::new(Connection {
                settings,
                client: Some(client),
                rovo: false,
            }),
            prepared: Mutex::new(VecDeque::new()),
        }
    }

    fn send(state: &State, head: &str, body: &str) -> String {
        let server = Server::http("127.0.0.1:0").unwrap();
        let address = server.server_addr().to_ip().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut request = server.recv().unwrap();
                let result = state.handle(&mut request);
                request.respond(result).unwrap();
            });
            let mut socket = TcpStream::connect(address).unwrap();
            write!(
                socket,
                "{head}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).unwrap();
            response
        })
    }

    #[test]
    fn session_requires_loopback_host_origin_and_launch_token() {
        let state = test_state();
        let request = "POST /api/session HTTP/1.1\r\nHost: 127.0.0.1:43753\r\nOrigin: http://127.0.0.1:43753\r\nContent-Type: application/json";
        assert!(send(&state, request, "{}").starts_with("HTTP/1.1 403"));
        let response = send(&state, request, r#"{"launch":"fixture-launch"}"#);
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.contains("jiralight_session=fixture-cookie"));
        assert!(response.contains("HttpOnly"));
        assert!(!response.contains("fixture-token"));
        assert!(send(
            &state,
            &request.replace("Host: 127.0.0.1:43753", "Host: attacker.invalid"),
            r#"{"launch":"fixture-launch"}"#
        )
        .starts_with("HTTP/1.1 400"));
        assert!(send(
            &state,
            &request.replace(
                "Origin: http://127.0.0.1:43753",
                "Origin: http://attacker.invalid"
            ),
            r#"{"launch":"fixture-launch"}"#
        )
        .starts_with("HTTP/1.1 403"));
    }

    #[test]
    fn writes_require_csrf_and_previews_revalidate_only_for_the_connected_account() {
        let state = test_state();
        let account = state.connection.lock().unwrap().settings.scope();
        let headers = "Host: 127.0.0.1:43753\r\nCookie: jiralight_session=fixture-cookie";
        let write = format!("POST /api/clear_cache HTTP/1.1\r\n{headers}\r\nOrigin: http://127.0.0.1:43753\r\nContent-Type: application/json");
        assert!(send(&state, &write, "{}").starts_with("HTTP/1.1 403"));
        assert!(send(
            &state,
            &format!("{write}\r\nX-JiraLight-CSRF: fixture-csrf"),
            "{}"
        )
        .starts_with("HTTP/1.1 200"));

        let request = format!("GET /media/{account}/preview/123 HTTP/1.1\r\n{headers}\r\nIf-None-Match: \"{account}-123-preview-v1\"");
        let response = send(&state, &request, "");
        assert!(response.starts_with("HTTP/1.1 304"));
        assert!(response.contains("private, max-age=3600"));
        let no_cookie = request.replace(headers, "Host: 127.0.0.1:43753");
        assert!(send(&state, &no_cookie, "").starts_with("HTTP/1.1 403"));
        assert!(
            send(&state, &request.replace(&account, "another-account"), "")
                .starts_with("HTTP/1.1 404")
        );
    }
}
