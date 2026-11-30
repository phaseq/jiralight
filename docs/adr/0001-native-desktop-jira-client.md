# 0001. Native desktop interfaces with a shared Rust Jira client

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

JiraLight is a Windows and macOS client for day-to-day sprint work. The priorities agreed in the project discussion were low memory and CPU use, fast repeated actions, and a readable issue view. A typical session involves filtering a sprint by assignee, opening and revisiting issues, changing states and story points, logging work, and checking the day's total. Jira's web interface remains available through **Open in Jira** for everything else.

## Decision

Use Swift and AppKit on macOS, Rust and Win32 on Windows, and a shared Rust library for everything that talks to Jira.

- The shared client owns Jira requests, field and workflow handling, worklog totals, attachment transfers, and caching. The native interfaces own layout, input, and platform integration.
- The shared client offers one entry point: a command name and JSON arguments in, a JSON result or error out. macOS calls it through a small C interface (`jira_session_new`, `jira_session_call`). Windows calls `Client::call` directly.
- Target macOS 27 or later on Apple silicon, and Windows 10 or later on x64. The macOS build uses the app bundle's minimum system version for both the Swift and the Rust code, so newer AppKit APIs can be used without availability checks.
- Jira stays the source of truth for permissions, status changes, worklogs, and issue data. Discover board-specific fields at runtime.

## Alternatives considered

| Option | Why not chosen |
| --- | --- |
| Tauri with a lightweight TypeScript UI | Shares one UI and uses the system webview on each platform, but adds a webview rendering process against the resource-use priority. |
| Browser extension | Runs inside an existing browser, but couples deployment and the user's workspace to the browser. |
| One cross-platform native UI toolkit | Not evaluated in depth. Toolkits that draw their own controls lose the platform's standard behavior, such as AppKit text editing and Quick Look. |

## Consequences

- **Benefits:** low resource use and direct access to platform services such as Keychain, Quick Look, and Credential Manager. Jira behavior is implemented and tested once, with fixture tests that cover both platforms.
- **Costs:** two UI implementations must be kept in step, and layout, accessibility, and input need checking on each operating system. Commands and their JSON shapes are not type-checked across the macOS boundary.

**Code:** [macOS bridge](../../macos/JiraCore.h) · [macOS connection](../../macos/Connection.swift) · [Windows entry point](../../src/bin/jiralight.rs) · [Shared client](../../src/lib.rs)
