//! Which audio and subtitle track a title starts with, and what is remembered
//! of the viewer's picks.
//!
//! The item page and every way of starting playback ask [`start_tracks`], so
//! what the page shows as selected is what plays. A pick is remembered as a
//! description (language, name, kind) and not as a stream number, because
//! numbers differ between the episodes of a show.

use std::cmp::Reverse;
use std::collections::HashMap;

use crate::app::{AppContext, AppState};
use crate::features::detail::{DetailItemData, DetailKind, StreamData};
use crate::features::language::LanguageTag;
use crate::services::playback::ServerTrackDefaults;
use crate::services::session::StoredPlaybackPreference;
use crate::ui;

/// What the viewer chose, by [`choice_key`].
pub type TrackChoices = HashMap<String, StoredPlaybackPreference>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackType {
    Audio,
    Subtitle,
}

/// The streams a title starts with, by Jellyfin's stream index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartTracks {
    /// `None` when the title has no audio.
    pub audio: Option<i32>,
    /// `None` means off.
    pub subtitle: Option<i32>,
}

/// A track the viewer picked, by Jellyfin's stream index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackPick {
    Audio(i32),
    /// `None` is "Off".
    Subtitle(Option<i32>),
}

/// Under which name a title's choice is kept: a movie's own, and for an
/// episode its show's, so one choice serves every episode.
pub fn choice_key(item: &DetailItemData) -> String {
    match item.kind {
        DetailKind::Episode => {
            if let Some(id) = item.series_id.as_ref() {
                format!("series:{id}")
            } else if let Some(id) = item.season_id.as_ref() {
                format!("season:{id}")
            } else if let Some(id) = item.parent_id.as_ref() {
                format!("item:{id}")
            } else {
                format!("item:{}", item.id)
            }
        }
        DetailKind::Movie => format!("movie:{}", item.id),
        _ => format!("item:{}", item.id),
    }
}

/// The streams of one type the player can play. mpv gets the video file
/// itself, and text subtitle files are added to it; audio files and
/// picture-based subtitle files beside the video never reach it.
pub fn playable(streams: &[StreamData], kind: TrackType) -> impl Iterator<Item = &StreamData> {
    streams.iter().filter(move |stream| match kind {
        TrackType::Audio => stream.kind.eq_ignore_ascii_case("audio") && !stream.is_external,
        TrackType::Subtitle => {
            stream.kind.eq_ignore_ascii_case("subtitle") && (!stream.is_external || stream.is_text)
        }
    })
}

/// The tracks a title starts with: for each type the viewer's own choice if
/// the title has a matching track, else the server's for this viewer (which
/// includes what the server remembers), else the file's default for audio
/// and none for subtitles.
pub fn start_tracks(
    streams: &[StreamData],
    choice: Option<&StoredPlaybackPreference>,
    server: Option<ServerTrackDefaults>,
) -> StartTracks {
    let server = server.unwrap_or_default();
    StartTracks {
        audio: start_audio(streams, choice, server.audio),
        subtitle: start_subtitle(streams, choice, server.subtitle),
    }
}

fn start_audio(
    streams: &[StreamData],
    choice: Option<&StoredPlaybackPreference>,
    server: Option<i32>,
) -> Option<i32> {
    let all = playable(streams, TrackType::Audio).collect::<Vec<_>>();
    let wish = choice.and_then(Wish::audio);
    if let Some(stream) = wish.as_ref().and_then(|wish| wish.best(&all)) {
        return Some(stream.index);
    }
    let is_commentary = |stream: &&&StreamData| Traits::of(stream).commentary;
    // Someone who chose a normal track does not get a commentary because
    // their language is missing here.
    let mut pool = all.clone();
    if wish.is_some_and(|wish| !wish.traits.commentary) {
        pool.retain(|stream| !is_commentary(&stream));
        if pool.is_empty() {
            pool = all;
        }
    }
    pool.iter()
        .find(|stream| Some(stream.index) == server)
        .or_else(|| pool.iter().find(|stream| stream.is_default))
        .or_else(|| pool.iter().find(|stream| !is_commentary(stream)))
        .or_else(|| pool.first())
        .map(|stream| stream.index)
}

