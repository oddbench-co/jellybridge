# Research: Remember and Report Audio and Subtitle Choices

What was checked before designing, and what was decided. Server facts come from the Jellyfin sources
(tags `v10.10.7`, `v10.11.5` and `master`) and from read-only requests to a 12.4 server.

## R1. Why a choice made in the player is lost

**Finding.** The page stores Jellyfin's description of a track, the player stores mpv's. Jellyfin says
`eng`, mpv says what the file says: `en`, `en-US`. The stored value is compared as text, so `en` never
equals `eng` and the choice is ignored. The names differ too (`English - SUBRIP` against `English`). This concerns the
tracks inside the file; subtitle files are handed to mpv with Jellyfin's own language and name. Settings
files from real use contain such records.

**Decision.** Store Jellyfin's description in both places, taken from the item's stream list by the
stream's number. Compare languages by meaning (R4), so the records already on disk start to work.

**Alternatives.** Translating mpv's language on saving only: leaves the names different and old records
broken. Storing the stream number: numbers differ between episodes.

## R2. Why the page and the player can disagree

**Finding.** Two copies of the rule. Without a stored choice the page marks the stream flagged as
default, while the player uses the server's `DefaultAudioStreamIndex` / `DefaultSubtitleStreamIndex`,
which follow the viewer's language settings and what the server remembers.
`GET Users/{id}/Items/{id}` already returns those two numbers in `MediaSources[0]`, with the fields
requested today. The page ignores them. A title with several versions has several sources; the one whose
`Id` is the item's own describes the streams the page lists.

