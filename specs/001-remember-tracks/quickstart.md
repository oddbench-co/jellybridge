# Quickstart: proving the feature works

## Prerequisites

- `scripts/cargo-env.sh` build works; libmpv, `ffmpeg`, `mkvmerge` and rootless `podman` installed.
- For runs in the real app: Hyprland, as `scripts/parity/app-shot.sh` needs.

## 1. Automated checks

```sh
scripts/cargo-env.sh test --locked
scripts/cargo-env.sh clippy --all-targets --locked -- -D warnings
```

## 2. A throwaway server

```sh
scripts/track-test/server.sh start [image tag]   # default: 10.11; prints the config directory
scripts/track-test/server.sh state               # sessions and each title's default tracks
scripts/track-test/server.sh stop                # removes the container and its data
```

It holds "Track Movie", the collection "Track Collection" with that movie, and the show "Track Show" (S1E1, S1E2, S2E1) with generated picture and sound.
Never run the scenarios below against a real account: they move resume points. Run them on both
supported versions, `10.11` and `12.4`.

| Title | Audio | Subtitles |
| --- | --- | --- |
| Movie | eng (default), fin, eng commentary | eng, eng forced, eng SDH, fin file beside the video, two eng files with the same name |
| S1E1 | eng (default), jpn | eng, eng forced, fin |
| S1E2 | eng commentary first, jpn, eng (default) | eng forced, eng SDH, eng, fin |
| S2E1 | eng only | fin, eng |

## 3. Scenarios

Each is run with `JB_TEST_CONFIG` set to the printed directory. `scripts/parity/app-shot.sh` switches
reports off; scenarios 1b, 8 and 9 need them and set `REPORTS=1`, which the script accepts only when the
session's server is the throwaway one on this computer. "Page" and "menu" are read from
screenshots, "server" from `server.sh state`.

| # | Steps | Expected | Covers |
| --- | --- | --- | --- |
| 1a | Open the movie, press Play | Page and menus mark the same tracks | US1.1 |
| 1b | The same, reports on | The server lists those tracks | US4.1 |
| 2 | On the page pick fin audio, press Play at once | fin plays; the settings file has no subtitle choice | US1.2, US1.5 |
| 3a | On the page pick the fin subtitle file, press Play | Playback starts with no other subtitle showing, then the subtitle appears; the menu marks it | US1.3 |
| 3b | On the page pick the second of the two files with the same name | The page, the menu and the shown text are the second file's, also after a restart | Edge: same-looking tracks |
| 3c | Play the movie from the collection's card on Home or in its library | The same tracks as from its page | FR-004 |
| 4 | In the player pick eng audio and Off, leave | The page shows both at once; still so after a restart | US2.1–2.4 |
| 5 | On S1E1 pick jpn and eng, let S1E2 start | jpn and the full eng track, not forced or SDH | US3.1, US3.5 |
| 6 | Open the show, a season, then S2E1 | No selectors on show and season; on S2E1 eng audio (no jpn), eng subtitles; the stored choice still says jpn | US3.2, US3.4, FR-019 |
| 7 | On S1E2 pick eng, open S1E1 from its shelf, go Back | eng, and never the commentary; the selectors belong to the title shown | US3.3, FR-017 |
| 8 | In the player press `C` three times quickly | The server has the last one within 2 s | US4.2, FR-024 |
| 9 | Set tracks through the server's API as another client would, on a title never chosen for | The page shows them and the player uses them | US4.4 |
| 10 | Start with a settings file holding `en`, `en-US` records | They apply | US2.5, SC-003 |
| 11 | After launch, replace the settings file with a symbolic link (the store refuses those), pick a track | A message says it was not saved; the pick applies | FR-012 |

## 4. Performance

Baseline: the app built from the commit before the feature. Runs alternate between the two builds, ten
each, same title, `RUST_LOG=jellybridge=debug`, muted:

- `time_to_first_frame` for the first play after launch; for later plays it can count a redraw of the
  empty picture, so those are read from mpv's log (`JELLYBRIDGE_MPV_OPTIONS=log-file=<path>`),
