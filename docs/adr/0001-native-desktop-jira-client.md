# ADR 0001 — Native desktop interfaces with a shared Jira Cloud client

**Status** Accepted and implemented

## Context

JiraLight is a Windows and macOS client for day-to-day sprint work. The priorities agreed in the project discussion were low memory and CPU use, fast repeated actions, and a readable issue view. A typical session involves filtering a sprint by assignee, opening and revisiting issues, changing states and story points, logging work, and checking the day’s total. Jira’s web interface remains available through **Open in Jira** for the full Jira feature set.

## Decision

Use Swift and AppKit on macOS, Rust and Win32 on Windows, and a shared Rust Jira Cloud client. AppKit calls the Rust library through a C ABI. The Windows application calls the library directly. The shared client owns Jira API requests, workflow and field handling, worklog totals, attachment transfers, and caching. The native interfaces own layout, input, and platform integration. [macOS bridge](../../macos/JiraCore.h) · [Windows entry point](../../src/bin/jiralight.rs) · [Shared client](../../src/lib.rs)

Keep the shared client's dependencies small: ureq with rustls for HTTPS, serde_json, base64 (which ureq already requires), and jiff for the local time zone. Parse URLs with ureq's URI type and build JSON without derive macros, so the macOS build needs no procedural macros. [Manifest](../../Cargo.toml)

Target macOS 27 or later on Apple silicon. The build uses the app bundle’s minimum version for both the Swift interface and the Rust library, and startup uses the current AppKit activation API directly. [macOS build](../../macos/build.sh) · [Bundle metadata](../../macos/Info.plist)

Connect directly to Jira Cloud with an Atlassian API token for the current desktop deployment. Store tokens in macOS Keychain or Windows Credential Manager. Jira remains the source of truth for permissions, status changes, worklogs, and issue data. Discover board-specific Jira fields at runtime. Consider Atlassian OAuth with a server-side secret if the app is distributed more broadly. [macOS settings](../../macos/Connection.swift) · [Windows settings](../../src/bin/windows/settings.rs)

## Interaction and performance decisions

- **Sprint workspace.** Default to the active sprint. Remember the selected sprint and assignee per Jira account and board, and restore a saved closed sprint when Jira still exposes it. Filter by assignee locally. Keep work logging, state changes, and story point edits in the sprint view.
- **Fast issue opening.** Request the issue fields and the first comment page in parallel, and fetch additional comment pages when needed. Render the text and properties as soon as they arrive. Resolve and load inline images in the background. In a read-only check on CUT-16384, the issue and all eight comments loaded in 0.22 seconds with field metadata already available. The earlier sequential image lookups alone took 3.40 seconds. [Shared client](../../src/lib.rs) · [Inline media handling](../../src/media.rs)
- **Bounded session cache.** Keep issue details, resolved media mappings, and previews in memory without a time limit. When the cache reaches its capacity, evict the least recently used entries to make room for new ones. The payload limit is 12 MiB. Use the latest sprint-row metadata to reflect edits while keeping cached descriptions and comments. **Refresh** clears the cache and reloads the selected issue. [Cache](../../src/cache.rs)
- **Fast state changes.** Prefetch transitions for the open sprint in background batches of up to four issues. Reuse each issue’s options for the session while its state is unchanged. Fetch fresh options for the affected issue after a transition. Preserve Jira’s issue-specific permissions and required transition fields. [Workflow cache](../../src/workflows.rs)
- **Readable issue details.** Put the description and its formatting first, followed by a compact property table, attachments, and comments grouped by author and timestamp. Show inline images directly in the content. Clicking one opens the full attachment in Quick Look on macOS or the default image viewer on Windows. Opened files are cached per Jira site in the system's temporary folder and deleted after one day, when another image is opened or the session ends. [Attachment cache](../../src/download.rs) Open web links, Jira mentions, and the live issue in the default browser. [macOS detail view](../../macos/JiraWindow.swift) · [Windows detail view](../../src/bin/windows/detail.rs)
- **Comment threads.** Jira threads comments one level deep, and only the comment resource reports a reply's `parentId`. Show each top-level comment followed by its replies, indented. **Add Comment** posts a top-level comment. **Reply** posts to the thread's top-level comment and starts with a mention of the answered author, as Jira does. For mentions, load the site's active Atlassian accounts once per session in the background. On the reference site that is 1,349 people in about 3.5 seconds. The comment editor inserts plain "@Name" text. On macOS, typing "@" opens a list of people that narrows as you type and changes the text only when you choose a name. AppKit's text completion is not used because it inserts the highlighted entry while you type. On Windows, an **@ Mention** button opens a filterable list. When posting, the shared client turns "@Name" into a mention for a chosen person or a uniquely named known person. Names shared by several people stay plain text. [People](../../src/people.rs) If Jira returns the reply without a parent, the app says so. A read-only check on the project's Jira site confirmed `parentId` on replies and that no reply has a reply as its parent. [Shared client](../../src/lib.rs)
- **Attachment downloads.** Stream files to disk. **Download All** places them in the operating system’s Downloads folder under the issue key, assigns distinct names to duplicates, and reports individual failures. [Downloads](../../src/download.rs)
- **Daily work total.** Show the signed-in user’s worklogs across visible Jira issues for the computer’s local day. Use Jira search to find candidate issues, then count worklog entries by author and start time. Update the total after a successful worklog, at midnight, and on **Refresh**. [Worklog totals](../../src/worklogs.rs)

## Alternatives considered

| Option | Assessment |
| --- | --- |
| Native AppKit and Win32 | Fits the resource-use priority and provides direct access to desktop controls and services. Requires two UI implementations around one Jira client. |
| Tauri with a lightweight TypeScript UI | Shares one UI and uses the system webview on each platform. Adds a webview rendering process. |
| Browser extension | Runs inside an existing browser. Couples deployment and the user’s workspace to the browser. |

## Consequences

Shared Jira behavior and fixture tests cover both platforms. Layout, accessibility, and desktop interactions need verification on each operating system. The app makes on-demand and background requests for user-visible work. Jira’s permissions, available API fields, and search index determine the data the client can retrieve.

The macOS UI has been smoke-tested and the Windows executable builds successfully. Windows runtime verification remains open.
