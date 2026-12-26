# Research: Every Video Starts Playing

## R1. Why the next title opens paused

- **Finding**: `pause` belongs to mpv, not to the file. `loadfile` leaves it as it is, and
  `PlayerCommand::Load` resets the speed but not the pause. The interface sets its own symbol to "running"
  for each title, and mpv only announces *changes* of `pause`, so neither the symbol nor the reports to
  the server learn that the new title stands still.
- **Why it seems to come and go**: 5 seconds after the last input outside the player, the app shuts mpv
  down (`RELEASE_AFTER_QUIET`). The next title then gets a fresh one, which is not paused.

## R2. When to lift the pause

- **Decision**: when the file of the next title is open (mpv's `FILE_LOADED`), in `prepare_start`, where the
  position and the audio track are set as well. The worker sets `pause` to what the viewer wants for this
  title: `LoadState::open_paused`, which is false unless pause was pressed while the title was opening.
- **Rationale**: every way of starting a title goes through there (page, card, resume, next, previous,
  autoplay, trailer), and by then the title before is gone, so it cannot be heard again (FR-005).
- **Pausing while a title opens (FR-003)**: a card's play button shows the player first, then asks the
  server, and only then sends `Load`. A press before `Load` or before the file is open therefore only sets
  the flag; mpv's own `pause` may still belong to the title before. `Load` keeps the flag if nothing was
  playing, and drops it if it replaces a title. `Stop` drops it.
- **Alternatives considered**:
  - *Right after `loadfile` or `stop`*: built first, and dropped. mpv only ends the old file at its next
    turn, so the two race: in the app, mpv lifted the pause before it had closed the old file in 1 of 3
    changes of title. A first trial outside the app had looked right only because mpv delivers property
    changes late; its log is what shows the order.
  - *On leaving the player*: misses next, previous and autoplay.
  - *`loadfile` with `pause=no` as a per-file option*: mpv restores the old value after the file, so the
    pause would come back with the title after it; the form of the call also differs between mpv versions.

## R3. Telling the interface and the server

- **Finding**: both are set to "running" when a title starts (`present_playback_started`,
  `PlaybackReporter::begin`), and a pause announced before that is lost to them. mpv only announces changes,
  so it stays silent when it was paused already.
- **Decision**: the worker sends `PlayerEvent::Paused` for a press while opening, so that the symbol follows
  at once, and `Paused(true)` again when the file of a title that opens paused is open. A title that starts
  running needs no message.

## R4. What else mpv carries over

Speed is reset for each title already. Volume, mute, repeat and picture format carry over on purpose, and
the player shows their real state. Audio and subtitles are chosen for each title (feature 001).

## R5. Found on the way: mpv stayed in memory

- **Finding**: 5 seconds after leaving the player the app frees mpv, once the worker has said that mpv is
  idle, and it said so only at the end of a file (`END_FILE`). Three ways of leaving have no such end, or had
  it ignored: the title was still opening, it had failed to open, or the server had nothing to play. mpv and
  its graphics memory then stayed until another title had been played and left. Older than this feature.
- **Decision**: `Stop` forgets the title that was opening, and the worker follows mpv's `idle-active`: with no
  file open and the player left, mpv is idle. It is looked at when it changes and when the viewer leaves,
  because either can come first.
- **Alternative considered**: asking mpv once, at `Stop`. Built first, and dropped: mpv reports a failed file
  before it counts itself as idle, so leaving at once was missed.