- `JELLYBRIDGE_MEASURE=10` on Home and on an item page: launch, UI time per frame, memory.

Expected: medians within the baseline's own spread (SC-006).

## 5. Results, 2026-12-26

### Before the feature (commit a88bafe, server 10.11.11)

| Fault | Seen |
| --- | --- |
| Player choice lost (R1) | Japanese picked on S1E1 was stored as mpv's `ja`; S1E2 started in English |
| Page and player disagree (R2) | The page said subtitles "Off", the player showed the first English file |
| Stale selectors (R3) | After picking Japanese and forced subtitles in the player, the page still said English and "Off" |
| Numbers missing in reports (R6) | A report without them put the server's remembered tracks back to its defaults |
| Copies of embedded subtitles (R9) | The movie's six text subtitles were all downloaded, three of them out of the video file |

### With the feature

Every scenario passed on 10.11.11. On 12.4.0 the ones that touch the server and a show (1b, 4, 5, 8, 9)
were repeated and passed. What the screenshots and `server.sh state` showed:

| # | Result |
| --- | --- |
| 1a, 1b | Page, both menus and server: English audio, first English file |
| 2 | Finnish audio with Play pressed 0.3 s after the pick; no subtitle choice stored |
| 3a | The Finnish file. Behind a proxy that held it back for 3 s: "Off" and no subtitle first, then it appeared and was marked |
| 3b | The second file of the same name on the page, in the menu and as text, also after a restart |
| 3c | The same tracks from the card on the collection's page and from its Play button |
| 4 | The page showed both picks 0.1 s after leaving, and after a restart |
| 5 | S1E2: Japanese and the full English track, although forced and SDH come first there |
| 6 | No selectors on show and season; S2E1 English with English subtitles, the stored choice still Japanese |
| 7 | English on both episodes and after Back, not the commentary |
| 8 | Three presses within 0.4 s were reported in order; the server kept the last |
| 9 | The page and the player used the tracks another client had set |
| 10 | `ja` and `en-US` applied |
| 11 | The message appeared; the pick applied to the page and to playback |

Also with the proxy: a subtitle picked while the first one was on its way stayed; a file that arrived
after another title had started was dropped; a file the server refused was reported as "off".

Each rule was also broken on purpose, one at a time in a copy (12 of them): a test failed every time. One
gap found that way, an audio pick wiping the subtitle choice, got its test.

### Speed and memory

The two builds in turns, the same movie with a subtitle file switched on, four plays per launch; "later
plays" are the three after the first. Milliseconds: median [range], number of measurements.

| | Before | With the feature |
| --- | --- | --- |
| Launch to Home, `home_arrived` | 30 [26–32], 9, and once 174 | 31 [30–33], 6 |
| First play after launch, Play to first picture | 129 [123–137], 10 | 127 [123–130], 6 |
| Later plays, file opened to first picture (mpv's log) | 57 [55–59], 9 | 58 [57–59], 18 |
| Later plays, file opened to the chosen audio (mpv's log) | 66 [65–69], 9 | 59 [58–60], 18 |
| Later plays, Play to "loaded" | 93 [91–95], 30 | 85 [84–86], 9 |
| Subtitle files downloaded per play | 6 | 3 |
| Episode page: memory / peak (2 runs) | 125 / 128 MB | 125 / 128 MB |
| Episode page: UI time per frame, median (2 runs) | 0.45, 0.41 | 0.42, 0.42 |

The first version of the feature failed this check: its averages matched, but the first picture came one
display frame later (89 instead of 72 ms after the file was requested) in half the plays. The cause and
the fix are in `docs/PERFORMANCE.md`, "Subtitles wait for the first picture". Since that changed how a
video starts, scenarios 1, 2, 3a (also with the slow and the failing server), 3b, 5 and 8 were run again on
12.4.0 and passed, and so did a film resumed at 0:45 with subtitles off and with a subtitle file.
