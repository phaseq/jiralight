# 0002. Authenticate with Atlassian API tokens in the system credential store

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

JiraLight is a desktop app used by a small team with accounts on one Jira Cloud site. It needs to act as the signed-in person, with that person's permissions. A desktop app cannot keep a secret: anything shipped in the app can be extracted from it.

## Decision

Connect directly to Jira Cloud with the person's Atlassian email and API token over HTTP Basic authentication.

- Store the token in macOS Keychain or Windows Credential Manager. Keep the other settings in user defaults or a settings file.
- Accept only HTTPS addresses on `*.atlassian.net` without a port or credentials. For scoped API tokens, send requests through Atlassian's API gateway with the site's Cloud ID.
- Do not follow redirects, so the authorization header never reaches another host.

## Alternatives considered

| Option | Why not chosen |
| --- | --- |
| Atlassian OAuth 2.0 | Needs a registered app with a client secret held on a server. That is worth it if the app is distributed more broadly. Reconsider then. |
| Token in a plain settings file | Readable by any process running as the user and easy to leak in backups. |

## Consequences

- **Benefits:** no server to run. Jira enforces each person's permissions. Tokens can be revoked in the Atlassian account settings.
- **Costs:** each person creates and pastes an API token. Tokens expire and must be replaced by hand. Basic authentication relies on HTTPS for confidentiality.

**Code:** [Client setup](../../src/lib.rs) · [macOS Keychain](../../macos/Connection.swift) · [Windows Credential Manager](../../src/bin/windows/settings.rs)
