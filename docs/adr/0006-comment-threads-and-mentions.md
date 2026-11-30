# 0006. Show Jira comment threads and convert mentions in the shared client

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

Jira Cloud lets people reply to a comment, and shows the reply under it. Atlassian's REST documentation does not describe this. A read-only check on the project's Jira site on 2026-11-30 found:

- Replies carry a numeric `parentId`, but only in the comment resource (`/issue/{key}/comment`). The comments embedded in the issue resource omit it.
- Threads are one level deep: no reply had another reply as its parent.
- Most replies start with a mention of the person they answer.

Writing a mention requires the person's account ID. The site has 1,349 active people among 5,783 accounts; the rest are apps, service desk customers, and deactivated accounts.

## Decision

- **Reading.** Load comments from the comment resource, in parallel with the issue. Show each top-level comment followed by its replies, indented. A reply whose parent is missing is shown at the top level.
- **Replying.** **Reply** posts with `parentId` set to the thread's top-level comment, even when answering a reply, and starts the text with "@Name " for the answered author. If Jira returns the new comment without that parent, the app says the reply was added as a new comment.
- **Mentions.** Load the site's active Atlassian accounts once per session in the background. The editors insert plain "@Name" text. On macOS, typing "@" opens a list that narrows as you type and changes the text only when you choose a name. On Windows, an **@ Mention** button opens a filterable list. When posting, the shared client turns "@Name" into a Jira mention for a person the app supplied, such as the answered author, or for a uniquely named known person. It prefers the longest name.

## Alternatives considered

| Option | Why not chosen |
| --- | --- |
| Flat comments only | Replies would lose their context, and the app could not reply in a thread. |
| People assignable in the board's project | 420 people instead of 1,349. Misses people outside the project who take part in discussions. |
| AppKit text completion for mention suggestions | It inserts the highlighted name while you type, so typing on to narrow the list accepted the first entry. |
| Mention nodes kept in rich text by the UI | Needs an attributed-text model in both UIs. Plain "@Name" text converted in one place is simpler. |

## Consequences

- **Benefits:** threads read as in Jira. Mention logic exists once, for both platforms, and is covered by fixture tests.
- **Costs and risks:**
  - The behavior depends on an undocumented API field that Atlassian may change.
  - Display names shared by several people stay plain text unless the app supplied the person, as it does for a reply's author.
  - Loading people takes about 3.5 seconds per session. Until it finishes, mention suggestions are empty.
  - A reply starts with a mention even when answering one's own comment. The person can delete it before posting.

**Code:** [Comments](../../src/lib.rs) · [People and mention conversion](../../src/people.rs) · [macOS editor](../../macos/CommentEditor.swift) · [Windows picker](../../src/bin/windows/form.rs)
