# Feature Specification: Remember and Report Audio and Subtitle Choices

**Feature Branch**: `001-remember-tracks`

**Created**: 2026-12-26

**Status**: Analyzed in four rounds, ready to implement

**Input**: User description: "Improve the player. I want the player to use the language and subtitles
that I selected on the movie/show page. I also want the player to report the selected language and
subtitles back, and if I reopen a movie or episode, to use the same language as before. In the case
of a TV show I want the latest settings for an episode to apply automatically to all episodes of the
show."

## Clarifications

### Session 2026-12-26

- Q: Should the page of a whole TV show get Audio and Subtitles selectors? → A: No. The show and
  season pages stay as jellyfin-web draws them. The choice is made on any episode page or in the
  player, and applies to every episode of the show.
- Q: If another device changed the tracks of the same title later, which choice wins? → A:
  JellyBridge's own last choice always wins. The server's remembered track is used only for titles
  where nothing was ever chosen in JellyBridge.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - The player plays what the page shows (Priority: P1)

A viewer opens a movie or an episode. The page shows an Audio and a Subtitles selection. The viewer
changes one, or leaves both as they are, and presses Play. The player starts with exactly the audio
and subtitles the page showed.

**Why this priority**: This is the first thing asked for, and the base of the rest: if the page and
the player disagree, no memory of choices can be trusted. Today they can disagree, because the page
and the player work out the starting tracks by different rules.

**Independent Test**: Open a movie with several audio and subtitle tracks, compare the page's
selection with the player's menus after Play, once untouched and once after changing each selector.

**Acceptance Scenarios**:

1. **Given** a movie page where nothing was ever chosen, **When** the viewer presses Play without
   touching the selectors, **Then** the player's Audio and Subtitles menus mark the same tracks the
   page showed.
2. **Given** a movie page, **When** the viewer picks another audio track and presses Play at once,
   **Then** the picked audio plays from the first moment of sound.
3. **Given** a movie page, **When** the viewer picks a subtitle track and presses Play, **Then** that
   subtitle is shown; if it must first be fetched from the server, playback starts without waiting
   and the subtitle appears as soon as it arrives.
4. **Given** a movie page showing a subtitle track, **When** the viewer picks "Off" and presses Play,
   **Then** no subtitles are shown.
5. **Given** a viewer who changed only the audio, **When** they press Play, **Then** the subtitles
   are the ones the page showed, and the subtitle selection is not recorded as a choice of theirs.

---

### User Story 2 - A reopened movie keeps its tracks (Priority: P1)

A viewer changes the audio or the subtitles, on the page or while watching. When they open that movie
again, later the same evening or a week and an app restart later, the same tracks are selected.

**Why this priority**: Asked for directly. Today a choice made while watching is often lost, because
it is written down in a form that the next start does not recognise.

**Independent Test**: Change both tracks in the player, leave, look at the movie's page, restart the
app, open the movie and play it.

**Acceptance Scenarios**:

1. **Given** a movie playing with English audio, **When** the viewer switches to Finnish in the
   player and leaves, **Then** the movie's page shows Finnish selected without being reopened.
2. **Given** that choice, **When** the app is restarted and the movie is played from its page, a Home
   card or a library card, **Then** Finnish plays.
3. **Given** subtitles turned off in the player, **When** the movie is reopened, **Then** they are
   off, even if the server would turn them on by default.
4. **Given** both audio and subtitles changed in quick succession, **When** the movie is reopened,
   **Then** both changes are in effect.
5. **Given** choices saved by an earlier version of the app, **When** the viewer updates, **Then**
   those choices are in effect, including ones the earlier version saved but failed to apply.

---

### User Story 3 - One choice for a whole show (Priority: P1)

A viewer watching a show switches to Japanese audio with English subtitles on one episode. Every
other episode of the show, earlier or later, in any season, then starts that way, without touching
anything again. The latest choice on any episode is the one that counts.

**Why this priority**: Asked for directly, and shows are where repeating a choice hurts most.

**Independent Test**: Change tracks on one episode, let the next one start by itself, then open an
episode of another season from its page.

**Acceptance Scenarios**:

1. **Given** Japanese audio and English subtitles chosen on episode 1, **When** episode 2 starts by
   itself, by the Next button, or from any page or card, **Then** it plays in Japanese with English
   subtitles.
2. **Given** that show choice, **When** the viewer opens the page of any other episode of the show,
   **Then** its selectors show Japanese and English before Play is pressed.
3. **Given** that show choice, **When** the viewer switches to English audio on episode 5 and then
   opens episode 1 again, **Then** episode 1 starts in English: the latest choice wins.
4. **Given** an episode that has no Japanese audio, **When** it plays, **Then** it uses its default
   audio, and the next episode that has Japanese plays in Japanese again.
