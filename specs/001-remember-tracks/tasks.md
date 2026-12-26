# Tasks: Remember and Report Audio and Subtitle Choices

**Input**: Design documents from `/specs/001-remember-tracks/`

**Prerequisites**: plan.md, spec.md, research.md, data-model.md, contracts/, quickstart.md

**Tests**: required by the constitution (principle V). Every task that changes behaviour names its test,
which is written first and seen to fail. Decisions are kept in functions that need no window, server or
mpv, so that they can be tested.

**Organization**: grouped by user story. Paths are relative to the repository root; `src/` stands for
`rust/app/src/`.

## Format: `[ID] [P?] [Story] Description`

## Phase 1: Setup

**Purpose**: a baseline and a server that may be written to

- [X] T001 Build the unmodified app (commit a88bafe) in release mode and keep the binary outside the
      repository as the performance baseline
- [X] T002 Create `scripts/track-test/server.sh` (`start [tag]`, `state`, `stop`): throwaway Jellyfin
      container (Podman) with the generated media of `specs/001-remember-tracks/quickstart.md` section 2,
      a test user, and a config directory for `JB_TEST_CONFIG`; temporary data outside the repository.
      Add `REPORTS=1` to `scripts/parity/app-shot.sh`, refused unless the session's server is on
      localhost
- [X] T003 Reproduce today's faults with the baseline against that server and note the results in
      `specs/001-remember-tracks/quickstart.md`: player choice lost (R1), page and player disagree (R2),
      stale selectors (R3), missing report numbers (R6), "Off" marked while a subtitle shows (R9)

## Phase 2: Foundational

**Purpose**: the one rule every story uses. No behaviour changes yet; until Phase 3 is done clippy may
report the new code as unused.

- [X] T004 [P] Tests, then `src/features/language.rs`: parse and compare tags per
      `data-model.md` `LanguageTag.code` and `data-model.md` `LanguageTag.variant`; table from ISO 639-2 (R4)
- [X] T005 Add `data-model.md` `StreamData.is_forced`, `data-model.md` `StreamData.is_hearing_impaired`
      and `data-model.md` `StreamData.is_text` in `src/features/detail.rs`, filled in `src/api.rs`; one
      text-subtitle function shared with `src/services/playback.rs`; test with a response that has the
      flags and one that lacks them; adapt the literals in the tests of `src/features/playback.rs`
- [X] T006 Add the four optional fields of `contracts/settings-file.md` to `StoredPlaybackPreference` in
      `src/services/session.rs` (`data-model.md` "Track choice"); tests: old file loads, new file
      round-trips, fields left out when not known; adapt the literals in `src/features/detail.rs` and
      `src/features/playback.rs`
- [X] T007 Tests, then the playable predicate, `choice_key` and `start_tracks` in
      `src/features/tracks.rs` per `data-model.md` `StartTracks.audio`, `data-model.md`
      `StartTracks.subtitle`, "Best match" and "Commentary" (FR-003, FR-005, FR-013 to FR-016); the tests
      cover every row of the table and every edge case of the spec that concerns matching, and a show whose
      default track changes between episodes (the "Default" marker in names)
- [X] T008 Tests, then picks in `src/features/tracks.rs`: a pick changes only its own part of the choice
      (FR-007, FR-008, `data-model.md` "Track choice" rules); for every stream of a title with equal
      tracks, including two audio tracks of which one is flagged as forced, picking it and deciding again
      gives that same stream
- [X] T009 Test with concurrent writers, then one lock for every read-change-write of the settings file
      (choices, grid and device settings) and a save that reads the record's current value inside it, in
      `src/services/session.rs` (R10, FR-010)

**Checkpoint**: the rule and the store are complete and tested; nothing uses them yet.

## Phase 3: User Story 1 - The player plays what the page shows (P1) 🎯 MVP

**Goal**: page and player decide by the same rule from the same input.

**Independent Test**: quickstart scenarios 1a, 2, 3a, 3b, 3c.

- [X] T010 [US1] Test, then parse `MediaSources[0]` defaults into `data-model.md`
      `DetailItemData.server_tracks` in `src/api.rs` and `src/features/detail.rs`
- [X] T011 [US1] Hold the choices in memory: `AppState.track_choices` in `src/app.rs`, loaded in
      `src/main.rs`, kept at sign-out in `src/features/auth.rs`; test beside `reset_session_state`
- [X] T012 [US1] Tests, then the pick from page and player, replacing both old ways of saving, as
      `AppState` functions in `src/features/tracks.rs` and thin callers in `src/features/detail.rs`,
      `src/features/playback.rs` and `src/ui/app.rs`: change memory, save in the background, toast on
      failure (FR-006, FR-012, FR-025). The player finds the item's stream by number; a track without a
      known number is played but not stored. Removes `persist_player_track_preference`,
      `persist_track_preference_async`, `selected_detail_preference` and
      `PlayerTrackState.preference_key` (R1)
- [X] T013 [US1] Test, then derive the page's lists (playable streams only) and selection from its item in
      `src/ui/detail.rs`; remove `DetailTrackSelection` and `detail_track_defaults`; draw again with
      `present_refresh` after a page pick; test that a show's page has no selectors (R3, R13, FR-001,
      FR-005, FR-019)
