# Contract: stored choices in `settings.json`

`~/.config/jellybridge/settings.json`, object `playbackPreferences`, one entry per title. Extends the
existing shape; every field may be missing.

```json
{
  "playbackPreferences": {
    "series:0f3a": {
      "audioLanguage": "jpn",
      "audioTitle": "Japanese - AAC - Stereo",
      "subtitleLanguage": "eng",
      "subtitleTitle": "English - SUBRIP",
      "subtitleForced": false,
      "subtitleHearingImpaired": false,
      "subtitlesDisabled": false
    }
  }
}
```

| Field | Change | Meaning |
| --- | --- | --- |
| `audioLanguage`, `audioTitle` | same | Jellyfin's `Language` and `DisplayTitle` of the picked track |
| `subtitleLanguage`, `subtitleTitle` | same | The same for subtitles |
| `subtitlesDisabled` | same | The viewer picked "Off" |
| `subtitleForced`, `subtitleHearingImpaired` | new, left out when not known | The picked track's kind |
| `audioPlace`, `subtitlePlace` | new, left out when 0 | Which of several otherwise equal tracks was picked, from 0 |

- **Reading old files**: records without the new fields work; the kind is read from the name. Languages
  in any form (`en`, `eng`, `en-US`) are understood.
- **An older app reading a new file**: ignores the new fields.
- **Unrelated content** of the file is kept, as today. The file mode stays 0600.
