# JiraLight

JiraLight is a native Jira Cloud sprint client. It uses AppKit on macOS, Win32 on Windows, and a shared Rust Jira client. The reasons behind its design are recorded in the [architecture decision records](docs/adr/README.md).

## Run

- **Apple silicon with macOS 27 or later.** Open `build/JiraLight.app`. To build from source, install Rust for `aarch64-apple-darwin` and Xcode or command line tools with the macOS 27 SDK, then run `./macos/build.sh`.
- **Windows 10 or later.** Run `build\JiraLight.exe` on x64 Windows. To build from source on Windows, install Rust with the MSVC toolchain and the C++ build tools, then run `cargo build --locked --release --bin jiralight`. The executable is in `target\release`.

## Connect to Jira

In **Settings**, enter your Jira Cloud site URL, Atlassian email, and Jira API token. Enter the numeric board ID from the Jira board URL after `/boards/`. The CutSim reference board uses ID `303`. For a scoped API token, enter the Jira Cloud ID as well. JiraLight saves API tokens in macOS Keychain or Windows Credential Manager.

Jira permissions determine which issues and comments you can see and which edits you can make. The app discovers standard and custom Jira fields for the configured board. Use **Open in Jira** for workflow forms and media that JiraLight cannot display.

## Use

### Sprint

The app loads the sprint on startup and on **Refresh**. It selects the active sprint by default and lets you switch to upcoming sprints. It remembers your selected sprint and assignee per board and account. Filter by assignee or choose **All Assignees**. Select an issue to see its details, or use **Change State**, **Story Points**, and **Log Work** above the list. JiraLight loads available states in the background when a sprint opens and reuses them for each issue until its state changes.

**Today** shows your logged work across visible Jira issues for your computer's local day. It refreshes after logging work, at midnight, and when you use **Refresh**.

### Issue details

When a sprint opens, JiraLight loads the details of all its issues in the background, so issues usually open instantly. Inline images load when you open an issue. The description comes first, followed by a table of properties, attachments, and comments. Click an inline image to open the full attachment in Quick Look on macOS or in the default image viewer on Windows. JiraLight keeps opened images in a temporary folder for one day. Web links and Jira mentions open in your default browser. **Open in Jira** opens the selected issue in your browser.

The **Changelog** row shows the issue's changelog entry. Use **Edit** to change it. When a state change can set the changelog, such as moving to QA-Todo, the dialog shows it so you can fill it in before the move.

Issue details stay in memory for the session, up to 12 MiB. **Refresh** clears them and reloads the selected issue. Image previews stay in a temporary folder for one day, because attachments never change.

### Comments

Use **Add Comment** to comment on the selected issue, or **Reply** on a comment to answer it in its thread. A reply starts with a mention of the author you answer, as Jira does, and appears indented below the comment that started the thread. To mention someone, type @ and a few letters of their name on macOS, or use **@ Mention** on Windows to pick from a filterable list. JiraLight loads the site's active people once per session.

### Attachments

Select an attachment to save it to disk. **Download All** saves the issue's attachments in `Downloads/<issue-key>` and gives new names to duplicates.

## Verify the Jira integration

`cargo test --locked` exercises sprint pagination, field discovery, status transitions, story points, worklogs, comment threads, replies and mentions, the changelog, sprint prefetching, cache retention, memory limits, and manual refresh, the image cache on disk, bulk attachment downloads, rich text, and inline image mapping using fixture responses.

## Known gaps

- The Windows executable builds, but has not been run against Jira.
- Posting a threaded reply relies on an undocumented Jira field ([ADR 0006](docs/adr/0006-comment-threads-and-mentions.md)). Reading threads was checked against a live site; posting one has not been confirmed. If Jira adds the reply as a new comment instead, JiraLight says so.
