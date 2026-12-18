use super::*;
use std::collections::{HashMap, VecDeque};

/// Receives the method, the path below the API base, the query, and the JSON payload.
pub(super) type Transport =
    Box<dyn Fn(&str, &str, &[(&str, &str)], Option<Value>) -> Result<Response<Body>> + Send + Sync>;

/// The value of a row in the details table.
fn row<'a>(detail: &'a Value, label: &str) -> &'a str {
    let rows = detail["fields"].as_array().expect("details table");
    let found = rows.iter().find(|row| row[0] == label);
    found.and_then(|row| row[1].as_str()).expect(label)
}

fn pairs<'a>(query: &[(&'a str, &'a str)]) -> HashMap<&'a str, &'a str> {
    query.iter().copied().collect()
}

/// Folder name prefix of each test client's attachment cache.
pub(super) const TEST_CACHE: &str = "jiralight-test-";

const MEDIA_ID: &str = "1b9626e4-32a8-47b6-a662-4f4b15401f17";

/// A client with its own attachment cache, removed when the client is dropped.
fn mock_client() -> Client {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let mut client = Client::new(Settings {
        site: "https://example.atlassian.net/".into(),
        email: "example@example.test".into(),
        board: 42,
        cloud_id: String::new(),
        token: "fake-fixture-token".into(),
        rovo_token: "fake-rovo-token".into(),
    })
    .unwrap();
    let test = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let folder = format!("{TEST_CACHE}{}-{test}", std::process::id());
    client.files = std::env::temp_dir().join(folder);
    client
}

fn reply(status: u16, data: Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(Body::builder().data(data.to_string().into_bytes()))
        .unwrap()
}

#[test]
fn sprint_workflow_uses_board_fields_and_valid_jira_payloads() {
    let calls = Mutex::new(VecDeque::from([
        ("GET", "/rest/agile/1.0/board/42/sprint"),
        ("GET", "/rest/agile/1.0/board/42/configuration"),
        ("GET", "/rest/api/3/field"),
        ("GET", "/rest/software/1.0/board/42/sprint/7/issue"),
        ("GET", "/rest/software/1.0/board/42/sprint/7/issue"),
        ("GET", "/rest/api/3/issue/EX-1/transitions"),
        ("POST", "/rest/api/3/issue/EX-1/transitions"),
        ("PUT", "/rest/api/3/issue/EX-1"),
        ("POST", "/rest/api/3/issue/EX-1/worklog"),
    ]));
    let calls = std::sync::Arc::new(calls);
    let remaining = calls.clone();
    let mut client = mock_client();
    client.fixture = Some(Box::new(move |method, path, query, payload| {
        // The sprint list and the field lookup run in parallel, so accept the next
        // three expected requests in any order.
        let mut queue = calls.lock().unwrap();
        let position = queue
            .iter()
            .take(3)
            .position(|expected| *expected == (method, path))
            .unwrap_or_else(|| panic!("unexpected Jira request {method} {path}"));
        queue.remove(position);
        drop(queue);
        let query = pairs(query);
        let payload = payload.unwrap_or(Value::Null);

        Ok(match path {
            "/rest/agile/1.0/board/42/sprint" => reply(
                200,
                json!({"values": [
                {"id": 8, "name": "Next", "state": "future"},
                {"id": 7, "name": "Current", "state": "active"}
            ], "isLast": true}),
            ),
            "/rest/agile/1.0/board/42/configuration" => reply(
                200,
                json!({
                    "location": {"projectId": 27},
                    "estimation": {"type": "field", "field": {"fieldId": "customfield_8"}}
                }),
            ),
            "/rest/api/3/field" => reply(
                200,
                json!([
                    {"id": "customfield_8", "name": "Story Points", "schema": {"type": "number"}}
                ]),
            ),
            "/rest/software/1.0/board/42/sprint/7/issue" => {
                assert_eq!(
                    query["fields"],
                    "summary,status,assignee,priority,customfield_8"
                );
                if let Some(&token) = query.get("nextPageToken") {
                    assert_eq!(token, "second/+page");
                    reply(
                        200,
                        json!({"issues": [{"key": "EX-2", "fields": {"summary": "Next issue"}}], "isLast": true}),
                    )
                } else {
                    reply(
                        200,
                        json!({"issues": [{"key": "EX-1", "fields": {
                        "summary": "Deliver a change", "assignee": {"displayName": "Alex", "accountId": "fixture-user"},
                        "status": {"name": "In progress"}, "priority": {"name": "High"}, "customfield_8": 3
                    }}], "nextPageToken": "second/+page"}),
                    )
                }
            }
            "/rest/api/3/issue/EX-1/transitions" if method == "GET" => reply(
                200,
                json!({"transitions": [
                    {"id": "31", "name": "Resolve", "to": {"name": "Done"}, "fields": {
                        "resolution": {"name": "Resolution", "required": true,
                                       "schema": {"type": "resolution"}, "allowedValues": [{"id": "11", "name": "Fixed"}]}
                    }}
                ]}),
            ),
            "/rest/api/3/issue/EX-1/transitions" => {
                assert_eq!(
                    payload,
                    json!({"transition": {"id": "31"}, "fields": {"resolution": {"id": "11"}}})
                );
                reply(204, Value::Null)
            }
            "/rest/api/3/issue/EX-1" => {
                assert_eq!(payload, json!({"fields": {"customfield_8": 5.0}}));
                reply(204, Value::Null)
            }
            "/rest/api/3/issue/EX-1/worklog" => {
                assert_eq!(query["adjustEstimate"], "leave");
                assert_eq!(payload["timeSpent"], "1h 15m");
                // A local time with milliseconds and a numeric offset, as Jira requires.
                let started = payload["started"].as_str().unwrap();
                assert_eq!(started.len(), "2026-11-30T09:00:00.000+0100".len());
                assert_eq!(&started[19..23], ".000");
                assert_eq!(
                    timestamp(started).map(Timestamp::as_millisecond),
                    Some(1_796_025_600_000)
                );
                assert_eq!(
                    payload.pointer("/comment/content/0/content/0/text"),
                    Some(&json!("Implemented."))
                );
                reply(201, json!({"id": "44"}))
            }
            other => panic!("unexpected path {other}"),
        })
    }));

    assert_eq!(client.call("sprints", &json!({})).unwrap()[0]["id"], 7);
    let issues = client.call("issues", &json!({"sprint": 7})).unwrap();
    assert_eq!(issues["issues"][0]["points"], 3);
    assert_eq!(issues["issues"][0]["assignee_id"], "fixture-user");
    assert_eq!(issues["issues"][0]["priority"], "High");
    assert_eq!(issues["issues"][1]["key"], "EX-2");
    let issue = json!({"key": "EX-1", "status_id": "10"});
    let batch = json!({"issues": [issue]});
    let transitions = client.call("transition_options", &batch).unwrap();
    // The fixture accepts one transition request, so the second call uses the cache.
    assert_eq!(
        transitions,
        client.call("transition_options", &batch).unwrap()
    );
    let option = &transitions["EX-1"]["options"][0]["required"][0]["options"][0];
    assert_eq!(option["label"], "Fixed");
    client
        .call(
            "transition",
            &json!({"key": "EX-1", "id": "31", "fields": {
                "resolution": {"kind": "choice", "value": option["value"]}
            }}),
        )
        .unwrap();
    client
        .call("points", &json!({"key": "EX-1", "value": "5"}))
        .unwrap();
    client
        .call(
            "worklog",
            &json!({"key": "EX-1", "time": "1h 15m", "comment": "Implemented.",
                    "started": 1_796_025_600_000u64}),
        )
        .unwrap();
    assert!(remaining.lock().unwrap().is_empty());
}

