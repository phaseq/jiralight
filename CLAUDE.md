# Working on JiraLight

## Build and check quickly

On Windows, use PowerShell. In Git Bash, `/usr/bin/link` hides the MSVC linker, so a default build fails with `link: extra operand`.

Set these once per shell. Less debug info and Rust's own linker cut a full test run after an edit from about 25 s to 6 s. The separate folder stops these settings from invalidating the normal build in `build/`.

```powershell
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = 'rust-lld'
$env:CARGO_TARGET_DIR = 'build/fast'
```

Environment variables last for one shell. If each command runs in a new shell, set them in the same command.

Run the smallest step that covers the change:

| Change | Command | Time |
| --- | --- | --- |
| `app.js` | `node --check src/bin/web/app.js` (syntax only) | 0.1 s |
| Rust, while editing | `cargo check --locked --tests` | 2.5 s |
| Jira client (`src/*.rs`) | `cargo test --locked --lib <name>` | 2.5 s |
| `src/bin/web/*.rs` | `cargo test --locked --bin jiralight` | 5 s |
| Everything, once before finishing | `cargo test --locked` | 6 s |

Times are from 2026-12-16 on the Windows development machine. The first check and the first test build in a new folder take about 17 s each.

- Make all related edits first, then check once. Do not run a check after every edit.
- `cargo test` also compiles, so skip `cargo check` right before it.
- Do not use a release build to check a change. It is slow (LTO, one codegen unit) and only needed to ship or measure performance.
- Do not run two cargo commands at once. They wait for each other's lock on the build folder.
- Client tests use fixture responses (`mock_client` in `src/tests.rs`), so they need no network or Jira account.

## Try the page

No automated test covers the page's behavior. The HTML, CSS, and JavaScript are compiled into the executable, so rebuild and restart to see a change (about 2.5 s):

```powershell
cargo run --locked --bin jiralight
```

Stop a running JiraLight first, because the port is fixed. This connects to the real Jira site with the saved account, so anything you edit, log, or post there is real.