5. **Given** episodes with several English subtitle tracks (full, forced, for the hard of hearing) in
   differing order, **When** the viewer chose the full one, **Then** each episode uses its full one.
6. **Given** subtitles turned off on one episode, **When** another episode of the show plays,
   **Then** its subtitles are off.

---

### User Story 4 - The server knows what is playing (Priority: P2)

While something plays, the Jellyfin server is told which audio and subtitles are in use. Its dashboard
shows them, and the viewer's other Jellyfin apps pick up the same tracks for that title.

**Why this priority**: Asked for directly. It comes after the first three because they give the
result inside JellyBridge without it. It also stops harm: today, on some server versions, playing a
title in JellyBridge erases the tracks the server had remembered for it.

**Independent Test**: Play a title, change both tracks, and read the session and the title's default
tracks from the server.

**Acceptance Scenarios**:

1. **Given** a title starting to play, **When** the server's dashboard is opened, **Then** it lists
   the audio and subtitle tracks that JellyBridge is playing.
2. **Given** a title playing, **When** the viewer switches audio or subtitles, **Then** the server
   knows the new track within two seconds, without waiting for the regular progress report.
3. **Given** subtitles off, **When** progress is reported, **Then** the report says explicitly that
   there are none, so that the server does not keep an earlier subtitle.
4. **Given** a movie never chosen for in JellyBridge, **When** its tracks were last changed in another
   Jellyfin app, **Then** JellyBridge's page shows, and its player uses, those tracks.

### Edge Cases

- **Language written differently.** Files and the server name the same language in different ways
  (`en`, `eng`, `en-US`; `ger`, `deu`). They count as the same language.
- **Regional variants.** With "Portuguese (Brazil)" and "Portuguese (Portugal)" both present, the
  variant that was chosen is used; if only the other exists, it is used.
- **Tracks without a language.** A track with no known language is recognised by its name.
- **Chosen language missing.** The default track is used, and the stored choice is left untouched.
- **Forced subtitles chosen, none in this episode.** Subtitles stay off for that episode. Full
  subtitles are not switched on in their place.
- **Commentary.** A commentary track is not picked for a viewer who chose a normal track in the same
  language, even if it comes first in the file or is the only one in that language. The default that is
  used instead is not a commentary either, unless the title has no other audio.
- **Subtitle still arriving when the viewer picks another.** The late one does not replace the pick.
- **Play right after a pick, or two picks in quick succession.** The latest picks are the ones used
  and saved.
- **Back, or a silent refresh of the page.** The selectors always belong to the title on the page.
- **The choice cannot be saved** (disk full, no permission). It still applies until the app closes,
  and the viewer is told that it could not be saved. Playback goes on.
- **The server cannot be reached for a report.** Playback goes on; the next report carries the
  current tracks.
- **A title with one audio track or no subtitles.** It behaves as today, and never creates a choice.
- **Text subtitle files beside the video.** They can be chosen, remembered and reported like the tracks
  inside the video, also when two of them have the same name.
- **Tracks JellyBridge cannot play.** Audio files and picture-based subtitle files beside the video are
  not played today. They are not offered on the page and never selected automatically.
- **Two tracks that look the same** (same language, name and kind). The one that was picked is the one
  used, also after a restart.
- **The chosen subtitle cannot be fetched.** Playback goes on without it, the player marks "Off", the
  server is told that there are none, and the stored choice stays.
- **While the chosen subtitle is being fetched**, no other subtitle shows in its place.
- **A subtitle that arrives after the next episode has started** is not added to that episode.

## Requirements *(mandatory)*

### Functional Requirements

**Choosing**

- **FR-001**: The page of a movie or episode MUST show as selected exactly the audio and subtitles
  that Play would start with.
- **FR-002**: The player MUST start with the tracks selected on the page at the moment Play was
  pressed, including a selection made immediately before.
- **FR-003**: The starting tracks MUST be decided separately for audio and for subtitles, in this
  order: (1) the viewer's stored choice in JellyBridge for the movie or the show, if this title has a
  matching track; (2) the server's track for this viewer, which includes what the server remembers;
  (3) for audio, the track the file marks as default, else its first that is not a commentary, else its
  first; for subtitles, off.
- **FR-004**: Every way to start playback (page, card, queue, Next, Previous, automatic next episode,
  replay) MUST use the same decision.
- **FR-005**: The page MUST offer, and the decision MUST consider, only tracks that JellyBridge can
  play.

**Remembering**

- **FR-006**: A choice made by the viewer, on a movie or episode page or in the player (menu or
  keyboard), MUST be stored and MUST survive a restart of the app.
- **FR-007**: Only what the viewer picked MUST be stored: picking an audio track MUST NOT store a
  subtitle choice, and the other way round. A track selected automatically MUST NOT be stored.
- **FR-008**: "Subtitles off" MUST be storable as a choice of its own.
- **FR-009**: A choice made on an episode MUST be stored for its show, replace the show's earlier
  choice of the same kind (audio or subtitles), and apply to every episode of the show in all
  seasons, including specials.