#[test]
fn detail_returns_before_inline_media_probes_and_preserves_partial_comments() {
    let mut client = mock_client();
    *client.fields.lock().unwrap() = Some(Fields {
        merged: Some("customfield_101".into()),
        customer: Some("customfield_102".into()),
        ..Fields::default()
    });
    let body = json!({"type": "doc", "version": 1, "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "See figure."}]},
        {"type": "mediaSingle", "content": [{"type": "media", "attrs": {"id": MEDIA_ID, "type": "file"}}]}
    ]});
    let probe_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed_probes = probe_count.clone();
    client.fixture = Some(Box::new(move |method, path, query, _| {
        assert_eq!(method, "GET");
        let query = pairs(query);
        Ok(match path {
            "/rest/api/3/issue/EX-1" => {
                assert!(!query["fields"].contains("comment"));
                reply(
                    200,
                    json!({"fields": {
                        "description": body, "summary": "Example", "customfield_101": ["main"],
                        "customfield_102": {"name": "Example customer"}, "attachment": [
                            {"id": "19", "filename": "figure.png", "mimeType": "image/png", "size": 6}
                        ]
                    }}),
                )
            }
            // A partial first page continues at the first unread comment.
            "/rest/api/3/issue/EX-1/comment" => {
                assert_eq!(query["orderBy"], "created");
                let comment = if query["startAt"] == "0" {
                    json!({"id": "10", "body": body, "author": {"displayName": "Alex"}})
                } else {
                    assert_eq!(query["startAt"], "1");
                    json!({"id": "11", "body": "Second comment", "author": {"displayName": "Morgan"}})
                };
                reply(200, json!({"total": 2, "comments": [comment]}))
            }
            "/rest/api/3/attachment/content/19" if query["redirect"] == "true" => {
                observed_probes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Response::builder()
                    .status(303)
                    .header(
                        "Location",
                        format!("https://api.media.atlassian.com/file/{MEDIA_ID}/binary"),
                    )
                    .body(Body::builder().data(vec![]))
                    .unwrap()
            }
            "/rest/api/3/attachment/content/19" | "/rest/api/3/attachment/thumbnail/19" => {
                assert_eq!(query["redirect"], "false");
                Response::builder()
                    .header("Content-Type", "image/png")
                    .body(Body::builder().data(b"figure".to_vec()))
                    .unwrap()
            }
            other => panic!("unexpected path {other}"),
        })
    }));
    let detail = client.call("detail", &json!({"key": "EX-1"})).unwrap();
    assert_eq!(probe_count.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(detail["description"][1]["kind"], "pending_media");
    assert_eq!(detail["description"][1]["id"], MEDIA_ID);
    assert_eq!(detail["comments"][0]["blocks"][1]["id"], MEDIA_ID);
    assert_eq!(detail["comments"][1]["author"], "Morgan");
    assert_eq!(
        client
            .call("resolve_media", &detail["inline_media"])
            .unwrap()[MEDIA_ID],
        "19"
    );
    assert_eq!(probe_count.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(detail["attachments"][0]["name"], "figure.png");
    assert_eq!(row(&detail, "Merged to"), "main");
    assert_eq!(row(&detail, "Customer"), "Example customer");
    assert_eq!(detail["url"], "https://example.atlassian.net/browse/EX-1");
    assert_eq!(
        client.call("preview", &json!({"id": "19"})).unwrap(),
        "ZmlndXJl"
    );

    use std::time::{SystemTime, UNIX_EPOCH};
    let mark = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("jiralight-test-{mark}.png"));
    client
        .call("download", &json!({"id": "19", "path": path}))
        .unwrap();
    let content = std::fs::read(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(content, b"figure");
}

#[test]
fn restores_saved_sprint_when_it_has_closed() {
    let mut client = mock_client();
    *client.fields.lock().unwrap() = Some(Fields::default());
    client.fixture = Some(Box::new(|method, path, _, _| {
        assert_eq!(method, "GET");
        Ok(match path {
            "/rest/agile/1.0/board/42/sprint" => reply(
                200,
                json!({
                    "values": [{"id": 8, "name": "Current", "state": "active"}], "isLast": true
                }),
            ),
            "/rest/agile/1.0/sprint/7" => {
                reply(200, json!({"id": 7, "name": "Previous", "state": "closed"}))
            }
            other => panic!("unexpected path {other}"),
        })
    }));
    let sprints = client.call("sprints", &json!({"selected": 7})).unwrap();
    assert_eq!(sprints[0]["id"], 8);
    assert_eq!(sprints[1]["id"], 7);
    assert_eq!(sprints[1]["state"], "closed");
}

#[test]
fn refresh_clears_issues_while_board_loads_and_edits_keep_them() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let mut client = mock_client();
    *client.fields.lock().unwrap() = Some(Fields {
        points: Some("customfield_8".into()),
        ..Fields::default()
    });
    let requests = Arc::new(AtomicUsize::new(0));
    let calls = requests.clone();
    let previews = AtomicUsize::new(0);
    let comments = AtomicUsize::new(0);
    client.fixture = Some(Box::new(move |method, path, _, _| match (method, path) {
        ("GET", "/rest/agile/1.0/board/42/sprint") => {
            Ok(reply(200, json!({"values": [], "isLast": true})))
        }
        ("PUT", "/rest/api/3/issue/EX-1") => Ok(reply(204, Value::Null)),
        ("GET", "/rest/api/3/attachment/thumbnail/53") => {
            let count = previews.fetch_add(1, Ordering::Relaxed) + 1;
            Ok(Response::builder()
                .header("Content-Type", "image/png")
                .body(Body::builder().data(format!("preview {count}").into_bytes()))
                .unwrap())
        }
        ("GET", "/rest/api/3/issue/EX-1") => {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(reply(
                200,
                json!({"fields": {
                    "summary": "Example", "status": {"name": "Todo"},
                    "priority": {"name": "High"}, "customfield_8": 1
                }}),
            ))
        }
        ("GET", "/rest/api/3/issue/EX-1/comment") => {
            let count = comments.fetch_add(1, Ordering::Relaxed) + 1;
            Ok(reply(
                200,
                json!({"total": 1, "comments": [
                    {"id": "1", "body": format!("Comment {count}"), "author": {"displayName": "Alex"}}
                ]}),
            ))
        }
        other => panic!("unexpected cache fixture request: {other:?}"),
    }));
    let args = json!({"key": "EX-1"});
    let image = json!({"id": "53"});
    assert!(client.call("cached_detail", &args).unwrap().is_null());
    let first = client.call("detail", &args).unwrap();
    assert_eq!(first["priority"], "High");
    assert_eq!(row(&first, "Priority"), "High");
    let first_preview = client.call("preview", &image).unwrap();
    client.call("sprints", &Value::Null).unwrap();
    assert_eq!(client.call("detail", &args).unwrap(), first);
    assert_eq!(client.call("preview", &image).unwrap(), first_preview);

    client
        .call("points", &json!({"key": "EX-1", "value": "3"}))
        .unwrap();
    let board = json!({"key": "EX-1", "status": "Dev", "priority": "Low", "points": 3});
    let displayed = client.call("cached_detail", &board).unwrap();
    assert_eq!(displayed["status"], "Dev");
    assert_eq!(displayed["priority"], "Low");
    assert_eq!(row(&displayed, "Priority"), "Low");
    assert_eq!(row(&displayed, "Story Points"), "3");
    assert_eq!(displayed["comments"], first["comments"]);
    assert_eq!(requests.load(Ordering::Relaxed), 1);

    client.call("clear_cache", &Value::Null).unwrap();
    assert!(client.call("cached_detail", &args).unwrap().is_null());
    let latest = client.call("detail", &args).unwrap();
    assert_eq!(latest["comments"][0]["blocks"][0]["text"], "Comment 2");
    // An attachment never changes, so its preview stays on disk across Refresh.
    assert_eq!(client.call("preview", &image).unwrap(), first_preview);
}