fn start_subtitle(
    streams: &[StreamData],
    choice: Option<&StoredPlaybackPreference>,
    server: Option<i32>,
) -> Option<i32> {
    if choice.is_some_and(|choice| choice.subtitles_disabled) {
        return None;
    }
    let all = playable(streams, TrackType::Subtitle).collect::<Vec<_>>();
    let wish = choice.and_then(Wish::subtitle);
    if let Some(wish) = &wish {
        if let Some(stream) = wish.best(&all) {
            return Some(stream.index);
        }
        // Whoever wants only the forced lines wants none rather than all.
        if wish.traits.forced {
            return None;
        }
    }
    let no_commentary = wish.is_some_and(|wish| !wish.traits.commentary);
    all.into_iter()
        .find(|stream| Some(stream.index) == server)
        .filter(|stream| !(no_commentary && Traits::of(stream).commentary))
        .map(|stream| stream.index)
}

/// Writes a pick into `choices`, leaving the other type's choice alone, and
/// returns the key that changed. `None` when the title has no such stream:
/// then there is nothing to describe, and nothing is remembered.
pub fn remember(
    choices: &mut TrackChoices,
    item: &DetailItemData,
    pick: TrackPick,
) -> Option<String> {
    let find = |kind, index| {
        let streams = playable(&item.streams, kind).collect::<Vec<_>>();
        let position = streams.iter().position(|stream| stream.index == index)?;
        Some((streams[position], place_of(&streams, position)))
    };
    let picked = match pick {
        TrackPick::Audio(index) => Some(find(TrackType::Audio, index)?),
        TrackPick::Subtitle(Some(index)) => Some(find(TrackType::Subtitle, index)?),
        TrackPick::Subtitle(None) => None,
    };
    let key = choice_key(item);
    let choice = choices.entry(key.clone()).or_default();
    let language = picked.and_then(|(stream, _)| clean(&stream.language));
    let title = picked.and_then(|(stream, _)| clean(&stream.title));
    let place = picked.map(|(_, place)| place).filter(|place| *place > 0);
    match pick {
        TrackPick::Audio(_) => {
            choice.audio_language = language;
            choice.audio_title = title;
            choice.audio_place = place;
        }
        TrackPick::Subtitle(_) => {
            let traits = picked.map(|(stream, _)| Traits::of(stream));
            choice.subtitle_language = language;
            choice.subtitle_title = title;
            choice.subtitle_place = place;
            choice.subtitle_forced = traits.map(|traits| traits.forced);
            choice.subtitle_hearing_impaired = traits.map(|traits| traits.hearing_impaired);
            choice.subtitles_disabled = picked.is_none();
        }
    }
    Some(key)
}

/// Remembers a pick on the item page: entry `index` of its audio list, or of
/// its subtitle list, which starts with "Off". Returns the key that changed.
pub fn pick_on_page(state: &mut AppState, kind: TrackType, index: usize) -> Option<String> {
    let item = &state.detail.snapshot().page?.item;
    let stream_at = |position| {
        playable(&item.streams, kind)
            .nth(position)
            .map(|stream| stream.index)
    };
    let pick = match (kind, index.checked_sub(1)) {
        (TrackType::Audio, _) => TrackPick::Audio(stream_at(index)?),
        (TrackType::Subtitle, None) => TrackPick::Subtitle(None),
        (TrackType::Subtitle, Some(position)) => TrackPick::Subtitle(Some(stream_at(position)?)),
    };
    remember(&mut state.track_choices, item, pick)
}

/// Remembers a pick in the player, for the title that is playing.
pub fn pick_in_player(state: &mut AppState, pick: TrackPick) -> Option<String> {
    let item = &state.now_playing.as_ref()?.item;
    remember(&mut state.track_choices, item, pick)
}

/// Writes the choice under `key` to disk behind the viewer's back. If that
/// fails the choice still holds until the app closes, and they are told.
pub fn save(context: &AppContext, key: String) {
    let ctx = context.clone();
    context.runtime.spawn_blocking(move || {
        // Read when the write's turn comes, not now: of two quick picks the
        // later one is then on disk last, whichever task runs first.
        let current = || ctx.state.lock().ok()?.track_choices.get(&key).cloned();
        if let Err(error) = ctx.settings_store.save_playback_preference(&key, current) {
            tracing::warn!(%error, "track choice could not be saved");
            ctx.ui.update(|state| {
                ui::show_toast(
                    state,
                    "Your track choice could not be saved. It applies until you close JellyBridge.",
                );
            });
        }
    });
}

