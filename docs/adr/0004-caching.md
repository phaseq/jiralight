# 0004. Cache in memory for the session and keep viewer files for one day

- **Status:** Accepted. Partially superseded by [0009](0009-prefetch-sprint-details.md) for image previews and cache size.
- **Date:** 2026-11-30

## Context

People revisit the same issues many times during a sprint, and they expect revisits to be instant. Memory use should stay low. Jira data can change at any time, but the app has no notifications from Jira, so cached data can be out of date.

The first version of this decision gave issue details a two-minute lifetime and image previews a five-minute lifetime. The commit "improve layout and cache invalidation" removed those time limits in favor of the policy below. The reason is that issues expired just as people returned to them, while the edits people make in JiraLight already update the cache.

## Decision

- **Issue details, image mappings, and previews** stay in one in-memory cache for the session with no time limit. The cache holds at most 64 entries and 12 MiB, and no single entry over 3 MiB. When it is full, the least recently used entries make room.
- **Edits update what is shown.** After a state, story point, or assignee change, the sprint row's fresh values are combined with the cached description and comments. Posting a comment drops that issue from the cache.
- **Refresh clears everything.** Requests that were running when Refresh started cannot write their results into the new cache.
- **Workflow transitions** are kept per issue and state for the session, as described in [ADR 0005](0005-background-loading.md). **People to mention** are loaded once per session ([ADR 0006](0006-comment-threads-and-mentions.md)).
- **Attachments opened in Quick Look or the default viewer** are saved per Jira site in the system's temporary folder and reused for one day. Older files are deleted when another attachment is opened and when the session ends.

## Alternatives considered

| Option                                    | Why not chosen                                                                                                                                     |
| ----------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| Time limits per entry (the first version) | Issues expired just as people returned to them, while edits made in the app are already reflected without one.                                     |
| A persistent cache on disk for issue data | Faster first opening after a restart, but keeps Jira content on disk between sessions and needs a way to notice changes.                           |
| Delete viewer files when the app quits    | Opening the same image again in a later session would download it again. A one-day lifetime keeps files briefly without keeping them indefinitely. |

## Consequences

- **Benefits:** revisiting an issue is instant, and memory use is bounded.
- **Costs:** a comment or change made by someone else appears only after **Refresh** or after the entry is evicted. Attachments opened in a viewer stay on disk for up to a day, readable by the user's other processes.

**Code:** [Cache](../../src/cache.rs) · [Detail and edit handling](../../src/lib.rs) · [Viewer files](../../src/download.rs)
