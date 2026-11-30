# 0008. Offer the Changelog wherever a transition shows it

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

The project's Jira workflow keeps a customer-facing changelog entry in the **Changelog** field, a multi-line text field. Moving an issue from WIP to QA-Todo can fail when the Changelog is empty. Jira's transition list shows the field on the QA-Todo and Done screens but marks it optional. So the check is a workflow validator, which the REST API reports only as an error after the transition is posted. Reading the validators directly needs Jira administrator permissions.

A read-only check on 2026-11-30 found the Changelog empty on 11 of 13 WIP issues in the active sprint. Of 100 recent changelogs, 99 were a single plain paragraph, without lists, links, or text formatting.

## Decision

- Discover the field by its name, Changelog, like the other board fields. Show it as a row in the Details table with an **Edit** action, and save it with a field update.
- When a transition's screen includes the Changelog, show it pre-filled in the transition dialog and send it with the transition if it was changed. An unknown value counts as empty, so a field that was never loaded is not cleared.
- Edit the Changelog as plain text, one line per paragraph. If the stored value has formatting that plain text cannot keep, say so before saving.

## Alternatives considered

| Option                                         | Why not chosen                                                                                                     |
| ---------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| Read the workflow's validators                 | Needs Jira administrator permissions that regular users lack.                                                      |
| Offer the field only after a failed transition | Every first attempt fails, and the error text is not a stable way to detect which field is missing.                |
| Offer the field only on QA-Todo                | Ties the app to one workflow's state names.                                                                        |
| Rich-text editing                              | Recent changelogs do not use formatting, and an editor for Jira's document format in both UIs is a large addition. |

## Consequences

- **Benefits:** the WIP to QA-Todo step works in one dialog, and the Changelog can be maintained without opening Jira.
- **Costs:** transitions whose screen shows every field, such as Backlog and To Do on the reference board, also offer the Changelog. Formatting in a Changelog is lost when it is edited in JiraLight, after a warning.

**Code:** [Shared client](../../src/lib.rs) · [macOS view](../../macos/JiraWindow.swift) · [Windows view](../../src/bin/windows/app.rs)
