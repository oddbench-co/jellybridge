# Tasks: Every Video Starts Playing

**Input**: Design documents from `specs/002-start-playing/`

**Prerequisites**: plan.md, spec.md, research.md, quickstart.md

**Tests**: required by the constitution (principle V).

No setup or foundational phase: the project, the test server and the test tooling exist.

## Phase 1: User Story 1 - A video I open starts playing (Priority: P1)

**Goal**: a title starts running whatever the one before it was doing.

**Independent Test**: quickstart scenarios 1, 2, 3, 6 and 7.

- [X] T001 [US1] Add a test in `rust/app/src/services/player.rs` that runs the worker with a real mpv (no window, no sound) on a silent file: after a paused title, the one that replaces it and the one opened after `Stop` run; see it fail
- [X] T002 [US1] Set mpv's `pause` for each title in `prepare_start`, `rust/app/src/services/player.rs` (research R2; FR-001, FR-005)
- [X] T003 [US1] Run quickstart scenarios 1, 2, 3, 6 and 7 in the app (SC-001, FR-005)

## Phase 2: User Story 2 - Pausing works as before (Priority: P2)

**Goal**: a pause holds for the title it was made in.

**Independent Test**: quickstart scenarios 4 and 5.

- [X] T004 [US2] Add a test in `rust/app/src/services/player.rs`: a pause pressed before `Load`, or while mpv opens the file, holds for that title only, and is announced; see it fail
- [X] T005 [US2] Add `LoadState::open_paused` with its handling in `TogglePaused`, `Load`, `Stop` and at `FileLoaded`, `rust/app/src/services/player.rs` (research R2, R3; FR-003, FR-004)
- [X] T006 [US2] Run quickstart scenarios 4 and 5 in the app (FR-002, FR-003, FR-004)

## Phase 3: Polish

- [X] T007 Measure per quickstart, "Performance" (SC-002)
- [X] T008 Record the results in `specs/002-start-playing/quickstart.md`; run fmt, tests and clippy through `scripts/cargo-env.sh`
- [X] T009 Show the owner the result before anything is committed
- [X] T010 Free mpv after leaving a title that was opening, had failed, or was not there, `rust/app/src/services/player.rs` (research R5), with a test for each; asked for by the owner after T009

## Dependencies

T001 → T002 → T003; T004 → T005, both after T002; T006 to T008 need T005; T009 after them; T010 last.

## Parallel opportunities

None worth having: one file, and the app runs share one screen.

## Implementation strategy

User story 1 is the fix. User story 2 guards against fixing it too broadly.
