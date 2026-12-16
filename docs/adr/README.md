# Architecture decision records

An architecture decision record (ADR) is a short document about one significant decision: the situation that called for it, what was decided, the options that were turned down, and what follows from it. The code shows _what_ JiraLight does. ADRs keep _why_, so a later change can weigh the original reasons instead of rediscovering them.

## Decisions

| ADR                                          | Decision                                                              | Status   |
| -------------------------------------------- | --------------------------------------------------------------------- | -------- |
| [0001](0001-native-desktop-jira-client.md)   | Native desktop interfaces with a shared Rust Jira client              | Accepted |
| [0002](0002-api-token-authentication.md)     | Authenticate with Atlassian API tokens in the system credential store | Accepted |
| [0003](0003-minimal-dependencies.md)         | Keep the shared client's dependencies minimal                         | Accepted |
| [0004](0004-caching.md)                      | Cache in memory for the session and keep viewer files for one day     | Partially superseded by [0009](0009-prefetch-sprint-details.md) |
| [0005](0005-background-loading.md)           | Load ahead in the background in small parallel batches                | Accepted |
| [0006](0006-comment-threads-and-mentions.md) | Show Jira comment threads and convert mentions in the shared client   | Accepted |
| [0007](0007-daily-work-total.md)             | Count the daily work total from worklog entries                       | Accepted |
| [0008](0008-changelog-field.md)              | Offer the Changelog wherever a transition shows it                    | Accepted |
| [0009](0009-prefetch-sprint-details.md)      | Prefetch the sprint's details and keep image previews on disk         | Accepted |
| [0010](0010-local-browser-interface.md)     | Serve JiraLight as a local browser application | Proposed |
| [0011](0011-search-and-open-issues.md)       | Search with Jira's text index and keep Rovo a separate, explicit action | Proposed |

## When to write an ADR

Write one when a decision is hard to reverse, affects several parts of the code, or chooses between options a reasonable person could argue for. Examples: a new dependency, a storage or caching policy, an API integration with an undocumented behavior, or a platform requirement. Everyday design choices, such as the order of fields in the details view, belong in the code and the [README](../../README.md).

## How to write one

1. Copy [the template](template.md) to the next number, such as `0008-short-title.md`, and set the status to **Proposed**.
2. Describe the forces in Context: requirements, constraints, and measurements. A reader should understand the problem without knowing the code.
3. State the decision in active voice: "Use…", "Keep…".
4. List the alternatives you considered with the reason each lost. This is the part that is hardest to recover later.
5. Write the consequences, including the negative ones and any risks that remain open.
6. Submit the ADR with the change that implements it, or before the change for a larger decision. Set the status to **Accepted** when it is agreed.

## How ADRs change

An accepted ADR is a record of what was decided at the time, so its content stays as it was. You may fix typos and broken links, and update the status line.

When a decision changes, write a new ADR. Set the old one's status to **Superseded by [NNNN](…)** and link back from the new one. Both stay in this folder, so the history of the decision remains readable. A decision that is dropped without a replacement becomes **Deprecated**.

Keep to-do items, test results that will change, and verification status out of ADRs. Track them in Jira instead.

## History of this folder

Until 2026-11-30 a single ADR 0001 collected all decisions and was edited as the app changed. On that day it was split into ADRs 0001–0007, one decision each. As a one-time exception to the rule above, 0001 was rewritten in place rather than superseded. ADRs that carry a **Recorded** note were written after the decision was implemented. Their rationale was reconstructed from the code and the project history, and the note asks for review.
