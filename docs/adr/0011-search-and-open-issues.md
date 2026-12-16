# 0011. Search with Jira's text index and keep Rovo a separate, explicit action

- **Status:** Proposed
- **Date:** 2026-12-16

## Context

JiraLight shows only the issues of one sprint. People also need to open an issue whose number they know, and to find issues by words in the name, description, or comments. These issues can be in any sprint, the backlog, or another project. Once found, they need the same actions as sprint issues: change the state or points, log work, and comment.

Sometimes people remember what an issue was about but not its words. Atlassian's AI, Rovo, can search by meaning.

These facts about Jira shape the decision:

- Jira's text search matches words, not parts of words. `*` at the end of a word matches its beginning. Without a wildcard, Jira also finds other forms of the word. Words without an operator between them are combined with OR. [Text search syntax](https://support.atlassian.com/jira-software-cloud/docs/search-for-work-items-using-the-text-field/)
- The `text` field covers the summary, description, environment, comments, and text custom fields such as Changelog. [JQL fields](https://support.atlassian.com/jira-software-cloud/docs/advanced-search-reference-jql-fields/)
- The search index lags behind edits. A request can name up to 50 issues whose current values it needs. [Issue search API](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-search/)
- No public API for sending a prompt to Rovo Chat was found. The Atlassian MCP server offers a tool named `search`, in beta, for semantic search across Jira, Confluence, and connected apps. It accepts an API token only if an organization admin allows it. [Supported tools](https://developer.atlassian.com/cloud/rovo-mcp/guides/supported-tools/) · [API token setup](https://developer.atlassian.com/cloud/rovo-mcp/guides/configuring-authentication-via-api-token/)
- One such search can use up to 10 Rovo credits. Jira Standard includes 25 credits per user per month and Premium 70, shared across the organization. Beyond that, each credit costs $0.01 unless an admin turns off pay-as-you-go. [Rovo credits](https://support.atlassian.com/rovo/docs/rovo-usage-limits/)

## Decision

### Search and open issues

- **Use one search field for both tasks.** An issue key, an issue's address on the connected site, or a number opens that issue. A number refers to the board's project. Everything else searches for text. If no such issue exists, search for the text instead, because words like "UTF-8" look like keys.
- **Open by key through the issue resource,** not a search, so the result is current.
- **Search the `text` field of every issue the user can see,** not only the board's project. Require every word. Match each plain word both as typed and as the beginning of a longer word. Match text in quotation marks, and words with punctuation, as a phrase.
- **Limit the search to a project with a `project:KEY` term,** such as `project:CUT`, anywhere outside quotation marks. Several terms match any of those projects, and the term alone lists the project's most recently updated issues. A search with a project term never opens an issue by key.
- **Build the query in the Rust client** and quote everything the user types, so that it cannot change the query.
- **Show matches in the sprint table,** with the same row actions. **Back to sprint** restores the sprint and its assignee filter.
- **Show up to 100 matches, most recently updated first,** and say when there are more. Do not load further pages.
- **Load details and states of matches on use.** [ADR 0009](0009-prefetch-sprint-details.md) and [ADR 0010](0010-local-browser-interface.md) load them ahead only for the sprint.
- **After an edit, repeat the text search** and name the edited issues in the request, so that the table shows their new values.

### Ask Rovo

- **Offer an Ask Rovo button beside Search** for questions in the user's own words. It sends the typed text to the MCP server's `search` tool. Run it only when the user selects it, never while typing or as a fallback for a search without matches, because each use can cost credits. Do not repeat a failed request automatically.
- **Use Rovo only to find issues.** Take the issue keys and IDs of the connected site from its answer, load those issues from Jira with one bulk request, and show them in the same table in Rovo's order. Ignore results from Confluence, other apps, and other sites.
- **Reload known results from Jira.** After an edit and on **Refresh**, load the same issues again instead of asking Rovo again.
- **Read the tool's inputs from the server** before each search. If it requires an input that JiraLight does not know, report that and do not search.
- **Call the MCP server from the Rust client** with the existing HTTP and JSON crates. Send this token's authorization header only to `https://mcp.atlassian.com`.
- **Keep it off until it is set up.** It needs its own API token with the scope `search:rovo:agent-interface`, stored in the system credential store like the Jira token ([ADR 0002](0002-api-token-authentication.md)). Hide the button without that token.
- **Before accepting this ADR,** try Rovo on the team's own issues. Confirm that its answer identifies issues reliably, because its format is not documented in detail, and that it finds issues that text search misses. An organization admin has to allow API tokens for the MCP server and accept the credit use.

## Alternatives considered

| Option | Why not chosen |
| --- | --- |
| Separate fields for number and text | Takes more room and makes the user choose first, although the two inputs are easy to tell apart. |
| Filter the loaded sprint in the browser | Instant and matches parts of words, but cannot find issues outside the sprint. |
| Search only summary, description, and comments | Matches the request literally, but misses the environment and custom fields such as Changelog. |
| Let the user type JQL | Powerful, but Jira already offers it, and most searches here are a few words. |
| Show matches in a separate list or dialog | Keeps the sprint visible, but needs a second table with the same editing features. |
| Use Rovo for every search | Slower to set up, costs credits each time, and gives no guarantee that an exact word is found. |
| Have Rovo or another language model write JQL | The MCP server has no tool for it. Another model needs its own account and sends issue-related text to another company. |
| Link to Rovo in the browser | No setup in JiraLight, but the results do not reach its table, and no documented address with a prefilled question was found. |

## Consequences

- **Benefits:** any issue the user can see is reachable from JiraLight, with the same actions as in the sprint. Text search needs no new dependency, token, or cost.
- **Costs:** text search cannot find the middle or end of a word, so "path" does not find "toolpath". Common words can give more than 100 matches, and the user has to narrow them. Editing points can fail for issues in projects that use a different points field. Opening a match waits for Jira, because its details are not loaded ahead.
- **Open risks for Rovo:** the tool is in beta and can change. It needs a second token that expires. Credit use is shared, so one person's searches reduce what others have left.

**Code:** [Search](../../src/search.rs) · [Rovo](../../src/rovo.rs) · [Table rows](../../src/lib.rs) · [Page](../../src/bin/web/app.js)