**Decision.** One pure function decides, from the item's streams, the stored choice and the server's
defaults. The item carries the defaults it was loaded with, so the page and the Play that follows
decide from the same input. Items from lists (next episode, a card's episode list) carry none; for
them the defaults come from `PlaybackInfo`, as now.

Some list items lack the streams as well: a collection's card plays an item that was loaded without
them. The `PlaybackInfo` response carries the streams with the same numbers, so an item without streams
takes them from there. No request is added.

**Alternatives.** Handing the page's two numbers to the player: a second path beside the rule, and
nothing to hand over for cards and the next episode.

## R3. Why the selectors can show another title's tracks

**Finding.** `AppState.detail_tracks` is computed only when a page is loaded. Back restores a page and a
refresh replaces it without recomputing, so the selectors keep the numbers of the page left last, and
a choice made in the player is not shown.

**Decision.** Remove that state. The selection is derived each time the page's view model is built,
which happens on load, Back, refresh and leaving the player, and not per frame.

**Alternatives.** Recomputing at each of those places: one forgotten place is the bug we have now.

## R4. Comparing languages

**Finding.** Seen in one library and its settings: `eng`, `en`, `en-US`, `deu`, `nor` and `nob`. Files
also carry the older three-letter codes (`ger`, `fre`, `chi`) and withdrawn ones (`iw`).

**Decision.** A small module turns a tag into a three-letter code plus an optional variant (`US`,
`BR`, `Hant`). It holds one table of the 183 two-letter codes and the 20 older three-letter codes,
generated from ISO 639-2 (Debian `iso-codes`), plus `iw`, `in`, `ji`, `mo` and `nob` → `nor`. `und`,
`mis`, `mul`, `zxx` and empty mean "no language".

**Alternatives.** A crate (`isolang`, `icu`): 7,900 languages and new dependencies for a two-column
table. Matching the first two letters: wrong for `ger`/`deu`, `est`/`spa` (`es`), `swe`/`swa` (`sw`).

## R5. Which of several tracks in the language

**Finding.** In a library of 541 titles, 345 have several subtitle tracks in one language; 116 tracks
are forced and 230 for the hard of hearing by the server's flags, and 25 and 308 more only by their
name. jellyfin-web ranks by codec, position, name and language
and does not know about forced tracks.

**Decision.** Language decides whether a track is a candidate; then compare, in this order: language
rather than name match, commentary, forced and hard of hearing (subtitles only), variant, equal name,
place among equal ones, default flag, position. "Place among equal ones" is needed because two tracks
can agree in everything else, and without it the first would always win over a picked second. Forced and
hard of hearing come from the server's flags, or from words in the track's name
("Forced", "SDH", "CC", "Hearing Impaired"), because files are often labelled only there. Commentary
comes from the name. The two flags and the place are added to the stored record; records without them use
the name and place 0. The server puts "Default" into the name of whichever track is the default (seen as
`English - AAC - Mono - Default`), so that word is left out when names are compared.

## R6. What the server does with reported tracks

**Finding.** The server stores the numbers only from `Sessions/Playing/Progress`, and only while the
user's `RememberAudioSelections` / `RememberSubtitleSelections` are on. `Sessions/Playing` sets only
what the dashboard shows. `Stopped` has no such fields. Up to 10.11 a progress report **without**
numbers sets the remembered ones to null; 12 ignores missing numbers. JellyBridge sends none, so on a
supported version (10.11) every playback erases what the server remembered. "Off" is `-1`; missing does not mean off.

**Decision.** Send `AudioStreamIndex` and `SubtitleStreamIndex` in start and progress reports, `-1` for
off. On a change send a progress report at once. It carries the same `EventName` as every other one
(`timeupdate`, or `pause` while paused). jellyfin-web waits for the next regular report unless the stream
restarts; reporting at once is what the owner asked for.

## R7. Order of reports

**Finding.** Each report is its own task, so two can overtake each other. Stepping quickly through
tracks with `A` or `C` would leave the server with whichever arrived last, and a progress report that
arrives after the stop report reopens the session.

**Decision.** One task sends reports in order from a line of waiting ones. A new progress report replaces
one of the same playback that is still waiting, so behind a slow server the line does not grow while a
video plays (a channel would keep every outdated report until its turn). Each waiting report carries its
API client, so the stop report of a sign-out is still sent. Deciding on a report and lining it up happen
under one lock: otherwise a position event on mpv's thread could line up an older track after a pick made
on the UI thread. Nothing is sent while the lock is held. A report request gets ten seconds in total, so a
stuck one does not hold up the stop report behind it for the client's usual thirty.

**Alternatives.** A lock held while sending: tasks do not take it in the order they were started.

## R8. Which number belongs to a track in the player

**Finding.** Embedded tracks carry their Jellyfin number already (`jellyfin_stream_index`). Subtitles
added as files carry none and are matched by name, which fails when two files have the same name.

**Decision.** The worker remembers the number of each file it adds and reports it with the track. The
menus match by number only.

**Finding.** A subtitle is checked against the current playback before it is downloaded, not after, and
the command that adds it does not say which file it is for. One that arrives after the next episode has
begun loading is added to that episode.

**Decision.** `AddSubtitle` names the stream address it belongs to, which is unique per playback; the
worker drops it when another file has been loaded since.

**Finding.** When the wanted subtitle is not in the file, the worker leaves mpv's own selection alone,
and mpv selects a default subtitle by itself.

**Decision.** Not found means off until it arrives.

## R9. Embedded text subtitles are downloaded although mpv has them

**Finding.** The device profile asks for text subtitles as "External", so the server marks embedded
ones that way too: 141 of 141 in a sample of 12 titles. JellyBridge downloads each, and the server runs
ffmpeg over the whole file for each. If the wanted subtitle is one of them, the downloaded copy is
switched on when it arrives, the menu lists the embedded one, and so marks "Off" while subtitles show.
The menu has left these copies out since they were found to be duplicates.

**Decision.** Download only subtitles that are files beside the video (`IsExternal`). Embedded ones are
played from the stream, at once.

**Alternatives.** Mapping the copy's id back to the embedded track: keeps the wasted ffmpeg passes and
the delay before the subtitle appears.

## R10. Saving without losing a change

**Finding.** Each save reads the whole settings file, changes one part and writes it. Two at the same
time lose one of the changes, and Play reads the file while the save may still be running.

**Decision.** The choices live in memory (`AppState`), loaded with the other settings at launch. A pick
changes memory first; the page and Play read memory. A background task then writes the record. The
store does its read-change-write under its own lock and asks for the record's current value inside it,
so the last write always holds the last pick, in any order. The UI thread never takes that lock.
Play and page loading lose a file read.

## R11. Tracks of the previous episode

**Finding.** Between two episodes the player keeps the old track list until mpv reports the new one. A
pick in that moment would send the old file's track id to the new file.

**Decision.** The list, the menus and an open menu are cleared as soon as another item is asked for from
within the player, and again when it takes over. A pick for which no track is listed does nothing.

## R12. Testing without touching a real account

**Finding.** Reports move resume points. Test runs switch reports off, so they cannot prove reporting.

**Decision.** A script starts a throwaway Jellyfin server in a container with generated videos: a show
with three episodes in two seasons and a movie, with several languages, forced and hard-of-hearing
subtitles, a commentary and subtitle files. It runs on both versions the README supports: 10.11, where
missing numbers erase, and 12.

## R13. Tracks the player cannot play

**Finding.** mpv gets the video file itself, and text subtitle files are added to it. Audio files and
picture-based subtitle files (`sup`, `idx`) beside the video are never handed to it. The page lists them
all the same, and a choice of one plays something else.

**Decision.** One predicate says which streams are playable: everything inside the file, and text
subtitles beside it. Text is recognised by the server's flag or by the codec, in one function that the
subtitle download uses too. The page's lists and the decision use the predicate; the player's menus list
only what mpv has anyway. This is a
deliberate difference from jellyfin-web, which has the server convert the stream to include them.

**Alternatives.** Adding such files to mpv (`audio-add`): the server has no direct address for an audio
file beside the video; a feature of its own.
