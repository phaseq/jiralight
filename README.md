# JiraLight

JiraLight is a local Jira Cloud sprint client. A Rust executable runs the server, and your browser displays the sprint table and issue details. See the [architecture decision records](docs/adr/README.md).

## Run

Build the CLI with Rust on Windows or macOS:

```sh
cargo build --locked --release --bin jiralight --target-dir build
```

On Windows, run `build\release\jiralight.exe` from a terminal. On macOS, run `./build/release/jiralight`. Open `http://127.0.0.1:43753/` in your browser. The address is always the same, and the server accepts requests only from the local machine. Keep the terminal command running while using JiraLight. Press Ctrl+C to stop the server. If another program uses port 43753, stop that program and start JiraLight again.

## Connect to Jira

In **Settings**, enter the Jira Cloud site URL, your Atlassian email and API token, and the numeric Jira board ID. For a scoped API token, enter the Jira Cloud ID too. JiraLight keeps the token in Windows Credential Manager or macOS Keychain. Existing Windows connection settings are reused. On macOS, re-enter the site, email, board, and cloud ID to reuse a matching token already stored in Keychain.

**Ask Rovo** is optional and needs a second API token. An Atlassian organization admin must first allow API tokens for the Atlassian MCP server, under **Connectors** in Atlassian Administration. Then create a token with the scope `search:rovo:agent-interface` and enter it as **Rovo API token** in **Settings**. To turn it off, revoke the token in your Atlassian account and delete the entry ending in `/rovo` from Credential Manager or Keychain.

## Use

- Pick a sprint and filter by assignee. Select an issue to see its description, fields, attachments, and comment threads. **Today** shows your logged work for the local day.
- Use the search field to open an issue by number, key, or address, or to find issues by words in their name, description, or comments. A number refers to the board's project. Put quotation marks around an exact phrase. **Back to sprint** returns to the sprint.
- Use **Ask Rovo** when you do not know the exact words. Describe the issue in your own words, and Atlassian's AI looks for issues by meaning. Each use can cost up to 10 of your organization's Rovo credits.
- Select an issue's State or Points cell to edit it. JiraLight loads the available states in the background when a sprint opens. Use **Log work** in the row to log work.
- Compose a comment or reply in the issue pane with **Add comment** or **Reply**. **Preview** shows the formatting and line breaks that JiraLight will send to Jira. Use **@ Mention** to pick an account.
- **Notifications** replaces the sprint table with comments that mention you, and new comments on issues you reported, are assigned to, or watch. Each row shows the issue key and a preview of the mention. Selecting a row opens the issue and jumps to the mention in the description or comment. Comments with an unread notification have a light yellow background. It covers issues updated in the last 14 days. Mark items as read or unread. The bubble shows how many are unread.
- Open or download attachments in the browser. Files embedded in a description or comment link to their attachment. The browser caches image previews privately for reuse. **Open in Jira** opens the issue in another tab.

Posting threaded replies relies on an undocumented Jira field. JiraLight reports when Jira creates a new top-level comment for a reply. See [comment threads and mentions](docs/adr/README.md#7-comment-threads-and-mentions).

## Verify

`cargo test --locked` exercises the shared Jira client with fixture responses and checks the local HTTP interface. [CLAUDE.md](CLAUDE.md) describes a faster setup for development.