#[test]
fn detail_preserves_formatting_and_safe_link_targets() {
    let mut media = media::Media::new("https://example.atlassian.net", &[]);
    let blocks = media.blocks(&json!({"type": "doc", "content": [
        {"type": "heading", "content": [{"type": "text", "text": "Acceptance criteria"}]},
        {"type": "paragraph", "content": [
            {"type": "text", "text": "Ask ", "marks": [{"type":"strong"}]},
            {"type": "mention", "attrs": {"id": "557057:alex", "text": "@Alex"}},
            {"type": "text", "text": " about "},
            {"type": "inlineCard", "attrs": {"url": "https://example.com/spec"}},
            {"type": "text", "text": " or see (https://example.com/a_(b)). "},
            {"type": "text", "text": "Spaced", "marks": [{"type":"link", "attrs": {"href":"https://example.com/a b#part"}}]},
            {"type": "text", "text": "Relative", "marks": [{"type":"link", "attrs": {"href":"/browse/EX-2"}}]},
            {"type": "text", "text": "Credentials", "marks": [{"type":"link", "attrs": {"href":"https://user:pw@example.com/"}}]},
            {"type": "text", "text": "Unsafe link", "marks": [{"type":"link", "attrs": {"href":"javascript:alert(1)"}}]}
        ]},
        {"type": "codeBlock", "content": [{"type": "text", "text": "  cargo test\n  ./verify"}]},
        {"type": "mediaSingle", "content": [{"type":"media", "attrs": {"id": MEDIA_ID, "alt": "Unknown image"}}]}
    ]}));
    assert_eq!(blocks.as_array().unwrap().len(), 4);
    assert_eq!(blocks[0]["style"], "heading");
    assert_eq!(blocks[1]["runs"][0]["bold"], true);
    assert_eq!(blocks[1]["runs"][1]["text"], "@Alex");
    assert_eq!(
        blocks[1]["runs"][1]["href"],
        "https://example.atlassian.net/jira/people/557057:alex"
    );
    let links: Vec<_> = blocks[1]["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|run| run["href"].as_str())
        .collect();
    assert_eq!(
        links,
        [
            "https://example.atlassian.net/jira/people/557057:alex",
            "https://example.com/spec",
            "https://example.com/a_(b)",
            "https://example.com/a%20b#part",
            "https://example.atlassian.net/browse/EX-2",
        ]
    );
    assert!(blocks[1]["text"].as_str().unwrap().ends_with("Unsafe link"));
    assert_eq!(blocks[2]["style"], "code");
    assert_eq!(blocks[2]["text"], "  cargo test\n  ./verify");
    // Media that matches no attachment stays visible under its name.
    assert_eq!(
        blocks[3],
        json!({"kind": "pending_media", "id": MEDIA_ID, "alt": "Unknown image"})
    );
}

#[test]
fn embedded_files_become_attachment_links_in_place() {
    let attachments = [
        json!({"id": "19", "filename": "figure.png", "mimeType": "image/png"}),
        json!({"id": "20", "filename": "part.zip", "mimeType": "application/zip"}),
        json!({"id": "21", "filename": "same.csb", "mimeType": "application/octet-stream"}),
        json!({"id": "22", "filename": "same.csb", "mimeType": "application/octet-stream"}),
    ];
    let embed = |kind: &str, alt: Value| json!({"type": kind, "attrs": {"id": MEDIA_ID, "type": "file", "alt": alt}});
    let text = |text: &str| json!({"type": "text", "text": text});
    let mut media = media::Media::new("https://example.atlassian.net", &attachments);
    let blocks = media.blocks(&json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [
            text("Open "), embed("mediaInline", Value::Null), text(" or "),
            embed("mediaInline", json!("figure.png")), text(" first.")
        ]},
        {"type": "mediaGroup", "content": [embed("media", json!("part.zip"))]},
        {"type": "mediaSingle", "content": [embed("media", json!("figure.png"))]},
        {"type": "mediaGroup", "content": [embed("media", json!("same.csb"))]},
        {"type": "bulletList", "content": [{"type": "listItem", "content": [
            {"type": "mediaGroup", "content": [embed("media", json!("part.zip"))]}
        ]}]},
        {"type": "table", "content": [{"type": "tableRow", "content": [
            {"type": "tableCell", "content": [{"type": "paragraph", "content": [text("Input")]}]},
            {"type": "tableCell", "content": [embed("media", json!("part.zip"))]}
        ]}]},
        {"type": "mediaSingle", "content": [{"type": "media", "attrs": {
            "type": "external", "url": "https://example.com/a.png", "alt": "Elsewhere"
        }}]}
    ]}));

    // A file inside a sentence keeps the sentence in one block, even when it is an image.
    assert_eq!(blocks[0]["text"], "Open Attachment or figure.png first.");
    assert_eq!(blocks[0]["runs"][1]["media"], MEDIA_ID);
    assert_eq!(blocks[0]["runs"][3]["attachment"], "19");
    assert_eq!(
        blocks[1]["runs"],
        json!([{"text": "part.zip", "attachment": "20"}])
    );
    assert_eq!(
        blocks[2],
        json!({"kind": "image", "id": "19", "alt": "figure.png"})
    );
    // The name does not say which of two attachments is meant, so the media ID decides.
    assert_eq!(blocks[3]["kind"], "pending_media");
    assert_eq!(blocks[4]["text"], "• part.zip");
    assert_eq!(blocks[5]["style"], "table_row");
    assert_eq!(blocks[5]["text"], "Input  │  part.zip");
    assert_eq!(blocks[6]["runs"][0]["href"], "https://example.com/a.png");
    assert_eq!(blocks.as_array().unwrap().len(), 7);
    // The lookup covers every attachment, not only images.
    assert_eq!(
        media.plan(),
        json!({"ids": [MEDIA_ID], "attachments": ["19", "20", "21", "22"]})
    );
}

#[test]
fn transition_lookups_reuse_results_per_status_and_retry_failures() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = requests.clone();
    let mut client = mock_client();
    *client.fields.lock().unwrap() = Some(Fields::default());
    client.fixture = Some(Box::new(move |method, path, _, _| {
        assert_eq!(method, "GET");
        let request = seen.fetch_add(1, Ordering::Relaxed);
        if path == "/rest/api/3/issue/EX-2/transitions" && request < 2 {
            return Ok(reply(429, json!({})));
        }
        Ok(reply(
            200,
            json!({"transitions": [{"id": "1", "name": "Go", "to": {"name": "Done"}}]}),
        ))
    }));
    let issue = |key: &str, status: &str| json!({"key": key, "status_id": status});
    let load = |issues: Value| {
        client
            .call("transition_options", &json!({"issues": issues}))
            .unwrap()
    };
    // One failure does not hide the other issue's states.
    let first = load(json!([issue("EX-1", "3"), issue("EX-2", "3")]));
    assert_eq!(first["EX-1"]["options"][0]["status"], "Done");
    assert!(first["EX-2"]["error"].as_str().unwrap().contains("429"));
    let second = load(json!([issue("EX-1", "3"), issue("EX-2", "3")]));
    assert_eq!(second["EX-2"]["options"][0]["status"], "Done");
    assert_eq!(requests.load(Ordering::Relaxed), 3);
    load(json!([issue("EX-1", "4")]));
    assert_eq!(requests.load(Ordering::Relaxed), 4);
}

