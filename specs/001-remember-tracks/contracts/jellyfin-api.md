# Contract: Jellyfin server

## Read: the server's tracks for this viewer

`GET Users/{userId}/Items/{itemId}` (existing request, same fields):

- `DefaultAudioStreamIndex`, `DefaultSubtitleStreamIndex` of the entry of `MediaSources` whose `Id` is
  the item's id, else of the first: numbers, may be missing. Negative or missing: none.
- `MediaStreams[].IsForced`, `IsHearingImpaired`, `IsTextSubtitleStream`: booleans, missing means false.

`POST Items/{itemId}/PlaybackInfo`: the request is unchanged. The audio and subtitle streams of the
chosen source are read with the same fields as above (`Index`, `Type`, `Language`, `DisplayTitle`,
`Codec`, `Channels`, `IsDefault`, `IsForced`, `IsHearingImpaired`, `IsExternal`, `IsTextSubtitleStream`)
and used for items that were loaded without streams.

## Write: reports

`POST Sessions/Playing` and `POST Sessions/Playing/Progress` gain:

| Field | Value |
| --- | --- |
| `AudioStreamIndex` | The number of the audio stream in use. Left out when not known. |
| `SubtitleStreamIndex` | The number of the subtitle stream in use, `-1` when subtitles are off. Left out when not known. |

`POST Sessions/Playing/Stopped`: unchanged; it has no such fields.

When:

- start, with the tracks playback starts with;
- every regular progress report, pause and resume;
- a progress report at once after a pick in the player. It restarts the ten-second interval.

A report that fails is logged and not sent again; the next one carries the current tracks.

Order: reports of one app reach the server one after another, in the order they arose. A waiting
progress report is replaced by the next one for the same playback. Start and stop
reports are never dropped.

`JELLYBRIDGE_NO_PLAYBACK_REPORTS` still switches all of them off.