pub fn clean(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// What kind of track it is, beyond its language.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Traits {
    commentary: bool,
    /// Subtitles only: foreign dialogue and signs, not every line.
    forced: bool,
    /// Subtitles only: for the hard of hearing (SDH, CC).
    hearing_impaired: bool,
}

impl Traits {
    /// The server's flags, or what the name says: many files say "SDH" or
    /// "Forced" only there.
    fn of(stream: &StreamData) -> Self {
        let named = Self::named(stream.title.as_deref().unwrap_or_default());
        if stream.kind.eq_ignore_ascii_case("audio") {
            // The flags say nothing useful about audio and are not
            // remembered for it, so they must not tell two tracks apart.
            return Self {
                commentary: named.commentary,
                ..Self::default()
            };
        }
        Self {
            commentary: named.commentary,
            forced: stream.is_forced || named.forced,
            hearing_impaired: stream.is_hearing_impaired || named.hearing_impaired,
        }
    }

    fn named(name: &str) -> Self {
        let name = name.to_lowercase();
        let words = name
            .split(|character: char| !character.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>();
        // "Non-SDH" says the opposite of "SDH".
        let says = |wanted: &str| {
            words.iter().enumerate().any(|(index, word)| {
                *word == wanted
                    && !index
                        .checked_sub(1)
                        .is_some_and(|before| matches!(words[before], "non" | "not" | "no"))
            })
        };
        Self {
            commentary: says("commentary"),
            forced: says("forced"),
            hearing_impaired: says("sdh") || says("cc") || name.contains("hearing impaired"),
        }
    }
}

/// Compared field by field, the first difference deciding: matched by
/// language, commentary, forced, hard of hearing, variant, name, place among
/// equals, default, position.
type Rank = (bool, bool, bool, bool, u8, bool, bool, bool, Reverse<usize>);

/// A remembered choice for one type of track, ready to be matched.
struct Wish {
    language: Option<LanguageTag>,
    name: Option<String>,
    traits: Traits,
    place: u32,
}

impl Wish {
    fn audio(choice: &StoredPlaybackPreference) -> Option<Self> {
        let named = Traits::named(choice.audio_title.as_deref().unwrap_or_default());
        Self::new(
            &choice.audio_language,
            &choice.audio_title,
            choice.audio_place,
            Traits {
                commentary: named.commentary,
                ..Traits::default()
            },
        )
    }

    fn subtitle(choice: &StoredPlaybackPreference) -> Option<Self> {
        let named = Traits::named(choice.subtitle_title.as_deref().unwrap_or_default());
        Self::new(
            &choice.subtitle_language,
            &choice.subtitle_title,
            choice.subtitle_place,
            Traits {
                commentary: named.commentary,
                forced: choice.subtitle_forced.unwrap_or(named.forced),
                hearing_impaired: choice
                    .subtitle_hearing_impaired
                    .unwrap_or(named.hearing_impaired),
            },
        )
    }

    /// `None` when the choice says nothing about this type of track.
    fn new(
        language: &Option<String>,
        title: &Option<String>,
        place: Option<u32>,
        traits: Traits,
    ) -> Option<Self> {
        let language = language.as_deref().and_then(LanguageTag::parse);
        let name = plain_name(title);
        (language.is_some() || name.is_some()).then_some(Self {
            language,
            name,
            traits,
            place: place.unwrap_or(0),
        })
    }

    /// The stream closest to the wish, if any is close enough to count.
    fn best<'a>(&self, streams: &[&'a StreamData]) -> Option<&'a StreamData> {
        (0..streams.len())
            .filter_map(|position| Some((self.rank(streams, position)?, streams[position])))
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, stream)| stream)
    }

    /// How close a stream is, or `None` if it is not what was wished for at
    /// all.
    fn rank(&self, streams: &[&StreamData], position: usize) -> Option<Rank> {
        let stream = streams[position];
        let traits = Traits::of(stream);
        let language = stream.language.as_deref().and_then(LanguageTag::parse);
        let same_name = self.name.is_some() && self.name == plain_name(&stream.title);
        let (by_language, variant) = match (&self.language, &language) {
            (Some(wanted), Some(language)) if wanted.same_language(language) => {
                (true, wanted.variant_match(language))
            }
            (Some(_), Some(_)) => return None,
            // One side names no language: only the name can tell.
            _ if same_name => (false, 1),
            _ => return None,
        };
        if (traits.commentary && !self.traits.commentary) || (self.traits.forced && !traits.forced)
        {
            return None;
        }
        Some((
            by_language,
            traits.commentary == self.traits.commentary,
            traits.forced == self.traits.forced,
            traits.hearing_impaired == self.traits.hearing_impaired,
            variant,
            same_name,
            same_name && place_of(streams, position) == self.place,
            stream.is_default,
            Reverse(position),
        ))
    }
}

