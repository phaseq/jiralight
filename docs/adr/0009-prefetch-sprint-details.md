# 0009. Prefetch the sprint's details and keep image previews on disk

- **Status:** Proposed
- **Date:** 2026-12-01
- **Supersedes in part:** [0004](0004-caching.md) for image previews and cache size. Extends [0005](0005-background-loading.md).

## Context

Opening an issue should feel instant. Measurements on the reference sprint on 2026-11-30 and 2026-12-01 (56 issues):

- Opening an uncached issue took a median of 211 ms, sometimes up to 1.8 s. A cached issue opened in 0.04 ms.
- One search returned the details of all 56 issues, with their embedded comments, in 0.4–2.8 s. Jira's response times vary widely from one request to the next.
- Embedded comments lack `parentId`, which reply threads need ([ADR 0006](0006-comment-threads-and-mentions.md)). The bulk comment resource returned all 130 comments of the sprint, with `parentId`, in one request taking about 0.36 s. Loading comments per issue would take 36 requests.
- The board's sprint issue resource returns descriptions and comments as wiki-markup strings, not Jira documents, so it cannot provide the details.
- Each inline image preview took 0.4–0.9 s, although previews average 20 KB.

## Decision

- **Prefetch the sprint's details.** When a sprint's issues are requested, start a search for the details of all its issues at the same time. Cache issues without comments at once. Then load the reply threads of all other issues with one bulk comment request. An issue whose embedded comment page is partial loads its comments directly, with at most four such requests at a time.
- **Look up the board's fields while the sprint list loads,** because the sprint's issues need them next.
- **Skip the search after edits** when every known issue is already cached.
- **Load images only when an issue opens.** Keep their previews and media IDs on disk for one day, in the same per-site folder as files opened in a viewer ([ADR 0004](0004-caching.md)). Refresh does not clear them, because an attachment's content never changes. Details stay in memory, and Refresh still clears them.
- **Raise the memory cache to 256 entries** so a large sprint's details fit. Previews no longer use the memory cache.

## Alternatives considered

| Option | Why not chosen |
| --- | --- |
| Prefetch after the sprint's rows arrive | Waits for one extra round trip before any detail is ready. |
| Request details with the sprint's rows | The board resource returns wiki markup, which the apps do not render. |
| Load comments per issue | About 36 requests instead of one for the reference sprint, and one slow request holds up others. |
| Use the embedded comments without threads | Replies would show flat and then move once threads load. |
| Prefetch inline images too | Fast first opening of image-heavy issues, but downloads images the user may never open, and took about 13 s in the background on the first launch of a day. |
| Keep details on disk between launches | Instant opening right after launch, but shows outdated issues until they reload, and keeps Jira content on disk. |

## Consequences

- **Benefits:** three cold starts on the reference sprint showed the table after 1.1–2.4 s, with the 20 issues without comments usually openable at once, and every issue openable after 1.4–2.9 s. Opening a loaded issue takes about 11 µs. Prefetching needs two requests instead of about 37.
- **Costs:** every sprint load and Refresh sends one search and one bulk comment request, and downloads details of issues the user may never open. The first opening of an image still waits for Jira, about 0.4–0.9 s per preview. Previews and media IDs stay on disk for up to a day.

**Code:** [Prefetch](../../src/prefetch.rs) · [Disk cache](../../src/download.rs) · [Media IDs](../../src/media.rs) · [Memory cache](../../src/cache.rs)