#[test]
fn bulk_download_keeps_existing_files_and_reports_partial_failure() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let mut client = mock_client();
    client.fixture = Some(Box::new(|method, path, query, _| {
        assert_eq!(method, "GET");
        Ok(match path {
            "/rest/api/3/issue/EX-1" => {
                assert_eq!(query, [("fields", "attachment")]);
                reply(
                    200,
                    json!({"fields": {"attachment": [
                        {"id": "1", "filename": "report.txt"},
                        {"id": "2", "filename": "report.txt"},
                        {"id": "3", "filename": "CON.txt"},
                        {"id": "4", "filename": "../../secret.txt"},
                        {"id": "5", "filename": "failed.txt"}
                    ]}}),
                )
            }
            "/rest/api/3/attachment/content/5" => {
                reply(403, json!({"errorMessages":["Not accessible"]}))
            }
            path if path.starts_with("/rest/api/3/attachment/content/") => Response::builder()
                .header("Content-Type", "application/octet-stream")
                .body(Body::builder().data(b"attachment data".to_vec()))
                .unwrap(),
            other => panic!("unexpected path {other}"),
        })
    }));
    let mark = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("jiralight-download-{mark}"));
    let folder = root.join("EX-1");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("report.txt"), b"keep original").unwrap();

    let result = client
        .call("download_all", &json!({"key": "EX-1", "directory": root}))
        .unwrap();
    let saved = result["saved"].as_array().unwrap();
    assert_eq!(saved.len(), 4);
    assert_eq!(saved[0], "report (2).txt");
    assert_eq!(saved[1], "report (3).txt");
    assert_eq!(saved[2], "_CON.txt");
    assert!(saved[3].as_str().unwrap().ends_with("secret.txt"));
    assert_eq!(result["failed"][0]["name"], "failed.txt");
    assert_eq!(
        std::fs::read(folder.join("report.txt")).unwrap(),
        b"keep original"
    );
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 5);
    assert!(!root.join("secret.txt").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn today_counts_only_my_logs_within_local_day_and_includes_recent_unindexed_issues() {
    fn log(id: &str, author: &str, started: &str, seconds: u64) -> Value {
        json!({"id": id, "author": {"accountId": author}, "started": started, "timeSpentSeconds": seconds})
    }
    let mut client = mock_client();
    let day = worklogs::Day::fixture("2026-11-29T23:00:00Z", "2026-11-30T23:00:00Z");
    client.worklogs.record("NEW-1");
    client.fixture = Some(Box::new(|method, path, query, payload| {
        let response = match path {
            "/rest/api/3/myself" => {
                assert_eq!(method, "GET");
                reply(200, json!({"accountId": "my-account"}))
            }
            "/rest/api/3/search/jql" => {
                assert_eq!(method, "POST");
                let request = payload.unwrap();
                assert!(request["jql"]
                    .as_str()
                    .unwrap()
                    .contains("worklogAuthor = currentUser()"));
                if request["nextPageToken"] == "next" {
                    reply(200, json!({"issues": [{"key": "OTHER-1"}], "isLast": true}))
                } else {
                    reply(
                        200,
                        json!({"issues": [{"key": "OTHER-1"}], "nextPageToken": "next"}),
                    )
                }
            }
            "/rest/api/3/issue/OTHER-1/worklog" => {
                let query = pairs(query);
                assert_eq!(query["startedAfter"], "1795993199999");
                assert_eq!(query["startedBefore"], "1796079600000");
                if query["startAt"] == "2" {
                    reply(
                        200,
                        json!({"total": 5, "worklogs": [
                            log("3", "my-account", "2026-11-29T22:59:59.999+0000", 4000),
                            log("4", "my-account", "2026-12-01T00:00:00.000+0100", 4000),
                            log("5", "my-account", "2026-11-30T17:00:00.000+0100", 1800)
                        ]}),
                    )
                } else {
                    reply(
                        200,
                        json!({"total": 5, "worklogs": [
                            log("1", "my-account", "2026-11-30T00:00:00.000+0100", 3600),
                            log("2", "another-user", "2026-11-30T11:00:00Z", 2000)
                        ]}),
                    )
                }
            }
            "/rest/api/3/issue/NEW-1/worklog" => reply(
                200,
                json!({"total": 1, "worklogs": [
                    log("6", "my-account", "2026-11-30T19:00:00Z", 900)
                ]}),
            ),
            path => panic!("unexpected daily worklog request: {path}"),
        };
        Ok(response)
    }));
    let total = client.worklogs.today(&client, day).unwrap();
    assert_eq!(total, json!({"seconds": 6300, "display": "1h 45m"}));
}

#[test]
fn comments_follow_jira_threads_and_replies_mention_the_author() {
    let mut client = mock_client();
    *client.fields.lock().unwrap() = Some(Fields::default());
    let posted = std::sync::Arc::new(Mutex::new(Vec::new()));
    let requests = posted.clone();
    client.fixture = Some(Box::new(move |method, path, _, payload| {
        Ok(match (method, path) {
            ("GET", "/rest/api/3/issue/EX-1") => {
                reply(200, json!({"fields": {"summary": "Example"}}))
            }
            ("GET", "/rest/api/3/issue/EX-1/comment") => {
                let comment = |id: &str, parent: Option<u64>, author: &str| {
                    let mut comment = json!({"id": id, "body": format!("Comment {id}"),
                        "author": {"displayName": author, "accountId": format!("{author}-id")},
                        "created": "2026-11-30T09:00:00.000+0100"});
                    if let Some(parent) = parent {
                        comment["parentId"] = json!(parent);
                    }
                    comment
                };
                // Jira lists comments by creation time and links replies by parent ID.
                reply(
                    200,
                    json!({"total": 5, "comments": [
                        comment("1", None, "Alex"),
                        comment("2", None, "Sam"),
                        comment("3", Some(1), "Morgan"),
                        comment("4", Some(3), "Alex"),
                        comment("5", Some(99), "Kim")
                    ]}),
                )
            }
            ("POST", "/rest/api/3/issue/EX-1/comment") => {
                let payload = payload.unwrap();
                let threaded = payload["parentId"].is_number();
                requests.lock().unwrap().push(payload);
                reply(201, json!({"id": if threaded { "6" } else { "7" }}))
            }
            ("GET", "/rest/api/3/issue/EX-1/comment/6") => {
                reply(200, json!({"id": "6", "parentId": 1}))
            }
            other => panic!("unexpected comment request: {other:?}"),
        })
    }));

    let detail = client.call("detail", &json!({"key": "EX-1"})).unwrap();
    let shown: Vec<_> = detail["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["id"].as_str().unwrap(),
                c["thread"].as_str().unwrap(),
                c["reply"] == true,
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("1", "1", false),
            ("3", "1", true),
            ("4", "1", true),
            ("2", "2", false),
            ("5", "5", false)
        ]
    );
    assert_eq!(detail["comments"][1]["author_id"], "Morgan-id");
    assert_eq!(detail["comments"][0]["created"], 1_796_025_600_000u64);

    let answer = json!({"key": "EX-1", "text": "  @Morgan Thanks!\nSecond line  ", "thread": "1",
                        "mentions": [{"id": "Morgan-id", "name": "Morgan"}]});
    let outcome = client.call("comment", &answer).unwrap();
    assert_eq!(outcome, json!({"reply": true, "threaded": true}));
    assert!(client
        .call("cached_detail", &json!({"key": "EX-1"}))
        .unwrap()
        .is_null());
    let plain = json!({"key": "EX-1", "text": "Looks good."});
    assert_eq!(client.call("comment", &plain).unwrap()["reply"], false);
    let blank = json!({"key": "EX-1", "text": "  "});
    assert!(client.call("comment", &blank).is_err());

    let prepared = client
        .call(
            "prepare_comment",
            &json!({"text": "**One**\r\nTwo\r\n\r\nThree"}),
        )
        .unwrap();
    assert_eq!(prepared["blocks"][0]["text"], "One\nTwo");
    assert_eq!(prepared["blocks"][0]["runs"][0]["bold"], true);
    assert_eq!(prepared["blocks"][0]["paragraph_end"], true);
    assert_eq!(prepared["blocks"][1]["text"], "Three");
    client
        .call(
            "comment",
            &json!({"key": "EX-1", "prepared_body": prepared["body"]}),
        )
        .unwrap();

    let posted = posted.lock().unwrap();
    assert_eq!(posted[2]["body"], prepared["body"]);
    assert_eq!(posted[0]["parentId"], 1);
    assert_eq!(
        posted[0]["body"]["content"][0]["content"],
        json!([
            {"type": "mention", "attrs": {"id": "Morgan-id", "text": "@Morgan"}},
            {"type": "text", "text": " Thanks!"}
        ])
    );
    assert_eq!(
        posted[0]["body"]["content"][1]["content"][0]["text"],
        "Second line"
    );
    assert!(posted[1].get("parentId").is_none());
    assert_eq!(
        posted[1]["body"]["content"][0]["content"][0]["text"],
        "Looks good."
    );
}