- [X] T014 [US1] Tests, then `begin_playback` in `src/features/playback.rs`: take the choice at the moment
      of the call and decide with `start_tracks`; an item without streams takes those of the
      `PlaybackInfo` response, handed out by `src/services/playback.rs` and built, with their labels, by
      the function `src/api.rs` uses (R2). Removes
      `resolved_playback_sources`, `best_preference_match` and the settings read; their tests move to
      `src/features/tracks.rs` (FR-002, FR-004)
- [X] T015 [US1] Test, then download only subtitles beside the video in `src/services/playback.rs` (R9)
- [X] T016 [US1] Tests, then in `src/services/player.rs`: number each added subtitle file, drop one that
      belongs to another playback (`src/features/playback.rs` passes its stream address), switch subtitles off while the wanted one is missing, and move the
      decision whether an arriving subtitle is switched on into a function that knows whether the viewer
      has picked since; match the menus by number in `src/ui/player.rs`, whose test of matching by name
      changes with it (R8, FR-018)

**Checkpoint**: tests and clippy pass; scenarios 1a, 2, 3a, 3b and 3c pass.

## Phase 4: User Story 2 - A reopened movie keeps its tracks (P1)

**Goal**: what was picked is found again, and shown at once.

**Independent Test**: quickstart scenarios 4, 10 and 11.

- [X] T017 [US2] Draw the item page again with `present_refresh` when the player is left, in
      `src/ui/app.rs`; test in `src/ui/detail.rs` that the view model follows a changed choice (FR-017)
- [X] T018 [US2] Test in `src/features/tracks.rs` with records as earlier versions wrote them (`en`,
      `en-US`, mpv names, no kind) (FR-011, SC-003)

**Checkpoint**: scenarios 4, 10 and 11 pass.

## Phase 5: User Story 3 - One choice for a whole show (P1)

**Goal**: the latest pick on any episode starts every episode.

**Independent Test**: quickstart scenarios 5 to 7.

- [X] T019 [US3] Test in `src/features/tracks.rs` that walks a show: pick on one episode, decide for
      others with other numbers, order and missing languages; the stored choice stays (FR-009, FR-016)
- [X] T020 [US3] Test, then clear the track list, the menus and an open menu when another item is asked for
      from the player and when it takes over, in `src/features/playback.rs` and `src/ui/player.rs` (R11)

**Checkpoint**: scenarios 5 to 7 pass.

## Phase 6: User Story 4 - The server knows what is playing (P2)

**Goal**: reports carry the tracks, at once after a pick and in order.

**Independent Test**: quickstart scenarios 1b, 8 and 9 on both server versions.

T021 to T024 change signatures the others use; they compile and are tested together.

- [X] T021 [US4] Tests, then the reporter holds the tracks and `note_tracks` returns a report at once,
      in `src/features/progress.rs` (`data-model.md` `ReportedTracks.audio`, `data-model.md`
      `ReportedTracks.subtitle`)
- [X] T022 [US4] Test of the exact bodies, then `AudioStreamIndex` and `SubtitleStreamIndex` in
      `src/api.rs` per `contracts/jellyfin-api.md`, and ten seconds in total for a report request (FR-020,
      FR-022)
- [X] T023 [US4] Tests, then one task that sends reports in order and skips outdated progress reports, in
      `src/features/reports.rs`, started in `src/main.rs`, held in `src/app.rs`; deciding on a report and
      queueing it happen under one lock. The tests include a pick followed at once by a stop, and a
      failing report before a good one (R7, FR-023, FR-024)
- [X] T024 [US4] Test, then report the start tracks in `begin_playback`, each player pick, and "off" when
      the start subtitle cannot be fetched and nothing was picked since, in `src/features/playback.rs`
      (FR-020, FR-021, FR-025)

**Checkpoint**: scenarios 1b, 8 and 9 pass on 10.11 and on 12.4.

## Phase 7: Polish

- [X] T025 Run all scenarios of `specs/001-remember-tracks/quickstart.md` in the real app; look at every
      screenshot; record the results there (SC-001, SC-002, SC-004, SC-005)
- [X] T026 Measure against the baseline per quickstart section 4 and record the numbers (FR-026, SC-006)
- [X] T027 [P] Update `README.md` and `AGENTS.md` (feature modules, test server)
- [X] T028 `cargo fmt`, tests and clippy through `scripts/cargo-env.sh`; remove unused code
- [X] T029 Show the owner the result before anything is committed

## Dependencies

- Phase 1 → Phase 2 → US1. T003 needs T002.
- T005 → T006 → T007 → T008 (shared files). T012 needs T008, T009 and T011. T013 and T014 need T010 and
  T012.
- US1 carries both kinds of pick, so no checkpoint loses one. US2 and US3 are independent of each other
  after US1. US4 needs T012 and T014.

## Parallel opportunities

- T004 touches only its own file and can go beside T005 and T006.
- T027 can go beside T025 and T026.

## Implementation strategy

US1 alone is useful: what the page shows is what plays, and picks are stored in one way. US2 and US3 make
them visible and hold across a show. US4 comes last because it reports what the first three decide.
