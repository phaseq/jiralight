# 0007. Count the daily work total from worklog entries

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

**Today** shows how much work the signed-in person has logged on the computer's current local day, across all issues they can see, not only the open sprint. Jira has no endpoint for "my total today". Its search language filters worklogs by calendar date in Jira's configured time zone, not by the computer's local day. The search index can also lag behind a worklog that was just posted.

## Decision

- **Find candidates with a wide search.** Search for issues with the person's worklogs from the day before to the day after the local day, in UTC. If the site rejects `worklogAuthor = currentUser()`, search by date alone.
- **Count exactly.** For each candidate, read its worklog entries, at most four issues at a time, and sum the person's entries whose start time falls in the local day, from local midnight to the next.
- **Cover the index lag.** Also count issues where JiraLight posted a worklog in the last 15 minutes.
- **Keep it current.** Recalculate after a successful worklog, at local midnight, when the time zone changes, and on **Refresh**.

## Alternatives considered

| Option                                     | Why not chosen                                                                                                          |
| ------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------- |
| Use the search's date filter as the answer | Uses whole calendar dates in Jira's time zone, so totals are wrong near midnight when that differs from the computer's. |
| Count only the open sprint's issues        | Misses work logged on support or other non-sprint issues.                                                               |

## Consequences

- **Benefits:** the total matches the person's own day, and new worklogs appear immediately.
- **Costs:** one request per candidate issue, plus pages. A person who logs on many issues causes more requests. Worklogs added outside JiraLight appear only once Jira's search index includes them.

**Code:** [Worklog totals](../../src/worklogs.rs)