#[test]
fn opened_attachments_stay_cached_for_a_day() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let downloads = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = downloads.clone();
    let mut client = mock_client();
    let mark = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let cache = std::env::temp_dir().join(format!("jiralight-cache-{mark}"));
    client.files = cache.clone();
    client.fixture = Some(Box::new(move |method, path, query, _| {
        assert_eq!((method, path), ("GET", "/rest/api/3/attachment/content/19"));
        assert_eq!(query, [("redirect", "false")]);
        counted.fetch_add(1, Ordering::Relaxed);
        Ok(Response::builder()
            .header("Content-Type", "image/png")
            .body(Body::builder().data(b"full image".to_vec()))
            .unwrap())
    }));
    let two_days_ago = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    let backdate = |path: &std::path::Path| {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(two_days_ago).unwrap();
    };
    let expired = cache.join("7").join("old.png");
    std::fs::create_dir_all(expired.parent().unwrap()).unwrap();
    std::fs::write(&expired, b"old").unwrap();
    backdate(&expired);

    let image = json!({"id": "19", "name": "../screen:shot.png"});
    let first = client.call("attachment_file", &image).unwrap();
    let path = std::path::PathBuf::from(first.as_str().unwrap());
    assert_eq!(path, cache.join("19").join("_screen_shot.png"));
    assert_eq!(std::fs::read(&path).unwrap(), b"full image");
    assert!(!cache.join("7").exists());
    assert_eq!(client.call("attachment_file", &image).unwrap(), first);
    assert_eq!(downloads.load(Ordering::Relaxed), 1);
    assert!(client
        .call("attachment_file", &json!({"id": "../19"}))
        .is_err());

    // A file older than a day is downloaded again.
    backdate(&path);
    assert_eq!(client.call("attachment_file", &image).unwrap(), first);
    assert_eq!(downloads.load(Ordering::Relaxed), 2);

    // Ending the session keeps recent files and deletes expired ones.
    drop(client);
    assert!(path.is_file());
    backdate(&path);
    let mut later = mock_client();
    later.files = cache.clone();
    drop(later);
    assert!(!cache.join("19").exists());
    std::fs::remove_dir_all(cache).unwrap();
}

#[test]
fn assignee_is_set_or_cleared_through_the_assign_endpoint() {
    let assigned = std::sync::Arc::new(Mutex::new(Vec::new()));
    let sent = assigned.clone();
    let mut client = mock_client();
    client.fixture = Some(Box::new(move |method, path, _query, payload| {
        Ok(match (method, path) {
            ("PUT", "/rest/api/3/issue/EX-1/assignee") => {
                sent.lock().unwrap().push(payload.unwrap());
                reply(204, Value::Null)
            }
            other => panic!("unexpected assign request: {other:?}"),
        })
    }));

    client
        .call("assign", &json!({"key": "EX-1", "accountId": "sam"}))
        .unwrap();
    client
        .call("assign", &json!({"key": "EX-1", "accountId": null}))
        .unwrap();
    assert!(client
        .call("assign", &json!({"key": "EX-1"}))
        .is_err());
    assert_eq!(
        *assigned.lock().unwrap(),
        [json!({"accountId": "sam"}), json!({"accountId": null})]
    );
}

#[test]
fn people_load_once_and_names_become_mentions() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pages = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = pages.clone();
    let posted = std::sync::Arc::new(Mutex::new(Vec::new()));
    let bodies = posted.clone();
    let mut client = mock_client();
    client.fixture = Some(Box::new(move |method, path, query, payload| {
        Ok(match (method, path) {
            ("GET", "/rest/api/3/myself") => reply(200, json!({"accountId": "alex-smith"})),
            ("GET", "/rest/api/3/users/search") => {
                counted.fetch_add(1, Ordering::Relaxed);
                let query = pairs(query);
                assert_eq!(query["maxResults"], "1000");
                let person = |id: &str, name: &str| json!({"accountId": id, "displayName": name, "active": true, "accountType": "atlassian"});
                let users = match query["startAt"] {
                    "0" => json!([
                        person("sam", "Sam"),
                        person("alex-smith", "Alex Smith"),
                        {"accountId": "gone", "displayName": "Former", "active": false, "accountType": "atlassian"},
                        {"accountId": "bot", "displayName": "Automation", "active": true, "accountType": "app"},
                        {"accountId": "client", "displayName": "Customer", "active": true, "accountType": "customer"}
                    ]),
                    "5" => json!([
                        person("alex", "alex"),
                        person("dup-1", "Dup Name"),
                        person("dup-2", "Dup Name")
                    ]),
                    _ => json!([]),
                };
                reply(200, users)
            }
            ("POST", "/rest/api/3/issue/EX-1/comment") => {
                bodies
                    .lock()
                    .unwrap()
                    .push(payload.unwrap()["body"].clone());
                reply(201, json!({"id": "9"}))
            }
            other => panic!("unexpected people request: {other:?}"),
        })
    }));

    let people = client.call("users", &Value::Null).unwrap();
    let names: Vec<_> = people
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    // The signed-in user comes first; everyone else stays sorted by name.
    assert_eq!(names, ["Alex Smith", "alex", "Dup Name", "Dup Name", "Sam"]);
    assert_eq!(people[0]["id"], "alex-smith");
    assert_eq!(client.call("users", &Value::Null).unwrap(), people);
    assert_eq!(pages.load(Ordering::Relaxed), 3);

    let text = "Hi @Alex Smith, ask @Sam or @Alexander.\nMail a@b.example to @Dup Name.";
    client
        .call("comment", &json!({"key": "EX-1", "text": text}))
        .unwrap();
    let chosen = json!([{"id": "dup-2", "name": "Dup Name"}]);
    let choice = json!({"key": "EX-1", "text": "@Dup Name", "mentions": chosen});
    client.call("comment", &choice).unwrap();

    let mention =
        |id: &str, name: &str| json!({"type": "mention", "attrs": {"id": id, "text": name}});
    let text = |text: &str| json!({"type": "text", "text": text});
    let posted = posted.lock().unwrap();
    assert_eq!(
        posted[0]["content"],
        json!([
            {"type": "paragraph", "content": [
                text("Hi "), mention("alex-smith", "@Alex Smith"), text(", ask "),
                mention("sam", "@Sam"), text(" or @Alexander.")
            ]},
            {"type": "paragraph", "content": [text("Mail a@b.example to @Dup Name.")]}
        ])
    );
    assert_eq!(
        posted[1]["content"][0]["content"],
        json!([mention("dup-2", "@Dup Name")])
    );
}

