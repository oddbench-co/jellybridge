# Quickstart: Proving That Every Video Starts Playing

## Automated

```bash
scripts/cargo-env.sh test --locked
scripts/cargo-env.sh clippy --all-targets --locked -- -D warnings
```

## In the app

Against `scripts/track-test/server.sh start`, as in feature 001's quickstart, never a real account. Each
step is judged by the running time in a screenshot and by the reports in the log. For scenarios 5 and 7,
a small proxy in front of the test server holds back the answer to `PlaybackInfo` for 2 seconds.

| # | Steps | Expected | Covers |
| --- | --- | --- | --- |
| 1 | Pause a film, leave, open an episode; ten titles in a row that way | Each one runs | US1.1, US1.4, SC-001 |
| 2 | Pause at some point, leave, resume the same film | It runs from there | US1.2 |
| 3 | Pause an episode, press next, pause, press previous | Both run; in mpv's log the one left is closed before the pause is lifted | US1.3, FR-005 |
| 4 | Pause, jump forward, pick another subtitle | Still paused, symbol "play" | US2.1, FR-002 |
| 5 | Slow server: start a title with a card's play button, press pause before the server has answered | It opens paused, symbol "play", the server is told "paused"; a second press starts it | US2.2, FR-003, FR-004 |
| 6 | Let an episode end; the next one starts by itself | It runs | FR-001 |
| 7 | Slow server: pause a title, leave, start another with a card's play button | It runs | US1.1, FR-001 |

## Performance

Play to "loaded" and file opened to first picture, old and new build in turns, same film, as in feature
001's quickstart, section 5. Expected: within the old build's range (SC-002).

## Results, 2026-12-26

Old build: commit 06c5b94. New build: the same with this change. Server 10.11.11.

| # | Old build | New build |
| --- | --- | --- |
| 1 | Titles 2 and 4 of 4 stand still at 0:00, symbol "pause", server told "running" | 10 of 10 run after 3 seconds, each opened after a paused one |
| 2 | | Paused at 0:32, resumed at 0:32, running at 0:34 |
| 3 | | Next and previous run |
| 4 | | Still paused at 1:07 after the jump and after picking another subtitle, which is shown and reported |
| 5 | Opens paused, but with the symbol "pause", and the server is told "running" | Opens paused, symbol "play", server told "paused"; the second press starts it. The same when the title before it was left paused |
| 6 | | The next episode runs |
| 7 | Stands still | Runs |

- **The title that is left (FR-005)**: in mpv's log of scenarios 1 to 3, the old file was closed before the
  pause was lifted in 13 of 13 changes of title.
- **Tests**: 181 pass, six of them new. Each part of the change was broken in turn, and a test failed every
  time.
- **Speed (SC-002)**, 20 plays per build, in turns:

| | Old build | New build |
| --- | --- | --- |
| Load to first picture, median (range) | 84 ms (71 to 128) | 84 ms (70 to 111) |
| File open to first picture, median (range) | 67 ms (55 to 96) | 69 ms (54 to 89) |
| The same after a paused title, 10 plays | stands still | 55 ms (52 to 58) |

### Memory after leaving the player (research R5)

Eight seconds after leaving, with both builds:

| Left while the title | Old build | New build |
| --- | --- | --- |
| was still opening | 178 MB, and 312 MB of graphics memory | 94 MB, none |
| had failed to open | 178 MB, and 312 MB | 94 MB, none |
| could not be had from the server | 177 MB, and 312 MB | 93 MB, none |

Freeing mpv takes as long as before (62 to 65 ms), after a film that ended by itself too, and the next title
plays as usual.
