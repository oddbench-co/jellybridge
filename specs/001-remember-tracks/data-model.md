# Data Model: Remember and Report Audio and Subtitle Choices

## `LanguageTag` (new, `features/language.rs`)

| Field | Meaning |
| --- | --- |
| `code` | Three-letter ISO 639-2 code, current form (`deu`, not `ger`) |
| `variant` | What follows the first `-` or `_`, lower case (`us`, `br`, `hant`), if any |

Parsed from any text; no result for empty, `und`, `mis`, `mul`, `zxx`. An unknown code is kept as it
is, lower case, so two equal unknown codes still match. Two tags are the same language when `code` is
equal.

## `StreamData` (a stream; extended)

Existing: `index`, `kind`, `label`, `language`, `title`, `codec`, `is_default`, `is_external`.

| New field | Source |
| --- | --- |
| `is_forced` | `IsForced` |
| `is_hearing_impaired` | `IsHearingImpaired` |
| `is_text` | `IsTextSubtitleStream`, or one of the known text codecs |

A stream is **playable** when it is not a separate file, or is a text subtitle (R13). Only
playable audio and subtitle streams are listed on the page, considered by `start_tracks`, and
remembered. Positions in the page's lists count playable streams only.

## `DetailItemData` (an item; extended)

| New field | Meaning |
| --- | --- |
| `server_tracks: Option<ServerTrackDefaults>` | `DefaultAudioStreamIndex` and `DefaultSubtitleStreamIndex` of the media source whose `Id` is the item's, else of the first. `None` when the response had no media sources (items in lists). |

`DetailItemData.streams` is empty for items loaded with the short field list (a collection's items).
Playback then takes the streams from the `PlaybackInfo` response, before anything else uses them.

## Track choice (`StoredPlaybackPreference`, extended)

One record per movie or show in `settings.json`, see [contracts/settings-file.md](contracts/settings-file.md).

- **Audio part**: language, name, place among equal ones. Absent when language and name are missing.
- **Subtitle part**: "off", or language, name, forced, hard of hearing, place among equal ones. Absent when not off and both
  language and name are missing.

Rules:

- A pick replaces its own part and leaves the other part alone (FR-007).
- Picking a subtitle clears "off"; picking "off" clears the subtitle's description.
- Only picks write it (FR-007, FR-016).

Key: `movie:<id>` for a movie, `series:<id>` for an episode (fallbacks as today: `season:`, `item:`).

In memory: `AppState.track_choices: HashMap<String, StoredPlaybackPreference>`. Loaded at launch, kept
at sign-out like the grid settings.

## `StartTracks` (new, `features/tracks.rs`)

| Field | Meaning |
| --- | --- |
| `audio: Option<i32>` | Stream number; `None` when the title has no audio stream |
| `subtitle: Option<i32>` | Stream number; `None` means off |

Computed by `start_tracks(streams, choice, server)`; never stored.

| Part | 1. Stored choice | 2. Server | 3. File |
| --- | --- | --- | --- |
| Audio | best match | its number, if it is a playable audio stream | flagged default, else first that is not a commentary, else first |
| Subtitle | "off" → off; best match; a forced choice without a match → off | its number, if it is a playable subtitle stream | off |

**Kind.** For audio: commentary or not. For subtitles: commentary, forced, hard of hearing. The server's
flags for forced and hard of hearing are ignored for audio, because the audio part does not store them.

**Name.** `DisplayTitle` without its ` - Default` segment, compared without regard to case. The server
adds that segment to whichever track is the default, so it says nothing about which track it is.

**Best match.** A candidate has the chosen language, or has no language and an equal name. A choice
without a language matches by equal name only. Left out: a commentary for a choice that is not one, and
a subtitle that is not forced for a forced choice. Of two candidates the better one is decided by the
first difference in:

1. matched by language rather than by name only
2. commentary equal
3. forced equal, then hard of hearing equal (subtitles only)
4. variant: equal, then one unknown, then different
5. equal name
6. equal place (only between two candidates that both have an equal name)
7. flagged as default
8. lower position

The place counts from 0 among the title's playable streams of the same type with equal language, name
and kind. A missing place reads as 0.

**Commentary in the fallbacks.** Only when a choice is stored for this part and it is not a commentary:
for audio, steps 2 and 3 pass over commentaries as long as the title has another audio stream; for
subtitles, step 2 passes over them and the result is off.

## `ReportedTracks` (new, `features/progress.rs`)

| Field | Meaning |
| --- | --- |
| `audio: Option<i32>` | Stream number; `None` = not known, left out of the report |
| `subtitle: Option<i32>` | Stream number, `-1` for off; `None` = not known, left out |

Held by `PlaybackReporter`. Set at `begin` from the start tracks, changed by a pick, copied into every
`ProgressReport`. They follow the decision and the picks, not mpv's events: a subtitle still being
fetched is already reported, and mpv's own selection while a file opens never is. When fetching the
start subtitle fails and nothing was picked since, `subtitle` becomes `-1` and is reported.

## Life of a pick

```text
pick (page or player)
 ├─ AppState.track_choices changed          at once, under the state lock
 ├─ mpv told to switch                      player only
 ├─ reporter → progress report queued       player only
 └─ background: settings.json written       record read again inside the store's lock
        └─ failed → toast; the choice stays in memory
```