#[test]
fn changelog_is_shown_edited_and_offered_on_transitions() {
    let mut client = mock_client();
    *client.fields.lock().unwrap() = Some(Fields {
        changelog: Some("customfield_10530".into()),
        ..Fields::default()
    });
    let sent = std::sync::Arc::new(Mutex::new(Vec::new()));
    let requests = sent.clone();
    client.fixture = Some(Box::new(move |method, path, query, payload| {
        Ok(match (method, path) {
            ("GET", "/rest/api/3/issue/EX-1") => {
                assert!(pairs(query)["fields"].contains("customfield_10530"));
                reply(
                    200,
                    json!({"fields": {"summary": "Example", "customfield_10530": {
                        "type": "doc", "version": 1, "content": [{"type": "paragraph", "content": [
                            {"type": "text", "text": "Fixed a crash"}, {"type": "hardBreak"},
                            {"type": "text", "text": "in the importer"}
                        ]}]
                    }}}),
                )
            }
            ("GET", "/rest/api/3/issue/EX-1/comment") => {
                reply(200, json!({"total": 0, "comments": []}))
            }
            ("GET", "/rest/api/3/issue/EX-1/transitions") => {
                let changelog = |required| {
                    json!({"name": "Changelog", "required": required,
                    "schema": {"type": "string", "custom": "com.atlassian.jira.plugin.system.customfieldtypes:textarea"}})
                };
                reply(
                    200,
                    json!({"transitions": [
                        {"id": "111", "name": "QA-Todo", "to": {"name": "QA-Todo"},
                         "fields": {"customfield_10530": changelog(false)}},
                        {"id": "141", "name": "Done", "to": {"name": "Done"},
                         "fields": {"customfield_10530": changelog(true)}},
                        {"id": "171", "name": "Blocked", "to": {"name": "Blocked"}, "fields": {}}
                    ]}),
                )
            }
            ("POST", "/rest/api/3/issue/EX-1/transitions") | ("PUT", "/rest/api/3/issue/EX-1") => {
                requests.lock().unwrap().push(payload.unwrap());
                reply(204, Value::Null)
            }
            other => panic!("unexpected changelog request: {other:?}"),
        })
    }));
    let key = json!({"key": "EX-1"});
    let detail = client.call("detail", &key).unwrap();
    assert_eq!(detail["changelog"], "Fixed a crash\nin the importer");
    assert_eq!(detail["changelog_formatted"], false);
    assert_eq!(row(&detail, "Changelog"), "Fixed a crash\nin the importer");

    // Every transition that shows the field offers it, and it is never listed twice.
    let issue = json!({"key": "EX-1", "status_id": "3"});
    let options = client
        .call("transition_options", &json!({"issues": [issue]}))
        .unwrap();
    let options = &options["EX-1"]["options"];
    let offered: Vec<_> = options
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["changelog"] == true)
        .collect();
    assert_eq!(offered, [true, true, false]);
    assert_eq!(options[1]["required"], json!([]));

    client
        .call(
            "transition",
            &json!({"key": "EX-1", "id": "111", "changelog": " Fixed a crash "}),
        )
        .unwrap();
    assert!(client.call("cached_detail", &key).unwrap().is_null());
    client.call("detail", &key).unwrap();
    client
        .call("changelog", &json!({"key": "EX-1", "text": "Edited"}))
        .unwrap();
    assert!(client.call("cached_detail", &key).unwrap().is_null());
    client
        .call("changelog", &json!({"key": "EX-1", "text": "  "}))
        .unwrap();

    let sent = sent.lock().unwrap();
    let text = |value: &Value| value.pointer("/content/0/content/0/text").cloned();
    assert_eq!(sent[0]["transition"]["id"], "111");
    assert_eq!(
        text(&sent[0]["fields"]["customfield_10530"]),
        Some(json!("Fixed a crash"))
    );
    assert_eq!(
        text(&sent[1]["fields"]["customfield_10530"]),
        Some(json!("Edited"))
    );
    assert_eq!(sent[2], json!({"fields": {"customfield_10530": null}}));

    // Lists and links cannot survive a plain-text edit, so the apps warn first.
    let formatted = json!({"type": "doc", "content": [{"type": "bulletList", "content": [
        {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Item"}]}]}
    ]}]});
    assert_eq!(plain_text(&formatted), ("Item".into(), true));
}

#[test]
fn prefetch_caches_sprint_details_with_two_requests_and_no_images() {
    let counts = std::sync::Arc::new(Mutex::new(HashMap::<String, usize>::new()));
    let seen = counts.clone();
    let mut client = mock_client();
    *client.fields.lock().unwrap() = Some(Fields::default());
    let image = json!({"type": "doc", "version": 1, "content": [
        {"type": "mediaSingle", "content": [{"type": "media", "attrs": {"id": MEDIA_ID, "type": "file"}}]}
    ]});
    client.fixture = Some(Box::new(move |method, path, _, payload| {
        *seen
            .lock()
            .unwrap()
            .entry(format!("{method} {path}"))
            .or_default() += 1;
        let comment = |id: &str, body: &str| json!({"id": id, "body": body, "author": {"displayName": "Alex"}});
        Ok(match (method, path) {
            ("POST", "/rest/api/3/search/jql") => {
                let request = payload.unwrap();
                assert_eq!(request["jql"], "sprint = 7");
                assert!(request["fields"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("comment")));
                let issue = |key: &str, total: u64, comments: Value, extra: Value| {
                    let mut fields =
                        json!({"summary": key, "comment": {"total": total, "comments": comments}});
                    fields
                        .as_object_mut()
                        .unwrap()
                        .extend(extra.as_object().unwrap().clone());
                    json!({"key": key, "fields": fields})
                };
                reply(
                    200,
                    json!({"isLast": true, "issues": [
                        issue("EX-1", 0, json!([]), json!({"description": image, "attachment": [
                            {"id": "19", "filename": "figure.png", "mimeType": "image/png"}
                        ]})),
                        issue("EX-2", 2, json!([comment("10", "Question"), comment("11", "Answer")]), json!({})),
                        // A partial embedded page: this issue loads its comments directly.
                        issue("EX-3", 2, json!([comment("20", "First")]), json!({})),
                        issue("EX-4", 1, json!([comment("30", "Other")]), json!({}))
                    ]}),
                )
            }
            ("POST", "/rest/api/3/comment/list") => {
                // Jira rejects any other key in the body. Comment 11 answers comment 10.
                let payload = payload.unwrap();
                assert_eq!(
                    payload.as_object().unwrap().keys().collect::<Vec<_>>(),
                    ["ids"]
                );
                let ids = payload["ids"].clone();
                let values: Vec<_> = ids
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|id| {
                        let mut found = comment(&id.to_string(), "Text");
                        if *id == 11 {
                            found["parentId"] = json!(10);
                        }
                        found
                    })
                    .collect();
                reply(200, json!({"isLast": true, "startAt": 0, "values": values}))
            }
            ("GET", "/rest/api/3/issue/EX-3/comment") => reply(
                200,
                json!({"total": 2, "comments": [
                    comment("20", "First"), comment("21", "Second")
                ]}),
            ),
            other => panic!("unexpected prefetch request: {other:?}"),
        })
    }));
    let request = json!({"sprint": 7, "keys": ["EX-3", "EX-1", "EX-2"]});
    assert_eq!(
        client.call("prefetch_details", &request).unwrap(),
        json!({"details": 3})
    );
    let count = |key: &str| counts.lock().unwrap().get(key).copied().unwrap_or(0);
    assert_eq!(count("POST /rest/api/3/search/jql"), 1);
    // The bulk request covers EX-2 only: EX-1 has no comments and EX-3 has a partial page.
    assert_eq!(count("POST /rest/api/3/comment/list"), 1);
    assert_eq!(count("GET /rest/api/3/issue/EX-3/comment"), 1);

    // Opening a prefetched issue needs no request; the fixture has no issue route.
    let threaded = client.call("detail", &json!({"key": "EX-2"})).unwrap();
    assert_eq!(threaded["comments"][1]["reply"], true);
    let partial = client.call("detail", &json!({"key": "EX-3"})).unwrap();
    assert_eq!(partial["comments"].as_array().unwrap().len(), 2);
    let pictured = client.call("detail", &json!({"key": "EX-1"})).unwrap();
    assert_eq!(pictured["description"][0]["kind"], "pending_media");
    assert!(client
        .call("cached_detail", &json!({"key": "EX-4"}))
        .unwrap()
        .is_null());
    // Images load only when an issue opens, never during the prefetch.
    assert!(counts
        .lock()
        .unwrap()
        .keys()
        .all(|key| !key.contains("attachment")));

    // Without keys, the whole sprint is loaded; cached issues are skipped.
    client
        .call("prefetch_details", &json!({"sprint": 7}))
        .unwrap();
    assert!(!client
        .call("cached_detail", &json!({"key": "EX-4"}))
        .unwrap()
        .is_null());
}