/// Which one of several streams that look the same this is, from 0.
fn place_of(streams: &[&StreamData], position: usize) -> u32 {
    let look = |stream: &StreamData| {
        (
            stream.language.as_deref().and_then(LanguageTag::parse),
            plain_name(&stream.title),
            Traits::of(stream),
        )
    };
    let wanted = look(streams[position]);
    let before = streams[..position]
        .iter()
        .filter(|stream| look(stream) == wanted)
        .count();
    u32::try_from(before).unwrap_or(u32::MAX)
}

/// A name for comparing: without case, and without the "Default" the server
/// adds to whichever track is the default one in that file.
fn plain_name(title: &Option<String>) -> Option<String> {
    let name = title
        .as_deref()?
        .to_lowercase()
        .split(" - ")
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != "default")
        .collect::<Vec<_>>()
        .join(" - ");
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::detail::{DetailMessage, DetailPageData, DetailTarget};
    use crate::features::now_playing::NowPlaying;

    fn audio(index: i32, language: &str, title: &str) -> StreamData {
        StreamData {
            index,
            kind: "Audio".into(),
            language: clean(&Some(language.into())),
            title: clean(&Some(title.into())),
            ..StreamData::default()
        }
    }

    fn subtitle(index: i32, language: &str, title: &str) -> StreamData {
        StreamData {
            kind: "Subtitle".into(),
            is_text: true,
            ..audio(index, language, title)
        }
    }

    fn default(stream: StreamData) -> StreamData {
        StreamData {
            is_default: true,
            ..stream
        }
    }

    fn forced(stream: StreamData) -> StreamData {
        StreamData {
            is_forced: true,
            ..stream
        }
    }

    fn hearing_impaired(stream: StreamData) -> StreamData {
        StreamData {
            is_hearing_impaired: true,
            ..stream
        }
    }

    fn external(stream: StreamData) -> StreamData {
        StreamData {
            is_external: true,
            ..stream
        }
    }

    fn server(audio: i32, subtitle: i32) -> Option<ServerTrackDefaults> {
        Some(ServerTrackDefaults::new(Some(audio), Some(subtitle)))
    }

    fn chosen_audio(language: &str, title: &str) -> StoredPlaybackPreference {
        StoredPlaybackPreference {
            audio_language: clean(&Some(language.into())),
            audio_title: clean(&Some(title.into())),
            ..StoredPlaybackPreference::default()
        }
    }

    fn chosen_subtitle(language: &str, title: &str) -> StoredPlaybackPreference {
        StoredPlaybackPreference {
            subtitle_language: clean(&Some(language.into())),
            subtitle_title: clean(&Some(title.into())),
            ..StoredPlaybackPreference::default()
        }
    }

    fn audio_for(streams: &[StreamData], choice: &StoredPlaybackPreference) -> Option<i32> {
        start_tracks(streams, Some(choice), None).audio
    }

    fn subtitle_for(streams: &[StreamData], choice: &StoredPlaybackPreference) -> Option<i32> {
        start_tracks(streams, Some(choice), None).subtitle
    }

    fn movie(streams: Vec<StreamData>) -> DetailItemData {
        DetailItemData {
            streams,
            ..DetailItemData::fixture("movie-1", DetailKind::Movie)
        }
    }

    fn episode(id: &str, streams: Vec<StreamData>) -> DetailItemData {
        DetailItemData {
            series_id: Some("show-1".into()),
            streams,
            ..DetailItemData::fixture(id, DetailKind::Episode)
        }
    }

    /// Decides for `item` as the page and the player do.
    fn start(choices: &TrackChoices, item: &DetailItemData) -> (Option<i32>, Option<i32>) {
        let start = start_tracks(
            &item.streams,
            choices.get(&choice_key(item)),
            item.server_tracks,
        );
        (start.audio, start.subtitle)
    }

    #[test]
    fn one_choice_serves_a_whole_show() {
        let mut item = episode("episode-1", Vec::new());
        assert_eq!(choice_key(&item), "series:show-1");
        item.series_id = None;
        item.season_id = Some("season-1".into());
        assert_eq!(choice_key(&item), "season:season-1");
        assert_eq!(choice_key(&movie(Vec::new())), "movie:movie-1");
        assert_eq!(
            choice_key(&DetailItemData::fixture("clip", DetailKind::Video)),
            "item:clip"
        );
    }

    #[test]
    fn only_what_the_player_can_play_is_offered() {
        let pictures = StreamData {
            is_text: false,
            ..subtitle(3, "eng", "English - PGSSUB")
        };
        let streams = vec![
            external(audio(0, "eng", "Dubbed file")),
            audio(1, "jpn", "Japanese"),
            external(subtitle(2, "eng", "English file")),
            pictures.clone(),
            external(StreamData {
                index: 4,
                ..pictures
            }),
        ];
        let indexes = |kind| {
            playable(&streams, kind)
                .map(|stream| stream.index)
                .collect::<Vec<_>>()
        };
        assert_eq!(indexes(TrackType::Audio), [1]);
        assert_eq!(indexes(TrackType::Subtitle), [2, 3]);
        // The server cannot make it play one of the others either.
        let start = start_tracks(&streams, None, server(0, 4));
        assert_eq!((start.audio, start.subtitle), (Some(1), None));
    }

    #[test]
    fn without_a_choice_the_servers_tracks_are_used() {
        let streams = vec![
            default(audio(1, "eng", "English")),
            audio(2, "deu", "German"),
            default(subtitle(3, "eng", "English")),
            subtitle(4, "deu", "German"),
        ];
        // The server has applied the user's languages, their subtitle mode
        // and what it remembers; the file's flags come after it.
        let start = start_tracks(&streams, None, server(2, 4));
        assert_eq!((start.audio, start.subtitle), (Some(2), Some(4)));
        // It chose no subtitle: that is "off", not the file's default.
        let start = start_tracks(&streams, None, server(2, -1));
        assert_eq!((start.audio, start.subtitle), (Some(2), None));
        // It said nothing, or something this title does not have.
        for silent in [None, server(9, 9)] {
            let start = start_tracks(&streams, None, silent);
            assert_eq!((start.audio, start.subtitle), (Some(1), None));
        }
    }

    #[test]
    fn a_file_without_a_default_starts_with_its_first_real_audio() {
        let commentary = audio(1, "eng", "Director Commentary");
        let streams = vec![commentary.clone(), audio(2, "eng", "English")];
        assert_eq!(start_tracks(&streams, None, None).audio, Some(2));
        assert_eq!(start_tracks(&[commentary], None, None).audio, Some(1));
        assert_eq!(start_tracks(&[], None, None), StartTracks::default());
    }

    #[test]
    fn the_viewers_choice_beats_the_servers() {
        let streams = vec![
            default(audio(1, "eng", "English")),
            audio(2, "jpn", "Japanese"),
            subtitle(3, "eng", "English"),
            subtitle(4, "fin", "Finnish"),
        ];
        let mut choice = chosen_audio("jpn", "Japanese");
        choice.subtitle_language = Some("fin".into());
        let start = start_tracks(&streams, Some(&choice), server(1, 3));
        assert_eq!((start.audio, start.subtitle), (Some(2), Some(4)));
        // Each type for itself: no audio was ever chosen here.
        let choice = chosen_subtitle("fin", "Finnish");
        let start = start_tracks(&streams, Some(&choice), server(1, 3));
        assert_eq!((start.audio, start.subtitle), (Some(1), Some(4)));
        // "Off" is a choice too.
        let choice = StoredPlaybackPreference {
            subtitles_disabled: true,
            ..StoredPlaybackPreference::default()
        };
        assert_eq!(
            start_tracks(&streams, Some(&choice), server(1, 3)).subtitle,
            None
        );
    }

    /// Earlier versions stored a pick from the player in mpv's words and one
    /// from the page in Jellyfin's, without saying what kind of subtitle it
    /// was.
    #[test]
    fn choices_of_earlier_versions_still_apply() {
        let streams = vec![
            default(audio(1, "eng", "English - AAC - Stereo - Default")),
            audio(2, "jpn", "Japanese - AAC - Stereo"),
            subtitle(3, "eng", "Forced - English - SUBRIP"),
            subtitle(4, "eng", "English - SUBRIP"),
            subtitle(5, "deu", "German - SUBRIP"),
        ];
        assert_eq!(audio_for(&streams, &chosen_audio("ja", "")), Some(2));
        assert_eq!(audio_for(&streams, &chosen_audio("en", "Stereo")), Some(1));
        assert_eq!(audio_for(&streams, &chosen_audio("JPN", "5.1")), Some(2));
        assert_eq!(
            subtitle_for(&streams, &chosen_subtitle("en-US", "")),
            Some(4)
        );
        assert_eq!(subtitle_for(&streams, &chosen_subtitle("ger", "")), Some(5));
        assert_eq!(
            subtitle_for(&streams, &chosen_subtitle("en", "Forced")),
            Some(3)
        );
    }

    #[test]
    fn the_right_kind_of_subtitle_is_found_among_one_language() {
        let full = subtitle(6, "eng", "English - SUBRIP");
        let streams = vec![
            subtitle(1, "eng", "Director Commentary - English - SUBRIP"),
            forced(subtitle(2, "eng", "English - Forced - SUBRIP")),
            // The server flags these poorly; many say it only in the name.
            subtitle(4, "eng", "SDH - English - SUBRIP"),
            hearing_impaired(subtitle(5, "eng", "English - SUBRIP")),
            full.clone(),
        ];
        let pick = |stream: &StreamData| {
            let mut choices = TrackChoices::new();
            let source = movie(vec![stream.clone()]);
            remember(
                &mut choices,
                &source,
                TrackPick::Subtitle(Some(stream.index)),
            );
            choices.remove("movie:movie-1").unwrap()
        };
        assert_eq!(subtitle_for(&streams, &pick(&full)), Some(6));
        assert_eq!(
            subtitle_for(&streams, &pick(&forced(subtitle(9, "eng", "Signs")))),
            Some(2)
        );
        assert_eq!(
            subtitle_for(&streams, &pick(&subtitle(9, "eng", "English [CC]"))),
            Some(4)
        );
        assert_eq!(
            subtitle_for(&streams, &pick(&subtitle(9, "eng", "Cast Commentary"))),
            Some(1)
        );
        // Whoever wants every line rather takes the ones for the hard of
        // hearing than none.
        assert_eq!(subtitle_for(&streams[..3], &pick(&full)), Some(4));
        // "Non-SDH" is not SDH.
        assert_eq!(
            subtitle_for(&streams, &pick(&subtitle(9, "eng", "English (Non-SDH)"))),
            Some(6)
        );
    }

    #[test]
    fn forced_subtitles_are_not_replaced_by_full_ones() {
        let choice = chosen_subtitle("eng", "Forced");
        let streams = vec![subtitle(3, "eng", "English"), subtitle(4, "fin", "Finnish")];
        // Not even when the server would start them.
        for server in [None, server(-1, 3), server(-1, 4)] {
            assert_eq!(start_tracks(&streams, Some(&choice), server).subtitle, None);
        }
    }

    #[test]
    fn a_commentary_is_never_the_stand_in_for_a_normal_track() {
        let streams = vec![
            default(audio(1, "eng", "Commentary with the writers")),
            audio(2, "fin", "Finnish"),
            subtitle(3, "eng", "Commentary"),
        ];
        // Their language is only there as a commentary, which the file and
        // the server both propose.
        let mut choice = chosen_audio("eng", "English");
        choice.subtitle_language = Some("eng".into());
        let start = start_tracks(&streams, Some(&choice), server(1, 3));
        assert_eq!((start.audio, start.subtitle), (Some(2), None));
        // Nothing else to play: then it is.
        assert_eq!(audio_for(&streams[..1], &choice), Some(1));
        // Whoever chose one gets one.
        let choice = chosen_audio("eng", "Commentary with the cast");
        let streams = vec![audio(1, "eng", "English"), audio(2, "eng", "Commentary")];
        assert_eq!(audio_for(&streams, &choice), Some(2));
    }

    #[test]
    fn regional_variants_are_told_apart_but_do_not_exclude_each_other() {
        let streams = vec![
            subtitle(1, "por", "Portuguese"),
            subtitle(2, "pt-BR", "Portuguese (Brazil)"),
        ];
        assert_eq!(
            subtitle_for(&streams, &chosen_subtitle("pt-br", "")),
            Some(2)
        );
        assert_eq!(subtitle_for(&streams, &chosen_subtitle("por", "")), Some(1));
        assert_eq!(
            subtitle_for(&streams[..1], &chosen_subtitle("pt-BR", "")),
            Some(1)
        );
        assert_eq!(
            subtitle_for(&streams[1..], &chosen_subtitle("pt-PT", "")),
            Some(2)
        );
    }

    #[test]
    fn tracks_without_a_language_are_found_by_their_name() {
        let streams = vec![
            audio(1, "", "Main"),
            audio(2, "und", "Descriptive"),
            audio(3, "eng", "Descriptive"),
        ];
        assert_eq!(
            audio_for(&streams, &chosen_audio("", "descriptive")),
            Some(2)
        );
        // With a language on both sides that decides, whatever the names.
        assert_eq!(audio_for(&streams, &chosen_audio("eng", "Main")), Some(3));
        // Neither fits: as if nothing had been chosen.
        assert_eq!(audio_for(&streams, &chosen_audio("fra", "French")), Some(1));
    }

    /// The server writes "Default" into the name of whichever track is the
    /// default one, which changes from episode to episode.
    #[test]
    fn the_default_marker_is_not_part_of_a_name() {
        let choice = chosen_audio("eng", "English - AAC - Stereo - Default");
        let streams = vec![
            default(audio(1, "eng", "English - AC3 - 5.1 - Default")),
            audio(2, "eng", "English - AAC - Stereo"),
        ];
        assert_eq!(audio_for(&streams, &choice), Some(2));
    }

    /// Whatever is picked is what plays the next time, also among tracks that
    /// look the same.
    #[test]
    fn every_track_of_a_title_is_found_again_after_it_was_picked() {
        let item = movie(vec![
            external(subtitle(0, "eng", "English - SUBRIP - External")),
            external(subtitle(1, "eng", "English - SUBRIP - External")),
            external(subtitle(2, "fin", "Finnish - SUBRIP - External")),
            default(audio(4, "eng", "English - AAC - Stereo - Default")),
            audio(5, "eng", "English - AAC - Stereo"),
            forced(audio(6, "eng", "English - AAC - Stereo")),
            audio(7, "eng", "Director Commentary - English"),
            audio(8, "", ""),
            subtitle(9, "eng", "English - SUBRIP"),
            forced(subtitle(10, "eng", "English - Forced - SUBRIP")),
            forced(subtitle(11, "eng", "English - Forced - SUBRIP")),
            subtitle(12, "eng", "English - SDH - SUBRIP"),
            subtitle(13, "", "Signs"),
        ]);
        let mut choices = TrackChoices::new();
        for stream in &item.streams {
            // Nothing tells this one apart, so nothing can be remembered.
            if stream.index == 8 {
                continue;
            }
            let is_audio = stream.kind == "Audio";
            let pick = if is_audio {
                TrackPick::Audio(stream.index)
            } else {
                TrackPick::Subtitle(Some(stream.index))
            };
            assert_eq!(
                remember(&mut choices, &item, pick).as_deref(),
                Some("movie:movie-1")
            );
            let (audio, subtitle) = start(&choices, &item);
            let found = if is_audio { audio } else { subtitle };
            assert_eq!(found, Some(stream.index), "{:?}", choices["movie:movie-1"]);
        }
    }

    #[test]
    fn a_pick_changes_only_its_own_part_of_the_choice() {
        let item = movie(vec![
            audio(1, "eng", "English"),
            audio(2, "jpn", "Japanese"),
            forced(subtitle(3, "eng", "English")),
        ]);
        let mut choices = TrackChoices::new();
        remember(&mut choices, &item, TrackPick::Audio(2));
        // Nothing is said about subtitles, so those stay the server's.
        assert_eq!(choices["movie:movie-1"], chosen_audio("jpn", "Japanese"));
        remember(&mut choices, &item, TrackPick::Subtitle(Some(3)));
        let with_subtitle = StoredPlaybackPreference {
            subtitle_language: Some("eng".into()),
            subtitle_title: Some("English".into()),
            subtitle_forced: Some(true),
            subtitle_hearing_impaired: Some(false),
            ..chosen_audio("jpn", "Japanese")
        };
        assert_eq!(choices["movie:movie-1"], with_subtitle);
        remember(&mut choices, &item, TrackPick::Subtitle(None));
        assert_eq!(
            choices["movie:movie-1"],
            StoredPlaybackPreference {
                subtitles_disabled: true,
                ..chosen_audio("jpn", "Japanese")
            }
        );
        remember(&mut choices, &item, TrackPick::Subtitle(Some(3)));
        assert_eq!(choices["movie:movie-1"], with_subtitle);
        // A track the title does not have changes nothing.
        assert_eq!(remember(&mut choices, &item, TrackPick::Audio(7)), None);
        assert_eq!(choices["movie:movie-1"], with_subtitle);
        // And the other way round.
        remember(&mut choices, &item, TrackPick::Audio(1));
        assert_eq!(
            choices["movie:movie-1"],
            StoredPlaybackPreference {
                audio_language: Some("eng".into()),
                audio_title: Some("English".into()),
                ..with_subtitle
            }
        );
    }

    #[test]
    fn the_latest_pick_on_any_episode_starts_every_episode() {
        let first = episode(
            "s1e1",
            vec![
                default(audio(1, "eng", "English - AAC - Default")),
                audio(2, "jpn", "Japanese - AAC"),
                subtitle(3, "eng", "English"),
                forced(subtitle(4, "eng", "English - Forced")),
            ],
        );
        // Other numbers, another order, another default.
        let second = episode(
            "s1e2",
            vec![
                audio(1, "eng", "Writers Commentary"),
                default(audio(2, "jpn", "Japanese - AAC - Default")),
                audio(3, "eng", "English - AAC"),
                forced(subtitle(4, "eng", "English - Forced")),
                hearing_impaired(subtitle(5, "eng", "English - SDH")),
                subtitle(6, "eng", "English"),
            ],
        );
        // No Japanese, and only Finnish subtitles.
        let third = episode(
            "s2e1",
            vec![
                default(audio(1, "eng", "English - AAC - Default")),
                subtitle(2, "fin", "Finnish"),
            ],
        );
        let mut choices = TrackChoices::new();
        remember(&mut choices, &first, TrackPick::Audio(2));
        remember(&mut choices, &first, TrackPick::Subtitle(Some(3)));
        assert_eq!(start(&choices, &second), (Some(2), Some(6)));
        // What is missing falls back for this episode only: playing it does
        // not touch the choice.
        let before = choices.clone();
        assert_eq!(start(&choices, &third), (Some(1), None));
        assert_eq!(choices, before);
        assert_eq!(start(&choices, &first), (Some(2), Some(3)));

        // A later pick on another episode wins everywhere.
        remember(&mut choices, &second, TrackPick::Audio(3));
        remember(&mut choices, &second, TrackPick::Subtitle(None));
        assert_eq!(start(&choices, &first), (Some(1), None));
        assert_eq!(start(&choices, &second), (Some(3), None));
        assert_eq!(choices.len(), 1);
    }

    #[test]
    fn a_pick_on_the_page_or_in_the_player_is_remembered_for_its_title() {
        let item = movie(vec![
            external(audio(0, "deu", "German file")),
            audio(1, "eng", "English"),
            audio(2, "jpn", "Japanese"),
            subtitle(3, "eng", "English"),
        ]);
        let mut state = AppState::default();
        assert_eq!(pick_on_page(&mut state, TrackType::Audio, 0), None);
        assert_eq!(pick_in_player(&mut state, TrackPick::Audio(1)), None);

        state.detail.update(DetailMessage::Open(DetailTarget::new(
            "movie-1",
            DetailKind::Movie,
        )));
        state
            .detail
            .update(DetailMessage::Loaded(Box::new(DetailPageData {
                item: item.clone(),
                seasons: Vec::new(),
                episodes: Vec::new(),
                similar: Vec::new(),
                sections: Vec::new(),
                children_error: None,
            })));
        // The page's lists leave out what cannot be played.
        let key = Some("movie:movie-1".to_owned());
        assert_eq!(pick_on_page(&mut state, TrackType::Audio, 1), key);
        assert_eq!(pick_on_page(&mut state, TrackType::Subtitle, 1), key);
        assert_eq!(start(&state.track_choices, &item), (Some(2), Some(3)));
        assert_eq!(pick_on_page(&mut state, TrackType::Subtitle, 0), key);
        assert_eq!(start(&state.track_choices, &item), (Some(2), None));
        assert_eq!(pick_on_page(&mut state, TrackType::Audio, 2), None);
        assert_eq!(pick_on_page(&mut state, TrackType::Subtitle, 2), None);

        // The player's title may be another than the page's.
        state.now_playing = Some(NowPlaying::new(episode("s1e1", item.streams.clone())));
        assert_eq!(
            pick_in_player(&mut state, TrackPick::Subtitle(Some(3))),
            Some("series:show-1".to_owned())
        );
        assert_eq!(start(&state.track_choices, &item), (Some(2), None));
    }
}
