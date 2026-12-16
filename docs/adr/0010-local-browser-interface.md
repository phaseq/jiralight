# 0010. Serve JiraLight as a local browser application

- **Status:** Proposed
- **Date:** 2026-12-16
- **Replaces when accepted:** The Win32 and AppKit interfaces in [ADR 0001](0001-native-desktop-jira-client.md). The shared Rust Jira client remains the backend.

## Context

Editing State and Points, logging work, and adding a comment currently start outside the sprint table. The separate comment window makes it hard to check Markdown and line breaks before posting. The desktop detail views require platform-specific work to support continuous text selection, links, and inline images.

Brave is typically already open in the intended workflow, and Jira itself is also used in a browser. One HTML interface gives the Windows and macOS versions the same table, rich-text document, and composer. JiraLight still needs short builds, low incremental memory use, and fast issue switching.

## Decision

### Launch from the command line

- Ship a Rust command-line executable on Windows and macOS. Run the server in the foreground and print a URL at `http://127.0.0.1:43753/` with a per-run sign-in fragment after the listener is ready. Remove the fragment in the browser after using it to establish the local session. The user opens the printed URL in their browser. Ctrl+C shuts down the server.
- Bind exclusively to IPv4 loopback on fixed TCP port **43753**. This high port is below the default Windows dynamic port range and was unused on the development machine when chosen. If binding fails, report the address in the error and exit. A stable scheme, host, and port let bookmarks and image cache entries work across runs. [Microsoft dynamic port range](https://learn.microsoft.com/en-us/troubleshoot/windows-server/networking/default-dynamic-port-range-tcpip-chang)
- Replace the Win32 desktop UI and the macOS AppKit app with the shared browser UI. Distribute the macOS version as a CLI executable and retire the application bundle. Reuse the Rust client for authentication, Jira requests, worklogs, workflows, and caching. Keep Jira tokens in the system credential store as described in [ADR 0002](0002-api-token-authentication.md).
- Serve HTML, CSS, and a small amount of JavaScript from the Rust executable. Use standard HTML tables, forms, and document elements. Build and package the UI with Cargo and keep assets local.
- Validate the expected loopback host, require a local session for issue data and attachments, and protect writes with origin validation and a CSRF token. Escape Jira-supplied content in HTML and allow only validated link targets. [Browser same-origin policy](https://developer.mozilla.org/en-US/docs/Web/Security/Defenses/Same-origin_policy)

### Edit issues in the table

- Activate **State** to choose an available transition, with inline input for any required fields, including Changelog when offered. Edit **Points** in its cell, with Enter to save and Escape to cancel.
- Keep the available transitions of every sprint issue in the page. Load them in the background in batches of four, following [ADR 0005](0005-background-loading.md), so the State form opens complete. Reuse an entry until the issue's status changes.
- Put a **Log work** button in each row and open the worklog form in place. Keep **Add comment** in the issue details, with **Reply** beside each comment. Both use the same composer, with the reply target filled in for a reply.
- Support keyboard and pointer activation independently of row selection. Bind each write to the issue key, preserve input on failure and during background table updates, and refresh the affected issue and board values after success.
- Render issue details as one selectable HTML document with headings, descriptions, metadata, attachments, and comment threads. Use ordinary browser links for Jira and attachment navigation. Show an embedded image as a preview and any other embedded file as a link to its attachment, inside the sentence where Jira places it there. Preserve the detail scroll position on a same-issue refresh.

### Preview the comment Jira will receive

- Offer **Write** and **Preview** in the issue details. Preserve drafts by issue and reply target across issue switches and failed posts. Retain mentions and thread behavior from [ADR 0006](0006-comment-threads-and-mentions.md).
- Convert Markdown into Atlassian Document Format (ADF) in Rust. Render the prepared ADF with the same HTML renderer as posted comments and submit that exact revision. Reuse the shared conversion from the Windows prototype. Support paragraphs, headings, lists, quotes, links, inline formatting, and code. Display unsupported constructs as readable text. [Jira Cloud comment API](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-comments/)
- Normalize CRLF, LF, and lone CR. Map a single newline within a paragraph to one ADF `hardBreak` and use a blank line to separate paragraphs. Preserve newlines and blank lines inside fenced code. [ADF hardBreak](https://developer.atlassian.com/cloud/jira/platform/apis/document/nodes/hardBreak/)

### Cache image previews in the browser

- Serve protected previews from the same origin. Use stable image URLs scoped to the Jira site and account, with an attachment or media identifier and a variant or version identifier. Keep Jira credentials and session secrets out of those URLs.
- Use private browser cache entries with bounded freshness and an `ETag`. Authorize requests before serving a preview or returning a conditional response. The Rust client fetches the image from Jira on a miss. Start with the browser as the persistent preview cache. Revisit the disk preview cache from [ADR 0009](0009-prefetch-sprint-details.md) if measurements show a benefit.
- Keep issue and comment response caching in the Rust client. Treat pages containing Jira data and mutation responses as non-cacheable in the browser.

## Alternatives considered

| Option | Trade-off |
| --- | --- |
| Native rich-text controls | The Windows Rich Edit prototype exercises selection, links, and inline images. Shipping this approach would still require separate Windows and macOS implementations for table interactions, rendering, and preview. |
| Embedded webview | Shares HTML rendering but retains a desktop shell and a separate browser runtime for JiraLight. Jira would still open in the user's browser. [WebView2 process model](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-model) |
| Remote web app | Simplifies launching but requires hosting and a remote authentication path for the user's Jira data. |

## Consequences

- One frontend covers both platforms. A single Rust executable serves it and retains the existing Jira integration. Browser-native selection, links, and image rendering replace platform-specific detail controls.
- The terminal process must be running while the tab is in use. Attachment opening follows the browser's normal behavior.
- Before accepting the ADR, compare clean release builds, UI-only rebuilds, and cached issue-switch latency with the desktop baseline. Measure the server plus the additional browser memory with Brave already running. Verify image cache reuse after restarting JiraLight on the fixed port and compare the comment preview with the saved comment on a Jira test issue. A browser tab can have its own renderer process. [Chromium process architecture](https://www.chromium.org/developers/design-documents/multi-process-architecture/)

**Shared code:** [Jira commands](../../src/lib.rs) · [Markdown conversion](../../src/comment.rs) · [ADF rendering model](../../src/media.rs)
