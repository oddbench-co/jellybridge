# Implementation Plan: Every Video Starts Playing

**Branch**: `002-start-playing` | **Date**: 2026-12-26 | **Spec**: [spec.md](spec.md)

**Input**: Feature specification from `specs/002-start-playing/spec.md`

## Summary

mpv keeps its `pause` property when another file is loaded, and nothing sets it back. The player worker
will set it for every title, once its file is open: running, unless the viewer pressed pause while that
title was opening. The worker remembers such a press itself, and repeats it to the interface and the server
reports, which assume that a title starts running. See [research.md](research.md).

## Technical Context

**Language/Version**: Rust, edition 2024, toolchain pinned in `rust-toolchain.toml`

**Primary Dependencies**: libmpv (loaded at run time); nothing new

**Storage**: none

**Testing**: `cargo test` through `scripts/cargo-env.sh`; the app itself against `scripts/track-test/server.sh`

**Target Platform**: Linux, Windows and macOS desktops

**Project Type**: desktop app, single crate `rust/app`

**Performance Goals**: Play to first picture unchanged (58 ms after the file has opened, 85 ms from Play to
"loaded", measured in feature 001)

**Constraints**: the title that is left must stay silent (FR-005)

**Scale/Scope**: one flag in the worker's `LoadState`, the `TogglePaused`, `Load` and `Stop` commands and
`prepare_start`, all in `services/player.rs`

## Constitution Check

*GATE: checked before research and again after the design. Both passed.*

| Principle | How the design meets it |
| --- | --- |
| I. The Window Never Waits | The change runs on the player's own thread and sets one more property for each title. Measured before and after. |
| II. Bounded Resources | One flag, replaced with each title. One more message to the interface, only for a title that opens paused. |
| III. The Viewer's Choice Is Respected | A pause counts for the title it was made in, also when it is pressed before the server has answered; the symbol shows what the video does. |
| IV. Rust Owns State, Drawing Only Reads It | The worker owns the flag; the interface hears of it through the event it already has. |
| V. Tested Next to the Code, Proven in the App | Tests that run the worker with a real mpv and fail without the change, and the scenarios of the quickstart. |
| Security & Privacy | Not touched. Tests use the throwaway server. |

## Project Structure

### Documentation (this feature)

```text
specs/002-start-playing/
├── spec.md
├── plan.md
├── research.md
├── quickstart.md    # scenarios and results
├── tasks.md
└── checklists/requirements.md
```

No data model and no contracts: nothing is stored, and no message to the server changes its form.

### Source Code

```text
rust/app/src/services/player.rs    # LoadState, apply_command, prepare_start, FileLoaded in worker_loop, tests
```
