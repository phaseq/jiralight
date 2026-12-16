# JiraLight

JiraLight is a local Jira Cloud sprint client. A Rust executable runs the server, and your browser displays the sprint table and issue details. See the [architecture decision records](docs/adr/README.md).

## Run

Build the CLI with Rust on Windows or macOS:

```sh
cargo build --locked --release --bin jiralight --target-dir build
```

On Windows, run `build\release\jiralight.exe` from a terminal. On macOS, run `./build/release/jiralight`. Open the URL printed in the terminal. It starts with `http://127.0.0.1:43753/` and includes a session link for the current run. Keep the terminal command running while using JiraLight. Press Ctrl+C to stop the server. If another program uses port 43753, stop that program and start JiraLight again.

## Connect to Jira

In **Settings**, enter the Jira Cloud site URL, your Atlassian email and API token, and the numeric Jira board ID. For a scoped API token, enter the Jira Cloud ID too. JiraLight keeps the token in Windows Credential Manager or macOS Keychain. Existing Windows connection settings are reused. On macOS, re-enter the site, email, board, and cloud ID to reuse a matching token already stored in Keychain.

## Use

- Pick a sprint and filter by assignee. Select an issue to see its description, fields, attachments, and comment threads. **Today** shows your logged work for the local day.
- Select an issue's State or Points cell to edit it. JiraLight loads the available states in the background when a sprint opens. Use **Log work** in the row to log work.
- Compose a comment or reply in the issue pane with **Add comment** or **Reply**. **Preview** shows the formatting and line breaks that JiraLight will send to Jira. Use **@ Mention** to pick an account.
- Open or download attachments in the browser. Files embedded in a description or comment link to their attachment. The browser caches image previews privately for reuse. **Open in Jira** opens the issue in another tab.

Posting threaded replies relies on an undocumented Jira field. JiraLight reports when Jira creates a new top-level comment for a reply. [ADR 0006](docs/adr/0006-comment-threads-and-mentions.md)

## Verify

`cargo test --locked` exercises the shared Jira client with fixture responses and checks the local HTTP interface.