#[test]
fn opened_images_keep_their_previews_and_media_ids_on_disk() {
    let previews = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = previews.clone();
    let mut client = mock_client();
    client.fixture = Some(Box::new(move |_, path, query, _| {
        Ok(match path {
            "/rest/api/3/attachment/content/19" => {
                assert_eq!(pairs(query)["redirect"], "true");
                Response::builder()
                    .status(303)
                    .header(
                        "Location",
                        format!("https://api.media.atlassian.com/file/{MEDIA_ID}/binary"),
                    )
                    .body(Body::builder().data(vec![]))
                    .unwrap()
            }
            "/rest/api/3/attachment/thumbnail/19" => {
                counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Response::builder()
                    .header("Content-Type", "image/png")
                    .body(Body::builder().data(b"figure".to_vec()))
                    .unwrap()
            }
            other => panic!("unexpected image request: {other}"),
        })
    }));
    let plan = json!({"ids": [MEDIA_ID], "attachments": ["19"]});
    assert_eq!(
        client.call("resolve_media", &plan).unwrap(),
        json!({MEDIA_ID: "19"})
    );
    assert_eq!(
        client.call("preview", &json!({"id": "19"})).unwrap(),
        "ZmlndXJl"
    );
    assert_eq!(
        client.call("preview", &json!({"id": "19"})).unwrap(),
        "ZmlndXJl"
    );
    assert_eq!(previews.load(std::sync::atomic::Ordering::Relaxed), 1);

    // A new session reuses both from disk without any request.
    let mut later = mock_client();
    later.files = client.files.clone();
    later.fixture = Some(Box::new(|method, path, _, _| {
        panic!("unexpected request: {method} {path}")
    }));
    assert_eq!(
        later.call("resolve_media", &plan).unwrap(),
        json!({MEDIA_ID: "19"})
    );
    assert_eq!(
        later.call("preview", &json!({"id": "19"})).unwrap(),
        "ZmlndXJl"
    );
}

#[test]
fn search_opens_typed_issues_and_falls_back_to_text() {
    let mut client = mock_client();
    *client.fields.lock().unwrap() = Some(Fields {
        points: Some("customfield_8".into()),
        ..Fields::default()
    });
    let calls = std::sync::Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    client.fixture = Some(Box::new(move |method, path, query, payload| {
        seen.lock().unwrap().push(format!("{method} {path}"));
        Ok(match path {
            "/rest/agile/1.0/board/42" => {
                reply(200, json!({"id": 42, "location": {"projectKey": "EX"}}))
            }
            "/rest/api/3/issue/EX-12" => {
                assert_eq!(
                    pairs(query)["fields"],
                    "summary,status,assignee,priority,customfield_8"
                );
                reply(
                    200,
                    json!({"id": "1012", "key": "EX-12", "fields": {"summary": "Found", "customfield_8": 2}}),
                )
            }
            "/rest/api/3/issue/UTF-8" => {
                reply(404, json!({"errorMessages": ["Issue does not exist"]}))
            }
            "/rest/api/3/issue/EX-13" => reply(429, Value::Null),
            "/rest/api/3/search/jql" => {
                let payload = payload.unwrap();
                assert_eq!(
                    payload["jql"],
                    r#"text ~ "\"UTF-8\"" ORDER BY updated DESC"#
                );
                assert_eq!(payload["reconcileIssues"], json!([1012]));
                reply(
                    200,
                    json!({"issues": [{"id": "1014", "key": "OTHER-3", "fields": {"summary": "Encoding"}}],
                           "nextPageToken": "more"}),
                )
            }
            other => panic!("unexpected path {other}"),
        })
    }));
    let search = |text: &str| client.call("search", &json!({"text": text, "edited": ["1012"]}));
    for text in [
        "12",
        " ex-12 ",
        "https://example.atlassian.net/browse/EX-12?focusedCommentId=1",
        "12",
    ] {
        let found = search(text).unwrap();
        assert_eq!(found["exact"], true);
        assert_eq!(found["issues"][0]["key"], "EX-12");
        assert_eq!(found["issues"][0]["points"], 2);
    }
    // The board's project is looked up once.
    let boards = |calls: &Vec<String>| calls.iter().filter(|call| call.contains("board")).count();
    assert_eq!(boards(&calls.lock().unwrap()), 1);

    let found = search("UTF-8").unwrap();
    assert_eq!(found["exact"], false);
    assert_eq!(found["more"], true);
    assert_eq!(found["issues"][0]["key"], "OTHER-3");
    // Only a missing issue turns into a text search.
    assert!(search("EX-13").unwrap_err().contains("429"));
    assert!(search("  ").is_err());
}

