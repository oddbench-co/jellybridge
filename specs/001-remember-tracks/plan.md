# Implementation Plan: Remember and Report Audio and Subtitle Choices

**Branch**: `001-remember-tracks` | **Date**: 2026-12-26 | **Spec**: [spec.md](./spec.md)

## Summary

The app already stores a choice per movie and per show, but the chain is broken in several places: the
player stores languages in another vocabulary than the one it is matched against, the page and the
player use different rules, the page can show another title's selection, saves can overwrite each
other, and the server is never told which tracks play.

The approach is one pure decision function used by the page and by every start of playback; choices
kept in memory and written behind it; the page's selection derived instead of stored; and reports that
carry the tracks, sent in order. See [research.md](./research.md) for the evidence.

## Technical Context

**Language/Version**: Rust, edition 2024, toolchain pinned in `rust-toolchain.toml`

**Primary Dependencies**: egui/eframe, tokio, reqwest, serde, libmpv (loaded at runtime). No new ones.

**Storage**: `~/.config/jellybridge/settings.json`, four optional fields added

**Testing**: `cargo test` beside the code; a throwaway Jellyfin server in a container (rootless Podman) for the real app

**Target Platform**: Linux, Windows, macOS desktop; Jellyfin 10.11 and 12, as the README states

**Project Type**: desktop-app, one crate in `rust/app`

**Performance Goals**: Play to first picture no slower than now (205–215 ms on the reference machine);
a pick shows in the next frame

**Constraints**: no blocking I/O on the UI thread or under a lock it takes; no new work per frame or per
position event beyond copying two numbers

**Scale/Scope**: hundreds of stored choices, up to about 60 streams per title

## Constitution Check

*GATE: checked before research and again after the design. Both passed.*

| Principle | How the design meets it |
| --- | --- |
| I. The Window Never Waits | A pick changes memory under the state lock only; saving and reporting run in the background. Play and page loading lose a file read. Measured before and after (quickstart 4). |
| II. Bounded Resources | Choices: one small record per title picked by hand (spec, Assumptions). Waiting reports: a progress report replaces the one of the same playback before it, and each request ends after ten seconds. Fewer subtitle downloads (R9). No new dependency (R4). |
| III. The Viewer's Choice Is Respected | One rule for page and player; only picks are stored; a failed save is said in a toast. The show page stays as jellyfin-web draws it. |
| IV. Rust Owns State, Drawing Only Reads It | `start_tracks` and the reporter are pure. The derived page selection replaces a stored copy. The UI still only emits `UiAction`s. |
| V. Tested Next to the Code, Proven in the App | Tests for matching, storing, reporting and the wire format; the quickstart scenarios in the real app against a throwaway server, never a real account. |
| Security & Privacy | The token stays in the proxy and the API client. Test data is generated; no real titles in tracked files. |

## Project Structure

### Documentation (this feature)

```text
specs/001-remember-tracks/
├── spec.md
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/
│   ├── jellyfin-api.md
│   └── settings-file.md
├── checklists/requirements.md
└── tasks.md
```

### Source Code (repository root)

```text
rust/app/src/
├── main.rs                  # load choices at launch; start the report task
├── app.rs                   # + track_choices, + reports; − DetailTrackSelection
├── api.rs                   # stream flags, server_tracks, track numbers in reports
├── features/
│   ├── language.rs          # new: language tags and their comparison
│   ├── tracks.rs            # new: choice key, start_tracks, picks, saving a pick
│   ├── detail.rs            # page pick → tracks.rs; its own copy of the rule removed
│   ├── playback.rs          # begin_playback uses start_tracks; player pick
│   ├── progress.rs          # reporter carries the tracks, note_tracks
│   ├── reports.rs           # new: decides on reports and sends them in order
│   └── auth.rs              # sign-out keeps the choices
├── services/
│   ├── player.rs            # number and playback of each added subtitle; off until it arrives
│   ├── playback.rs          # download only subtitles beside the video; hand out the streams
│   └── session.rs           # four optional fields; read-change-write under a lock
└── ui/
    ├── app.rs               # actions → features; page redrawn when the player is left
    ├── detail.rs            # selection derived from the page's item
    └── player.rs            # menus matched by number; cleared for a new item
scripts/track-test/          # new: throwaway server with generated media
scripts/parity/app-shot.sh   # REPORTS=1 for that server only
docs: README.md, AGENTS.md (feature list), docs/PERFORMANCE.md
```

**Structure Decision**: the existing single crate. The rule moves out of `detail.rs` and `playback.rs`
into `features/tracks.rs`, because both need it and neither owns it.

## Complexity Tracking

No violations.
