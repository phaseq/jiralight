# 0005. Load ahead in the background in small parallel batches

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

The agreed priority is fast repeated actions. Some Jira data takes several requests to collect. For example, a state change needs that issue's allowed transitions and their required fields, and an inline image needs a lookup that maps Jira's media ID to an attachment. Jira Cloud rate-limits clients that send too many requests at once.

## Decision

- **Show text first.** Load the issue fields and the first page of comments in parallel, and show them as soon as they arrive. Inline images resolve and load afterwards, in the background.
- **Prefetch transitions.** When a sprint opens, fetch the transitions of its issues in the background, four issues per batch. The selected issue moves to the front of the queue. Reuse the result while the issue's state is unchanged, and fetch it again after a transition.
- **Keep parallel work small.** Run at most four Jira requests at a time for the same task, such as transition batches, image lookups, and worklog counts.
- **Never block on the background.** If the user asks for something that is not loaded yet, such as **Change State**, the app waits for that one item and shows that it is preparing.

## Alternatives considered

| Option                               | Why not chosen                                                                                                                                   |
| ------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| Load on demand only                  | Simple, but every first state change and every image waits for extra round trips. Sequential image lookups alone took 3.40 seconds on CUT-16384. |
| Fetch everything at full parallelism | Faster on paper, but more likely to trigger Jira's rate limits for the whole session.                                                            |

## Consequences

- **Benefits:** in a read-only check on CUT-16384, the issue and all its comments loaded in 0.22 seconds once the field metadata was loaded. State changes usually open without waiting.
- **Costs:** the app sends requests for issues the user may never open. Background work needs tickets or cancellation, so results that arrive late do not overwrite what is shown.

**Code:** [Workflow cache](../../src/workflows.rs) · [Issue details](../../src/lib.rs) · [Inline images](../../src/media.rs)