#[test]
fn rovo_finds_issues_by_meaning_and_jira_supplies_the_rows() {
    const CLOUD: &str = "1b9626e4-32a8-47b6-a662-4f4b15401f17";
    let mut client = mock_client();
    *client.fields.lock().unwrap() = Some(Fields::default());
    let calls = std::sync::Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    client.fixture = Some(Box::new(move |_, path, query, payload| {
        let payload = payload.unwrap_or_default();
        let method = payload["method"].as_str().unwrap_or(path).to_owned();
        seen.lock().unwrap().push(method.clone());
        let result = |data: Value| {
            reply(
                200,
                json!({"jsonrpc": "2.0", "id": payload["id"], "result": data}),
            )
        };
        if path == "/rovo" && method != "initialize" {
            assert_eq!(pairs(query)["session"], "s1");
        }
        Ok(match method.as_str() {
            "/_edge/tenant_info" => reply(200, json!({"cloudId": CLOUD})),
            "initialize" => {
                let mut response = result(json!({"capabilities": {}}));
                let session = "s1".parse().unwrap();
                response.headers_mut().insert("mcp-session-id", session);
                response
            }
            "notifications/initialized" => reply(202, Value::Null),
            "tools/list" => result(json!({"tools": [{"name": "search", "inputSchema": {
                "properties": {"query": {}, "cloudId": {}}, "required": ["query", "cloudId"]}}]})),
            "tools/call" => {
                assert_eq!(
                    payload["params"],
                    json!({"name": "search",
                    "arguments": {"query": "tool hits the part", "cloudId": CLOUD}})
                );
                let found = json!({"results": [
                    {"id": format!("ari:cloud:jira:{CLOUD}:issue/1012"), "title": "Collision"},
                    {"url": "https://example.atlassian.net/wiki/spaces/A/pages/1"},
                    // An issue on another site can have the ID of an unrelated local issue.
                    {"id": "ari:cloud:jira:00000000-0000-0000-0000-000000000000:issue/55"},
                    {"url": "https://example.atlassian.net/browse/EX-3?x=1"},
                    {"url": "https://example.atlassian.net/browse/EX-12"}
                ]});
                let answer = json!({"jsonrpc": "2.0", "id": payload["id"],
                    "result": {"content": [{"type": "text", "text": found.to_string()}]}});
                let stream = format!(
                    "event: message\ndata: {{\"method\":\"progress\"}}\n\ndata: {answer}\n\n"
                );
                Response::builder()
                    .header("Content-Type", "text/event-stream; charset=utf-8")
                    .body(Body::builder().data(stream.into_bytes()))
                    .unwrap()
            }
            "/rest/api/3/issue/bulkfetch" => {
                assert_eq!(payload["issueIdsOrKeys"], json!(["1012", "EX-3", "EX-12"]));
                reply(
                    200,
                    json!({"issues": [
                        {"id": "1003", "key": "EX-3", "fields": {"summary": "Third"}},
                        {"id": "1012", "key": "EX-12", "fields": {"summary": "Twelfth"}}
                    ]}),
                )
            }
            other => panic!("unexpected request {other}"),
        })
    }));
    let found = client
        .call("rovo_search", &json!({"text": "tool hits the part"}))
        .unwrap();
    let keys: Vec<_> = found["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["key"])
        .collect();
    assert_eq!(keys, ["EX-12", "EX-3"]);
    // A paid search runs exactly once.
    let calls = calls.lock().unwrap();
    assert_eq!(calls.iter().filter(|call| *call == "tools/call").count(), 1);
}

#[test]
fn rovo_explains_setup_problems_and_unknown_inputs() {
    let mut client = mock_client();
    client
        .cloud
        .set("1b9626e4-32a8-47b6-a662-4f4b15401f17".into())
        .unwrap();
    client.fixture = Some(Box::new(|_, _, _, _| Ok(reply(401, Value::Null))));
    let ask = |client: &Client| {
        client
            .call("rovo_search", &json!({"text": "x"}))
            .unwrap_err()
    };
    assert!(ask(&client).contains("admin"));
    client.fixture = Some(Box::new(|_, _, _, payload| {
        let payload = payload.unwrap();
        assert_ne!(payload["method"], "tools/call");
        Ok(reply(
            200,
            json!({"id": payload["id"], "result": {"tools": [
            {"name": "search", "inputSchema": {"required": ["query", "space"]}}]}}),
        ))
    }));
    assert!(ask(&client).contains("\"space\""));
    client.rovo = None;
    assert!(ask(&client).contains("Settings"));
}

#[test]
fn notifications_list_mentions_and_comments_and_track_read_marks() {
    let now = jiff::Timestamp::now().to_string();
    let mut client = mock_client();
    client.fixture = Some(Box::new(move |method, path, _query, payload| {
        let payload = payload.unwrap_or(Value::Null);
        Ok(match (method, path) {
            ("GET", "/rest/api/3/myself") => reply(200, json!({"accountId": "me-id"})),
            ("GET", "/rest/agile/1.0/board/42") => {
                reply(200, json!({"location": {"projectKey": "EX"}}))
            }
            ("POST", "/rest/api/3/search/jql") => {
                let jql = payload["jql"].as_str().unwrap_or_default();
                let issue = |key: &str| {
                    // EX-1 mentions the user in its description, EX-2 does not.
                    let description = if key == "EX-1" {
                        json!({"type": "doc", "content": [{"type": "paragraph", "content": [
                            {"type": "text", "text": "Needs a review by "},
                            {"type": "mention", "attrs": {"id": "me-id", "text": "@Me"}}
                        ]}]})
                    } else {
                        json!({"type": "doc", "content": []})
                    };
                    json!({"key": key, "id": if key == "EX-1" { "1001" } else { "1002" },
                        "fields": {"summary": format!("Summary {key}"), "updated": "2026-12-18T10:00:00.000Z",
                                   "description": description}})
                };
                let issues = if jql.starts_with("project") {
                    vec![issue("EX-1"), issue("EX-2")]
                } else {
                    vec![issue("EX-1")]
                };
                reply(200, json!({"issues": issues, "isLast": true}))
            }
            ("GET", "/rest/api/3/issue/EX-1/comment") => reply(200, json!({"total": 2, "comments": [
                {"id": "101", "author": {"accountId": "other-id", "displayName": "Alex"},
                 "created": now, "body": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Looks good"}]}]}},
                {"id": "102", "author": {"accountId": "me-id", "displayName": "Me"},
                 "created": now, "body": {"type": "doc", "content": []}}
            ]})),
            ("GET", "/rest/api/3/issue/EX-2/comment") => reply(200, json!({"total": 2, "comments": [
                {"id": "201", "author": {"accountId": "morgan-id", "displayName": "Morgan"},
                 "created": now, "body": {"type": "doc", "content": [{"type": "paragraph", "content": [
                    {"type": "text", "text": "Please check "},
                    {"type": "mention", "attrs": {"id": "me-id", "text": "@Me"}}
                 ]}]}},
                {"id": "202", "author": {"accountId": "morgan-id", "displayName": "Morgan"},
                 "created": now, "body": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Unrelated"}]}]}}
            ]})),
            _ => panic!("unexpected Jira request {method} {path}"),
        })
    }));

    let list = client.call("inbox", &json!({})).unwrap();
    assert_eq!(list["unread"], 3);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    // The mention in EX-2 is an item even though the user is not involved in EX-2.
    assert!(items.iter().any(|item| item["comment"] == "201"
        && item["reason"] == "mention"
        && item["key"] == "EX-2"
        && item["text"].as_str().unwrap().contains("@Me")));
    // EX-1 is the user's issue, so the comment by someone else is a notification.
    assert!(items.iter().any(|item| item["comment"] == "101"
        && item["reason"] == "comment"
        && item["read"] == false));
    // A mention in the description jumps to the description, not to a comment.
    let description = items
        .iter()
        .find(|item| item["description"] == true)
        .expect("description mention");
    assert_eq!(description["key"], "EX-1");
    assert!(description["comment"].is_null());
    let description_id = description["id"].as_str().unwrap().to_owned();
    assert!(description_id.starts_with("desc-1001-"));
    // The user's own comments and uninvolved comments are not notifications.
    assert!(!items.iter().any(|item| item["comment"] == "102" || item["comment"] == "202"));

    client
        .call("inbox_read", &json!({"ids": ["201"], "read": true}))
        .unwrap();
    let list = client.call("inbox", &json!({})).unwrap();
    assert_eq!(list["unread"], 2);
    let marked = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["comment"] == "201")
        .unwrap();
    assert_eq!(marked["read"], true);

    client
        .call("inbox_read", &json!({"ids": [description_id.clone()], "read": true}))
        .unwrap();
    assert_eq!(client.call("inbox", &json!({})).unwrap()["unread"], 1);

    client
        .call("inbox_read", &json!({"ids": ["201", description_id], "read": false}))
        .unwrap();
    assert_eq!(client.call("inbox", &json!({})).unwrap()["unread"], 3);
}

#[test]
fn plain_text_keeps_mention_names() {
    let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "mention", "attrs": {"id": "me-id", "text": "@Fabian Beckmann"}},
        {"type": "text", "text": " please look"}
    ]}]});
    assert_eq!(plain_text(&body).0, "@Fabian Beckmann please look");
}
