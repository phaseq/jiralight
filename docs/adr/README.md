# Architecture decisions

This file summarizes the architecture decisions behind JiraLight. It replaces the individual ADRs 0001–0011, which are still in the git history. The code shows _what_ JiraLight does. This file records _why_, so a later change can weigh the original reasons.

JiraLight is a local Jira Cloud sprint client. A Rust executable runs a local server on `127.0.0.1:43753`, and the browser shows the sprint table and issue details. Windows and macOS run the same code.

## Overview

| # | Decision | Status |
| - | -------- | ------ |
| 1 | [Serve the interface as a local browser application](#1-local-browser-application) | Implemented; still marked Proposed in the original ADR 0010 |
| 2 | [Keep Jira access in one shared Rust client](#2-shared-rust-jira-client) | Accepted |
| 3 | [Authenticate with Atlassian API tokens in the system credential store](#3-authentication-and-credentials) | Accepted |
| 4 | [Keep dependencies minimal](#4-minimal-dependencies) | Accepted |
| 5 | [Cache in memory for the session and keep files for one day](#5-caching) | Accepted |
| 6 | [Load ahead in the background in small parallel batches](#6-background-loading-and-prefetching) | Accepted |
| 7 | [Show comment threads and convert mentions](#7-comment-threads-and-mentions) | Accepted |
| 8 | [Count the daily work total from worklog entries](#8-daily-work-total) | Accepted |
| 9 | [Offer the Changelog wherever a transition shows it](#9-changelog-field) | Accepted |
| 10 | [Search with Jira's text index; Rovo is a separate, explicit action](#10-search-and-ask-rovo) | Implemented; still marked Proposed in the original ADR 0011 |

## 1. Local browser application

**Context.** The first version had separate native interfaces: Win32 on Windows and AppKit on macOS. Each needed its own table, rich-text detail view, comment window, and inline images. Checking Markdown and line breaks before posting was hard in a separate window. Continuous text selection and links were platform-specific work.

**Decision.**

- Ship one Rust executable for Windows and macOS. It runs in the foreground, prints `http://127.0.0.1:43753/` once the listener is ready, and stops on Ctrl+C. The macOS app bundle is retired.
- Bind only to IPv4 loopback on the fixed port 43753. A stable address keeps bookmarks working. If binding fails, the error names the address and the program exits.
- Serve the HTML, CSS, and JavaScript from the executable. Use standard HTML tables, forms, and document elements. Keep assets local.
- Start the session when the page loads. No per-run link or token is needed. The protections are:
  - the loopback bind,
  - a check of the `Host` header,
  - a check of the `Origin` header on requests,
  - a CSRF token on writes,
  - a local session required for issue data and attachments.
- Escape all Jira-supplied content in HTML, and allow only validated link targets.
- Edit State and Points in the table. Log work with a button in each row. Add comments and replies in the issue details, with **Preview** showing the exact result Jira will receive.

**Consequences.**

- One frontend covers both platforms. Browser-native selection, links, and images replace the platform-specific controls.
- The terminal process must keep running while JiraLight is in use.
- Jira content is served only while the server runs, and only to the local browser.

**Open before this is marked Accepted** (from the original ADR): compare clean release builds, UI-only rebuilds, and cached issue-switch latency with the former desktop version. Measure memory with the browser open. Check that image caches are reused after a restart. Compare a comment preview with the saved comment on a Jira test issue.

**Code:** [`src/bin/web/server.rs`](../../src/bin/web/server.rs), [`src/bin/web/app.js`](../../src/bin/web/app.js), [`src/comment.rs`](../../src/comment.rs)

## 2. Shared Rust Jira client

**Decision.** All requests to Jira live in the shared Rust library: authentication, issue and field handling, workflows and transitions, worklog totals, attachments, comments, and caching. The UI only calls it.

- Jira stays the source of truth for permissions, status changes, worklogs, and issue data.
- Board-specific fields (such as Story Points and Changelog) are discovered at runtime, not hard-coded.
- The client runs in-process with the server and has no separate service.

**Consequences.** Jira behavior is implemented and tested once, with fixture tests (`mock_client` in `src/tests.rs`) that need no network or Jira account.

**Code:** [`src/lib.rs`](../../src/lib.rs) and its modules in [`src/`](../../src/)

*Replaces:* the original decision to use native desktop interfaces (ADR 0001). The shared client part of that decision still holds. The native UI part is replaced by decision 1.

## 3. Authentication and credentials

**Context.** JiraLight is used by a small team with accounts on one Jira Cloud site. It acts as the signed-in person, with that person's permissions. A desktop app cannot keep a secret, because anything shipped with it can be extracted.

**Decision.**

- Connect directly to Jira Cloud with the person's Atlassian email and an API token, using HTTP Basic authentication over HTTPS.
- Store the token in **Windows Credential Manager** or **macOS Keychain**. Store the other settings in the settings file.
- Accept only HTTPS addresses on `*.atlassian.net`, without a port or embedded credentials. For scoped API tokens, send requests through Atlassian's API gateway with the site's Cloud ID.
- Do not follow redirects, so the authorization header never reaches another host.
- The Rovo token is a second, separate token in the same store (see decision 10).

**Alternatives rejected.** OAuth 2.0 needs a registered app and a client secret held on a server. That would be worth it only for broader distribution. A token in a plain file is readable by any process running as the user.

**Consequences.** No server to run. Jira enforces each person's permissions, and tokens can be revoked in the Atlassian account settings. Each person creates and pastes a token, and tokens expire and must be replaced by hand. Basic authentication relies on HTTPS for confidentiality.

**Code:** [`src/bin/web/settings.rs`](../../src/bin/web/settings.rs) (Credential Manager and Keychain), [`src/lib.rs`](../../src/lib.rs)

## 4. Minimal dependencies

**Context.** Every crate adds build time and code that runs with the user's Jira credentials and was not reviewed by the project. The goal is a short build and a small supply chain without losing features or speed.

**Decision.**

- Before adding a crate, check whether the standard library or an existing dependency covers the need. Inspect what it pulls in with `cargo tree`.
- JSON is built and read by hand instead of with serde derive macros, which avoids the `syn` toolchain.
- Keep the time zone handling to the system time zone features of `jiff`.

**Current direct dependencies** (from [`Cargo.toml`](../../Cargo.toml)):

- Shared: `ureq` (HTTPS with rustls and gzip), `serde_json`, `base64`, `jiff`, `pulldown-cmark` (Markdown to Jira format), `tiny_http` (local server), `getrandom`.
- Windows only: `windows-sys` (Credential Manager).
- macOS only: `security-framework` (Keychain).

**Gap.** `pulldown-cmark`, `tiny_http`, and `getrandom` were added after the original decision, and no record explains them. Add a note here if a dependency is added in future.

**Consequences.** Fewer packages and a shorter build. The cost is hand-written JSON conversion. Windows cross-builds still need a C compiler for rustls, and on Windows `jiff` bundles the time zone database.

## 5. Caching

**Context.** People revisit the same issues many times during a sprint and expect instant results. Jira has no change notifications, so cached data can become stale.

**Decision.**

- **Memory, for the session:** issue details and image mappings. Limits: 256 entries, 12 MiB total, 3 MiB per entry. The least recently used entries are evicted first. There is no time limit.
- **Edits update the cache:** after a state, points, or assignee change, the sprint row's new values are combined with the cached details. Posting a comment removes that issue from the cache.
- **Refresh clears everything.** Requests that started before Refresh cannot write into the new cache.
- Workflow transitions are kept per issue and state for the session. People to mention are loaded once per session.
- **Disk, for one day:** attachments opened in a viewer and image previews are stored per Jira site in the system temp folder. They are reused for one day. Old files are deleted when another attachment is opened and when the session ends. Refresh does not clear them, since attachments never change.
- **Browser:** previews are sent with `Cache-Control: private, max-age=3600` and an `ETag`. Pages with Jira data and responses to writes are not cached.

**Alternatives rejected.** Per-entry time limits made issues expire just as people returned to them, while in-app edits are already reflected. A persistent issue cache on disk would keep Jira content between sessions and needs a way to detect changes.

**Consequences.** Revisiting an issue is instant, and memory use is bounded. A comment or change made by someone else appears only after **Refresh** or after the entry is evicted. Files in the temp folder stay readable by other processes for up to a day.

**Code:** [`src/cache.rs`](../../src/cache.rs), [`src/download.rs`](../../src/download.rs), [`src/bin/web/server.rs`](../../src/bin/web/server.rs)

## 6. Background loading and prefetching

**Context.** Some data takes several requests to collect. A state change needs the issue's transitions and required fields, and an image needs a lookup from Jira's media ID to an attachment. Jira rate-limits clients that send too many requests at once.

**Decision.**

- **Text first.** Load the issue fields and the first page of comments in parallel, and show them as soon as they arrive. Inline images load afterwards, in the background.
- **Prefetch transitions.** When a sprint opens, fetch the transitions of its issues in batches of four. The selected issue goes to the front of the queue. Reuse a result until the issue's status changes.
- **Prefetch sprint details.** When a sprint loads, start one search for the details of all its issues. Cache issues without comments at once. Then load the reply threads of all other issues with one bulk comment request, which includes `parentId` (see decision 7). Issues whose embedded comment page is partial load their comments directly, at most four at a time. Board fields are looked up while the sprint list loads. The search is skipped after an edit when every issue is already cached.
- **Limit parallelism.** At most four Jira requests run at once for the same task.
- **Never block on the background.** If the user acts on something not yet loaded, such as **Change State**, only that item is awaited, and the UI shows that it is preparing.
- **Images load only when an issue opens**, because prefetching them would download images the user may never view.
- **Stale results do not overwrite** what is on screen.

**Consequences.** Issues are usually openable at once, and a state change rarely waits. The cost is extra requests for issues the user may never open, and one search plus one comment request on every sprint load and Refresh. The first opening of an image still waits for Jira.

**Code:** [`src/workflows.rs`](../../src/workflows.rs), [`src/prefetch.rs`](../../src/prefetch.rs), [`src/media.rs`](../../src/media.rs)

## 7. Comment threads and mentions

**Context.** Jira lets people reply to a comment and shows the reply under it. Atlassian's REST documentation does not describe this. Observed behavior:

- Replies carry a numeric `parentId`, but only in the comment resource (`/issue/{key}/comment`). Comments embedded in the issue resource omit it.
- Threads are one level deep.
- Most replies start with a mention of the person they answer.

Writing a mention requires the person's account ID. The site has many accounts that are not people, such as apps, service desk customers, and deactivated accounts.

**Decision.**

- **Reading.** Load comments from the comment resource. Show each top-level comment followed by its replies, indented. A reply whose parent is missing is shown at the top level.
- **Replying.** A reply is posted with `parentId` set to the thread's top-level comment, even when answering a reply. Its text starts with "@Name " for the answered author. If Jira returns the new comment without that parent, the app says the reply was added as a new comment.
- **Mentions.** Load the site's active Atlassian accounts once per session, in the background. Typing "@" in the composer opens a list that narrows as you type, and it inserts plain "@Name" text. When posting, the shared client turns "@Name" into a Jira mention for a person the app supplied (such as the answered author) or for a uniquely named known person. The longest matching name wins.
- Ambiguous display names stay plain text unless the app supplied the person.

**Alternatives rejected.** Flat comments lose context. Limiting people to the board's project misses people who take part in discussions from outside it. Mention nodes in rich text need an attributed-text model in the UI.

**Consequences.** Threads read as they do in Jira, and mention logic exists in one place with fixture tests. Risks:

- The behavior depends on an undocumented field that Atlassian may change.
- Loading accounts takes about 3.5 seconds per session. Until then, suggestions are empty.
- A reply starts with a mention even when answering one's own comment. The person can delete it before posting.

**Code:** [`src/comment.rs`](../../src/comment.rs), [`src/people.rs`](../../src/people.rs), [`src/lib.rs`](../../src/lib.rs)

## 8. Daily work total

**Context.** **Today** shows how much work the signed-in person logged on the computer's current local day, across all issues they can see, not only the open sprint. Jira has no endpoint for this. Its date filter on worklogs uses Jira's configured time zone, not the computer's, so totals near midnight can be wrong. The search index can also lag behind a new worklog.

**Decision.**

- Find candidates with a wide search: issues with the person's worklogs from the day before to the day after the local day, in UTC. If the site rejects `worklogAuthor = currentUser()`, search by date alone.
- Count exactly: read each candidate's worklogs, at most four issues at a time, and sum the person's entries whose start falls between local midnight and the next midnight.
- Cover the index lag: also count issues where JiraLight posted a worklog in the last 15 minutes.
- Recalculate after a successful worklog, at local midnight, when the time zone changes, and on **Refresh**.

**Alternatives rejected.** Using the search's date filter as the answer gives wrong totals near midnight. Counting only the open sprint misses support and other non-sprint work.

**Consequences.** The total matches the person's own day, and new worklogs appear at once. A person who logs work on many issues causes more requests. Worklogs added outside JiraLight appear once Jira's search index includes them.

**Code:** [`src/worklogs.rs`](../../src/worklogs.rs)

## 9. Changelog field

**Context.** The project's workflow keeps a customer-facing entry in a multi-line **Changelog** field. Moving an issue from WIP to QA-Todo fails when it is empty. Jira's transition list shows the field but marks it optional, so the failure appears only after the transition is posted. Reading the validators needs administrator rights.

**Decision.**

- Find the field by its name, Changelog, like the other board fields.
- Show it as a row in the details table with an **Edit** action, which saves through a field update.
- When a transition's screen includes the Changelog, show it pre-filled in the transition dialog. Send it with the transition only if it was changed. An unknown value counts as empty, so a field that was never loaded is not cleared.
- Edit as plain text, one line per paragraph. If the stored value has formatting that plain text cannot keep, warn before saving.

**Alternatives rejected.** Reading the validators needs admin rights. Offering the field only after a failed transition means every first attempt fails. Limiting it to QA-Todo ties the app to one workflow's state names. Rich-text editing is a large addition, and recent Changelogs use no formatting.

**Consequences.** The WIP to QA-Todo step works in one dialog. The cost is that transitions whose screen shows every field also offer the Changelog. Formatting is lost when a Changelog is edited in JiraLight, after a warning.

**Code:** [`src/lib.rs`](../../src/lib.rs), [`src/bin/web/app.js`](../../src/bin/web/app.js)

## 10. Search and Ask Rovo

**Context.** JiraLight shows only one sprint. People also need to open issues they know by number and find issues by words. These can be in any sprint, the backlog, or another project. Sometimes people remember what an issue was about but not its words, and Atlassian's AI, Rovo, can search by meaning.

Facts that shape the decision:

- Jira's text search matches whole words. `*` at the end of a word matches its beginning. Words without an operator are combined with OR.
- The `text` field covers the summary, description, environment, comments, and text custom fields such as Changelog.
- The search index lags behind edits. An issue-search request can name up to 50 issues.
- No public API sends a prompt to Rovo Chat. The Atlassian MCP server offers a beta tool named `search` for semantic search. It accepts an API token only if an organization admin allows it.
- A Rovo search can use up to 10 credits. Credits are shared across the organization.

**Decision: search.**

- **One field for both tasks.** An issue key, an issue address on the connected site, or a number opens that issue. A number refers to the board's project. Anything else is a text search. If no such issue exists, the text is searched instead, because words like "UTF-8" look like keys. Opening by key uses the issue resource, so the result is current.
- **Text search** covers the `text` field of every issue the user can see, not only the board's project. Every word is required. A plain word matches as typed and as the beginning of a longer word. Text in quotation marks, and words with punctuation, match as a phrase.
- **Project filter.** A `project:KEY` term outside quotation marks limits the search to that project. Several terms match any of those projects. A project term alone lists the project's most recently updated issues. A search with a project term never opens an issue by key.
- The query is built in the Rust client, and everything the user types is quoted, so input cannot change the query.
- Show up to 100 matches, most recently updated first, and say when there are more. Pages are not loaded.
- Matches appear in the sprint table with the same row actions. **Back to sprint** restores the sprint and its assignee filter.
- After an edit, repeat the text search and name the edited issues, so the table shows their new values.

**Decision: Ask Rovo.**

- An **Ask Rovo** button beside the search field sends the typed text to the MCP server's `search` tool. It runs only when the user clicks it. Never while typing, never as a fallback for a search without matches, and never retried automatically, because each use costs credits.
- Use Rovo only to find issues. Take the keys and IDs of the connected site from its answer, load those issues from Jira in one bulk request, and show them in Rovo's order. Ignore results from Confluence, other apps, and other sites.
- After an edit and on **Refresh**, reload known results from Jira instead of asking Rovo again.
- Read the tool's input schema from the server before each search. If it requires an input JiraLight does not know, report that and do not search.
- Call `https://mcp.atlassian.com/v2/mcp` from the Rust client. Send the authorization header only to that host.
- Needs its own API token with the scope `search:rovo:agent-interface`, stored with the Jira token. The button is hidden without that token.

**Alternatives rejected.** Filtering the loaded sprint is instant but cannot find issues outside it. Searching only summary, description, and comments misses fields such as Changelog. Letting users type JQL is powerful, but most searches are a few words. Using Rovo for every search costs credits each time and does not guarantee an exact word is found. Having another language model write JQL needs a second account and sends issue text to another company.

**Consequences.** Any issue the user can see is reachable with the same actions as in the sprint. Text search needs no new dependency, token, or cost. Its limits:

- It cannot match the middle or end of a word: "path" does not find "toolpath".
- Common words can give more than 100 matches, so the user has to narrow them.
- Editing points can fail for issues in projects that use a different points field.
- Opening a match waits for Jira, because its details are not loaded ahead.

Rovo's risks: the tool is in beta and may change. Its token expires. Credit use is shared, so one person's searches reduce what others have left.

**Open before this is marked Accepted** (from the original ADR): try Rovo on the team's own issues. Confirm that its answers identify issues reliably, since its format is not fully documented, and that it finds issues text search misses. An organization admin must allow API tokens for the MCP server and accept the credit use.

**Code:** [`src/search.rs`](../../src/search.rs), [`src/rovo.rs`](../../src/rovo.rs), [`src/bin/web/app.js`](../../src/bin/web/app.js)

## Changing these decisions

Record a change here, in the section it affects, and say what replaced what and why. The git history keeps the earlier wording. If a decision is dropped, remove its section and note the removal in the commit message.
