# 0003. Keep the shared client's dependencies minimal

- **Status:** Accepted
- **Date:** 2026-11-30

## Context

Every Rust crate adds build time and is code we did not review that runs with the user's Jira credentials. On 2026-11-30 all seven direct dependencies were up to date and in use, but the lock file listed 122 packages. Most came from a few conveniences: `url` brought in the ICU and IDNA crates, and serde's derive macros needed the `syn` compiler toolchain. The goal was a shorter build and a smaller supply chain without losing features or speed.

## Decision

Depend only on:

- **ureq** with rustls and gzip, for HTTPS. Use its URI type to parse addresses and its query encoding for parameters.
- **serde_json**, for Jira's JSON. Build and read JSON by hand instead of with derive macros.
- **base64**, which ureq already needs.
- **jiff**, for the local time zone, with only the system time zone features enabled.

Before adding a crate, check whether the standard library or an existing dependency covers the need, and inspect what it pulls in with `cargo tree`. Record a significant addition in a new ADR.

## Alternatives considered

| Option | Why not chosen |
| --- | --- |
| Keep `url` and serde derives | About 30 extra crates, including the ICU and IDNA crates and five procedural macro crates, for a few calls. |
| chrono for time zones | Brought in more crates than jiff for the same local-midnight calculation. |
| Hand-written time zone handling, with the UI supplying the day | Removes jiff, but needs untested Win32 time zone code. |
| The operating system's TLS instead of rustls | Removes `ring` and its C build step, but on macOS the available Rust bindings use the deprecated Secure Transport API. |

## Consequences

- **Benefits:** the lock file went from 122 to 63 packages. A clean macOS release build of the library dropped from 60 s to 38.5 s of CPU time, and from 18.5 s to 16.0 s of wall-clock time. The macOS build compiles no procedural macros.
- **Costs:** JSON conversion is written out by hand. Links with non-ASCII host names are shown as text instead of links. `ring` still needs a C compiler, which makes Windows cross-builds depend on a MinGW toolchain. On Windows, jiff bundles the time zone database.

**Code:** [Manifest](../../Cargo.toml) · [Request handling](../../src/lib.rs) · [Link handling](../../src/media.rs)