- **FR-010**: Several choices in quick succession MUST all take effect, the latest one winning for
  each kind.
- **FR-011**: Choices stored by earlier versions MUST keep working, with no action by the viewer.
- **FR-012**: When a choice cannot be saved, it MUST still apply until the app closes, and the viewer
  MUST be told in plain words. Playback MUST NOT be interrupted.

**Matching a choice to a title's tracks**

- **FR-013**: A stored choice with a language MUST match only tracks in that language, whichever way
  the language is written. A track without a language MAY match by an equal name.
- **FR-014**: Among several matching tracks the one MUST be used that is closest to the chosen one,
  compared in this order: found by its language rather than by its name only, both or neither a
  commentary, for subtitles both or neither forced and both or neither for the hard of hearing, same
  regional variant, same name, same place among tracks that look the same, marked as default, first in
  the file. A track's kind is known from the server or from its name (for example "SDH" or "Forced"),
  because many files state it only there. The word that marks a default track is not part of its name.
- **FR-015**: A choice of forced subtitles MUST NOT switch on subtitles that are not forced; if the
  title has no forced track in that language, subtitles MUST be off. A choice of a track that is not a
  commentary MUST NOT match a commentary.
- **FR-016**: A choice without a matching track in one episode MUST remain stored unchanged.

**Showing**

- **FR-017**: After leaving the player, going back, or a refresh, the page's selectors MUST show the
  current decision for the title on that page.
- **FR-018**: A track the viewer picks while watching MUST NOT be replaced by a subtitle that arrives
  later.
- **FR-019**: The pages of shows and seasons MUST stay without track selectors.

**Reporting**

- **FR-020**: Every start and progress report to the server MUST carry the audio and subtitle tracks
  in use, with an explicit "none" when subtitles are off. A subtitle that is still being fetched counts
  as in use until fetching it fails. A track that is not known MUST be left out.
- **FR-021**: A change of track during playback MUST be reported at once, not with the next regular
  progress report.
- **FR-022**: A report MUST name a track by the server's own numbering, also for titles with subtitle
  or audio files beside the video.
- **FR-023**: A failed report MUST NOT affect playback.
- **FR-024**: Reports MUST reach the server in the order in which things happened, so that the last
  choice is the one it keeps.

**Performance**

- **FR-025**: Choosing a track MUST take effect on screen in the next frame. Saving and reporting MUST
  happen in the background.
- **FR-026**: The time from Play to the first picture, the launch time and the memory in use MUST NOT
  get worse. Opening a page MUST NOT need an additional request or file access.

### Key Entities

- **Pick**: The act of selecting a track, or "off", on a page or in the player.
- **Track choice**: What is stored after a pick, for one movie or one show. Holds an audio part and
  a subtitle part, each of which can be absent. Each part describes the track (language, name, kind)
  rather than its number, because numbers differ between episodes. The subtitle part can also be "off".
- **Track**: One audio or subtitle stream of a title, with the server's number, language, name, kind,
  whether it is the file's default, and whether it is a separate file.
- **Server's track for the viewer**: The audio and subtitle track the server would start this title
  with: what it remembers for the title, else the viewer's language settings on the server.
- **Playback report**: What JellyBridge tells the server while playing; gains the tracks in use.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: In 100 % of starts, the tracks marked in the player are the ones the page showed when
  Play was pressed. A subtitle that must be fetched is marked when it arrives.
- **SC-002**: After one choice on one episode, every other episode of that show with a matching track
  starts with it: no further selections needed for the rest of the show.
- **SC-003**: Every choice stored by earlier versions for which the title has a matching track (FR-013
  to FR-015) is applied after the update, including those that were ignored before.
- **SC-004**: The server lists the tracks actually playing within 2 seconds of the start of playback or
  of a change.
- **SC-005**: Playing a title in JellyBridge never leaves the server without a remembered track where it
  had one: it is only ever replaced by the track that JellyBridge plays.
- **SC-006**: Play to first picture, launch time and memory use stay within the normal variation of runs
  made before the change on the same machine.

## Assumptions

- Choices are stored on this computer, as today. Sharing the show-wide choice between computers is out
  of scope: the server can remember tracks for single titles only.
- The server's own switches "Set audio/subtitle track based on previous item" control what the server
  remembers. They do not turn off JellyBridge's own memory of an explicit choice.
- Choices are kept per title and not per signed-in person, as today.
- Titles with several versions (for example a 4K and a 1080p file) keep today's behaviour: the version
  is picked as now, and the page lists the tracks of the title's main version.
- Stored choices need no limit: there is one small record per movie or show for which the viewer picked
  something by hand (76 records take 18 KB after two months of use).
- Going back to "no choice" for a title is not offered; the viewer picks the track they want instead.
