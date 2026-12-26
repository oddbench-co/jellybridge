# Feature Specification: Every Video Starts Playing

**Feature Branch**: `002-start-playing`

**Created**: 2026-12-26

**Status**: Implemented

**Input**: User description: "When I open a new movie or episode it looks like it remembers the play or
pause state from the previous movie: if I paused a movie before closing it, the next movie opens paused.
Check it and fix it."

## What happens today

Checked in the running app on 2026-12-26, in this build and in the one before feature 001:

- Pause a title, leave it, open another: the new one stands still on its first picture.
- Pause an episode, press "next episode": the same.
- It carries on: every title after that opens frozen too, until the viewer presses play, or leaves the
  player and touches nothing for 5 seconds. That is why it seems to come and go.
- The player shows the "pause" symbol, as if the video were running, so the first press seems to do
  nothing useful. The server is told that the title is playing.

A title that played to its end does not cause this.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - A video I open starts playing (Priority: P1)

A viewer pauses a film, leaves it, and opens another film or an episode. It starts playing at once.

**Why this priority**: Opening a video is the main thing the app is for, and a frozen first picture
looks like a broken file or a slow server.

**Independent Test**: Pause any title, leave, open another one, and watch whether its time runs.

**Acceptance Scenarios**:

1. **Given** a title that was paused and left, **When** the viewer opens another title, **Then** it plays.
2. **Given** a title that was paused and left, **When** the viewer resumes the same title, **Then** it plays
   from where it was left.
3. **Given** a paused episode, **When** the viewer goes to the next or previous episode in the player,
   **Then** that episode plays.
4. **Given** a title opened after a paused one, **When** the viewer opens a third, **Then** it plays too.

---

### User Story 2 - Pausing works as before (Priority: P2)

A viewer pauses and continues a video whenever they like, and the pause holds until they end it.

**Why this priority**: The fix must not take the pause away from the title it was meant for.

**Independent Test**: Pause a title, jump within it, change its tracks, and continue.

**Acceptance Scenarios**:

1. **Given** a playing title, **When** the viewer pauses it, jumps to another place or picks another
   subtitle, **Then** it stays paused.
2. **Given** a title that is still opening, however slow the server is, **When** the viewer presses pause,
   **Then** it opens paused, and the player shows it as paused.

### Edge Cases

- Leaving a paused title and opening another at once, or only after a while: both play.
- Going to the next episode while paused: nothing more is heard or seen of the episode that is left.
- The spinner over an episode after "next episode" was pressed, while its title is still shown: a pause
  pressed there belongs to that episode, and the next one plays.
- An episode that starts by itself after the one before it ended: it plays, as today.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: Every title the viewer opens, and every one that follows by itself, MUST start playing,
  whatever the state of the title before it.
- **FR-002**: A pause MUST hold for the title it was made in, through jumps and track changes, until the
  viewer ends it or leaves the title.
- **FR-003**: A pause made while a title is still opening MUST count for that title, from the moment the
  player shows that title.
- **FR-004**: The player's play and pause symbol, and what the server is told, MUST match whether the
  video is running.
- **FR-005**: The title that is left MUST NOT be heard or seen again because the next one starts playing.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: In 10 of 10 tries, a title opened after a paused one is running 3 seconds later.
- **SC-002**: The time from Play to the first picture stays within its normal variation.

## Assumptions

- No question to the viewer was needed: opening a video means wanting to watch it, and jellyfin-web, the
  model for this app, starts every title playing as well.
- Volume, mute, repeat and picture format stay as they are from one title to the next, on purpose; the
  player shows their real state. Playback speed starts at normal for every title already.
