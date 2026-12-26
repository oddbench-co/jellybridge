use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSession {
    pub server_url: String,
    pub token: String,
    pub user_id: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSettings {
    /// Each library grid's sort and view, by page key.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub grid_settings: HashMap<String, StoredGridSettings>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub playback_preferences: HashMap<String, StoredPlaybackPreference>,
    /// Settings jellyfin-web keeps per device (its browser storage): the
    /// settings pages' device-only fields, by jellyfin-web's own key.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub device: HashMap<String, String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// How one grid is sorted and drawn, in jellyfin-web's own vocabulary
/// ("SortName", "Descending", "posterCard").
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StoredGridSettings {
    pub sort_by: String,
    pub descending: bool,
    pub view: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StoredPlaybackPreference {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_title: Option<String>,
    /// Which of several tracks that look the same, from 0; left out for the
    /// first. The same goes for `subtitle_place`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_place: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_place: Option<u32>,
    /// The kind of subtitle. Files written before these existed say it only
    /// in the title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_forced: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_hearing_impaired: Option<bool>,
    pub subtitles_disabled: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("Could not locate the user configuration directory")]
    MissingConfigDirectory,
    #[error("Refusing to use a symbolic link for session storage")]
    SymbolicLink,
    #[error("Session storage failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Could not encode the saved session: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone)]
pub struct SessionStore {
    path: PathBuf,
}

#[derive(Clone)]
pub struct SettingsStore {
    path: PathBuf,
    /// Held while one part of the file is changed: every save reads the whole
    /// file, so two at once would lose one of the changes. It is held during
    /// disk I/O, so the window's thread must never save.
    writing: Arc<Mutex<()>>,
}

impl SessionStore {
    pub fn for_current_user() -> Result<Self, SessionError> {
        let directory = config_directory()?;
        Ok(Self {
            path: directory.join("session.json"),
        })
    }

    #[cfg(test)]
    fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn load(&self) -> Result<Option<StoredSession>, SessionError> {
        let metadata = match fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if metadata.file_type().is_symlink() {
            return Err(SessionError::SymbolicLink);
        }
        if !metadata.is_file() {
            return Ok(None);
        }

        let mut data = String::new();
        File::open(&self.path)?.read_to_string(&mut data)?;
        match serde_json::from_str::<StoredSession>(&data) {
            Ok(session)
                if !session.server_url.trim().is_empty()
                    && !session.token.trim().is_empty()
                    && !session.user_id.trim().is_empty() =>
            {
                Ok(Some(session))
            }
            Ok(_) | Err(_) => {
                self.quarantine_malformed()?;
                Ok(None)
            }
        }
    }

    pub fn save(&self, session: &StoredSession) -> Result<(), SessionError> {
        let parent = self
            .path
            .parent()
            .ok_or(SessionError::MissingConfigDirectory)?;
        secure_directory(parent)?;
        refuse_symlink(&self.path)?;

        let temporary = parent.join(format!(
            ".session.json.tmp-{}-{}",
            std::process::id(),
            timestamp_nanos()
        ));
        let result = (|| -> Result<(), SessionError> {
            let mut file = secure_create(&temporary)?;
            serde_json::to_writer(&mut file, session)?;
            file.write_all(b"\n")?;
            file.flush()?;
            file.sync_all()?;
            fs::rename(&temporary, &self.path)?;
            sync_directory(parent)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    pub fn clear(&self) -> Result<(), SessionError> {
        refuse_symlink(&self.path)?;
        match fs::remove_file(&self.path) {
            Ok(()) => {
                if let Some(parent) = self.path.parent() {
                    sync_directory(parent)?;
                }
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn quarantine_malformed(&self) -> Result<(), SessionError> {
        let parent = self
            .path
            .parent()
            .ok_or(SessionError::MissingConfigDirectory)?;
        let quarantine = parent.join(format!("session.json.invalid-{}", timestamp_nanos()));
        fs::rename(&self.path, quarantine)?;
        sync_directory(parent)?;
        Ok(())
    }
}

impl SettingsStore {
    pub fn for_current_user() -> Result<Self, SessionError> {
        Ok(Self {
            path: config_directory()?.join("settings.json"),
            writing: Arc::default(),
        })
    }

    #[cfg(test)]
    fn at(path: PathBuf) -> Self {
        Self {
            path,
            writing: Arc::default(),
        }
    }

    pub fn load(&self) -> Result<StoredSettings, SessionError> {
        let metadata = match fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(StoredSettings::default());
            }
            Err(error) => return Err(error.into()),
        };
        if metadata.file_type().is_symlink() {
            return Err(SessionError::SymbolicLink);
        }
        if !metadata.is_file() {
            return Ok(StoredSettings::default());
        }

        let mut data = String::new();
        File::open(&self.path)?.read_to_string(&mut data)?;
        match serde_json::from_str(&data) {
            Ok(settings) => Ok(settings),
            Err(_) => {
                self.quarantine_malformed()?;
                Ok(StoredSettings::default())
            }
        }
    }

    pub fn save_grid_settings(
        &self,
        grids: HashMap<String, StoredGridSettings>,
    ) -> Result<(), SessionError> {
        self.change(|settings| settings.grid_settings = grids)
    }

    /// Replaces the device-only settings with `device`.
    pub fn save_device_settings(
        &self,
        device: HashMap<String, String>,
    ) -> Result<(), SessionError> {
        self.change(|settings| settings.device = device)
    }

    /// Saves the choice under `key`. `current` is asked for it only once no
    /// other save is running, so the last save always writes the last choice.
    pub fn save_playback_preference(
        &self,
        key: &str,
        current: impl FnOnce() -> Option<StoredPlaybackPreference>,
    ) -> Result<(), SessionError> {
        self.change(|settings| {
            if let Some(preference) = current() {
                settings
                    .playback_preferences
                    .insert(key.to_owned(), preference);
            }
        })
    }

    fn change(&self, change: impl FnOnce(&mut StoredSettings)) -> Result<(), SessionError> {
        let _writing: MutexGuard<'_, ()> =
            self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut settings = self.load()?;
        change(&mut settings);
        self.save(&settings)
    }

    fn save(&self, settings: &StoredSettings) -> Result<(), SessionError> {
        let parent = self
            .path
            .parent()
            .ok_or(SessionError::MissingConfigDirectory)?;
        secure_directory(parent)?;
        refuse_symlink(&self.path)?;
        let temporary = parent.join(format!(
            ".settings.json.tmp-{}-{}",
            std::process::id(),
            timestamp_nanos()
        ));
        let result = (|| -> Result<(), SessionError> {
            let mut file = secure_create(&temporary)?;
            serde_json::to_writer_pretty(&mut file, settings)?;
            file.write_all(b"\n")?;
            file.flush()?;
            file.sync_all()?;
            fs::rename(&temporary, &self.path)?;
            sync_directory(parent)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    fn quarantine_malformed(&self) -> Result<(), SessionError> {
        let parent = self
            .path
            .parent()
            .ok_or(SessionError::MissingConfigDirectory)?;
        let quarantine = parent.join(format!("settings.json.invalid-{}", timestamp_nanos()));
        fs::rename(&self.path, quarantine)?;
        sync_directory(parent)?;
        Ok(())
    }
}

/// This install's Jellyfin device id, made once and kept in `device-id`
/// beside the session.
///
/// Jellyfin signs out every other token of a user on the same device id when
/// that user signs in, so one id shared by every install meant signing in on
/// one computer signed out all the others.
pub fn load_or_create_device_id() -> Result<String, SessionError> {
    device_id_in(&config_directory()?)
}

fn device_id_in(directory: &Path) -> Result<String, SessionError> {
    let path = directory.join("device-id");
    if let Some(id) = read_device_id(&path)? {
        return Ok(id);
    }
    let id = new_device_id()?;
    secure_directory(directory)?;
    match secure_create(&path) {
        Ok(mut file) => {
            file.write_all(format!("{id}\n").as_bytes())?;
            file.sync_all()?;
            Ok(id)
        }
        // Another instance made it first: its id wins.
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if let Some(existing) = read_device_id(&path)? {
                return Ok(existing);
            }
            // Unreadable contents: replace them.
            let temporary = directory.join(format!(".device-id.tmp-{}", std::process::id()));
            let _ = fs::remove_file(&temporary);
            let mut file = secure_create(&temporary)?;
            file.write_all(format!("{id}\n").as_bytes())?;
            file.sync_all()?;
            fs::rename(&temporary, &path)?;
            Ok(id)
        }
        Err(error) => Err(error.into()),
    }
}

fn read_device_id(path: &Path) -> Result<Option<String>, SessionError> {
    refuse_symlink(path)?;
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let id = text.trim();
    let valid = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    Ok(valid.then(|| id.to_owned()))
}

/// A fresh random device id.
pub fn new_device_id() -> Result<String, SessionError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("jellybridge-{hex}"))
}

fn config_directory() -> Result<PathBuf, SessionError> {
    if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
        Ok(PathBuf::from(path).join("jellybridge"))
    } else if cfg!(windows) {
        // %APPDATA%: settings roam with the user's profile.
        let data = std::env::var_os("APPDATA").ok_or(SessionError::MissingConfigDirectory)?;
        Ok(PathBuf::from(data).join("JellyBridge"))
    } else {
        let home = std::env::var_os("HOME").ok_or(SessionError::MissingConfigDirectory)?;
        Ok(PathBuf::from(home).join(".config/jellybridge"))
    }
}

pub fn cache_directory() -> Result<PathBuf, SessionError> {
    let directory = if let Some(path) = std::env::var_os("XDG_CACHE_HOME") {
        PathBuf::from(path).join("jellybridge/images")
    } else if cfg!(windows) {
        // %LOCALAPPDATA%: a cache must not roam.
        let local = std::env::var_os("LOCALAPPDATA").ok_or(SessionError::MissingConfigDirectory)?;
        PathBuf::from(local).join("JellyBridge").join("images")
    } else {
        let home = std::env::var_os("HOME").ok_or(SessionError::MissingConfigDirectory)?;
        PathBuf::from(home).join(".cache/jellybridge/images")
    };
    secure_directory(&directory)?;
    Ok(directory)
}

fn refuse_symlink(path: &Path) -> Result<(), SessionError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(SessionError::SymbolicLink),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn secure_directory(path: &Path) -> Result<(), SessionError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(SessionError::SymbolicLink);
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                "configuration path is not a directory",
            )
            .into());
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(path)?;
            }
            #[cfg(not(unix))]
            fs::create_dir_all(path)?;
        }
        Err(error) => return Err(error.into()),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn secure_create(path: &Path) -> Result<File, std::io::Error> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn sync_directory(path: &Path) -> Result<(), std::io::Error> {
    File::open(path)?.sync_all()
}

fn timestamp_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_is_made_once_and_kept() {
        let directory = test_directory("device-id");
        let first = device_id_in(&directory).unwrap();
        assert!(first.starts_with("jellybridge-") && first.len() == 44);
        assert_eq!(device_id_in(&directory).unwrap(), first);
        let other = test_directory("device-id-other");
        assert_ne!(device_id_in(&other).unwrap(), first);
        fs::write(directory.join("device-id"), b"bad id \"\n").unwrap();
        let replaced = device_id_in(&directory).unwrap();
        assert_ne!(replaced, first);
        assert_eq!(device_id_in(&directory).unwrap(), replaced);
        let _ = fs::remove_dir_all(directory);
        let _ = fs::remove_dir_all(other);
    }

    fn test_directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "jellybridge-session-test-{name}-{}-{}",
            std::process::id(),
            timestamp_nanos()
        ))
    }

    #[test]
    fn atomically_round_trips_the_kotlin_compatible_session_shape() {
        let directory = test_directory("round-trip");
        let store = SessionStore::at(directory.join("session.json"));
        let session = StoredSession {
            server_url: "https://jellyfin.example".into(),
            token: "secret-token".into(),
            user_id: "user-1".into(),
        };
        store.save(&session).unwrap();
        let loaded = store.load().unwrap().unwrap();
        assert_eq!(loaded.server_url, session.server_url);
        assert_eq!(loaded.token, session.token);
        assert_eq!(loaded.user_id, session.user_id);
        let json = fs::read_to_string(directory.join("session.json")).unwrap();
        assert!(json.contains("\"serverUrl\""));
        assert!(!json.contains("server_url"));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn quarantines_a_malformed_session() {
        let directory = test_directory("malformed");
        secure_directory(&directory).unwrap();
        let store = SessionStore::at(directory.join("session.json"));
        fs::write(directory.join("session.json"), b"not-json").unwrap();
        assert!(store.load().unwrap().is_none());
        assert!(fs::read_dir(&directory).unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("session.json.invalid-")
        }));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn settings_preserve_kotlin_and_unknown_fields_when_catalog_preferences_change() {
        let directory = test_directory("settings-compatibility");
        secure_directory(&directory).unwrap();
        let store = SettingsStore::at(directory.join("settings.json"));
        fs::write(
            directory.join("settings.json"),
            br#"{
                "cardWidthDp": 220,
                "librarySortKey": "name_desc",
                "libraryPageSize": 120,
                "playbackPreferences": {"movie": {"audioLanguage": "jpn"}},
                "futureSetting": true
            }"#,
        )
        .unwrap();

        let grids = HashMap::from([(
            "lib:movies".to_owned(),
            StoredGridSettings {
                sort_by: "DateCreated".into(),
                descending: true,
                view: "posterCard".into(),
            },
        )]);
        store.save_grid_settings(grids).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(directory.join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(value["gridSettings"]["lib:movies"]["sortBy"], "DateCreated");
        assert_eq!(value["gridSettings"]["lib:movies"]["view"], "posterCard");
        // Settings this version no longer reads survive a save.
        assert_eq!(value["cardWidthDp"], 220);
        assert_eq!(value["libraryPageSize"], 120);
        assert_eq!(
            value["playbackPreferences"]["movie"]["audioLanguage"],
            "jpn"
        );
        assert_eq!(value["futureSetting"], true);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn playback_preferences_round_trip_in_the_kotlin_compatible_shape() {
        let directory = test_directory("playback-preferences");
        let store = SettingsStore::at(directory.join("settings.json"));
        let preference = StoredPlaybackPreference {
            audio_language: Some("jpn".into()),
            audio_title: Some("5.1".into()),
            subtitle_language: Some("eng".into()),
            subtitle_title: Some("Signs & Songs".into()),
            subtitle_place: Some(1),
            subtitle_forced: Some(true),
            subtitle_hearing_impaired: Some(false),
            ..StoredPlaybackPreference::default()
        };

        store
            .save_playback_preference("series:show-1", || Some(preference.clone()))
            .unwrap();
        store
            .save_playback_preference("movie:old", || Some(StoredPlaybackPreference::default()))
            .unwrap();

        let loaded = store.load().unwrap();
        assert_eq!(
            loaded.playback_preferences.get("series:show-1"),
            Some(&preference)
        );
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(directory.join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(
            value["playbackPreferences"]["series:show-1"]["audioLanguage"],
            "jpn"
        );
        let stored = &value["playbackPreferences"]["series:show-1"];
        assert_eq!(stored["subtitlesDisabled"], false);
        assert_eq!(stored["subtitleForced"], true);
        assert_eq!(stored["subtitleHearingImpaired"], false);
        assert_eq!(stored["subtitlePlace"], 1);
        // What is not known is left out, as in the files of earlier versions.
        assert!(stored.get("audioPlace").is_none());
        assert_eq!(
            value["playbackPreferences"]["movie:old"],
            serde_json::json!({"subtitlesDisabled": false})
        );
        fs::remove_dir_all(directory).unwrap();
    }

    /// Every save rewrites the whole file, so two at once would each undo the
    /// other's change.
    #[test]
    fn saves_at_the_same_time_lose_nothing() {
        let directory = test_directory("concurrent-settings");
        let store = SettingsStore::at(directory.join("settings.json"));
        std::thread::scope(|scope| {
            for writer in 0..8 {
                let store = store.clone();
                scope.spawn(move || {
                    store
                        .save_playback_preference(&format!("movie:{writer}"), || {
                            Some(StoredPlaybackPreference::default())
                        })
                        .unwrap();
                });
            }
            let grids = store.clone();
            scope.spawn(move || {
                grids
                    .save_device_settings(HashMap::from([("theme".into(), "dark".into())]))
                    .unwrap();
            });
        });
        let settings = store.load().unwrap();
        assert_eq!(settings.playback_preferences.len(), 8);
        assert_eq!(settings.device["theme"], "dark");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn malformed_settings_are_quarantined() {
        let directory = test_directory("malformed-settings");
        secure_directory(&directory).unwrap();
        let store = SettingsStore::at(directory.join("settings.json"));
        fs::write(directory.join("settings.json"), b"not-json").unwrap();
        let settings = store.load().unwrap();
        assert!(settings.grid_settings.is_empty());
        assert!(fs::read_dir(&directory).unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("settings.json.invalid-")
        }));
        fs::remove_dir_all(directory).unwrap();
    }
}
