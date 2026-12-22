//! User settings remembered between sessions, stored as a small JSON file.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::fs::FileSystem;

/// How many recent documents and how many recent folders are remembered.
const MAX_RECENT: usize = 8;

/// A theme the user picked explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Light theme.
    Light,
    /// Dark theme.
    Dark,
}

/// Size of the document text as a percentage of the normal size.
///
/// Rust note: this "newtype" wraps a plain number so that it cannot be mixed
/// up with other numbers. `#[serde(from, into)]` stores it as that number and
/// reads it through [`From`], so a hand-edited file cannot exceed the limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "u16", into = "u16")]
pub struct Zoom(u16);

impl Zoom {
    const MIN: u16 = 50;
    const MAX: u16 = 200;
    const STEP: u16 = 10;

    /// The next larger size, up to 200%.
    pub fn increased(self) -> Self {
        Self::from(self.0 + Self::STEP)
    }

    /// The next smaller size, down to 50%.
    pub fn decreased(self) -> Self {
        Self::from(self.0 - Self::STEP)
    }

    /// The size in percent; 100 is normal.
    pub fn percent(self) -> u16 {
        self.0
    }

    /// The size as a multiplier; 1.0 is normal.
    pub fn factor(self) -> f32 {
        f32::from(self.0) / 100.
    }
}

impl Default for Zoom {
    fn default() -> Self {
        Self(100)
    }
}

impl From<u16> for Zoom {
    /// Create a zoom level, limiting `percent` to the supported range.
    fn from(percent: u16) -> Self {
        Self(percent.clamp(Self::MIN, Self::MAX))
    }
}

impl From<Zoom> for u16 {
    fn from(zoom: Zoom) -> Self {
        zoom.0
    }
}

/// Everything remembered between sessions.
///
/// Rust note: the `serde` derives generate JSON conversion code at compile
/// time (like a Python dataclass with `asdict`). `#[serde(default)]` fills
/// missing keys from [`Default`], so older settings files still load.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `None` follows the operating system's light/dark setting.
    pub theme: Option<ThemeChoice>,
    /// Size of the document text.
    pub zoom: Zoom,
    /// The folder that was open last.
    pub last_folder: Option<PathBuf>,
    /// The document that was open last.
    pub last_document: Option<PathBuf>,
    /// Recently opened documents, newest first.
    pub recent_documents: Vec<PathBuf>,
    /// Recently opened folders, newest first.
    pub recent_folders: Vec<PathBuf>,
}

/// Why settings could not be loaded or saved.
#[derive(Debug, Error)]
pub enum SettingsError {
    /// The file could not be read or written.
    #[error("cannot access the settings file: {0}")]
    Io(#[from] io::Error),
    /// The file does not hold valid settings.
    #[error("invalid settings file: {0}")]
    Format(#[from] serde_json::Error),
}

impl Settings {
    /// Read settings from `path`.
    ///
    /// # Arguments
    ///
    /// * `fs` - File system to read through
    /// * `path` - The settings file
    ///
    /// # Returns
    ///
    /// The stored settings, or the defaults if the file does not exist yet
    ///
    /// # Errors
    ///
    /// [`SettingsError::Io`] if an existing file cannot be read,
    /// [`SettingsError::Format`] if it is not valid settings JSON
    pub fn load(fs: &impl FileSystem, path: &Path) -> Result<Self, SettingsError> {
        match fs.read_text(path) {
            Ok(text) => Ok(serde_json::from_str(&text)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    /// Write settings to `path`.
    ///
    /// # Arguments
    ///
    /// * `fs` - File system to write through
    /// * `path` - The settings file
    ///
    /// # Errors
    ///
    /// [`SettingsError`] if the settings cannot be encoded or written
    pub fn save(&self, fs: &impl FileSystem, path: &Path) -> Result<(), SettingsError> {
        let json = serde_json::to_vec_pretty(self)?;
        Ok(fs.write(path, &json)?)
    }

    /// Record `path` as the document opened last.
    pub fn record_document(&mut self, path: PathBuf) {
        push_recent(&mut self.recent_documents, &path);
        self.last_document = Some(path);
    }

    /// Record `path` as the folder opened last.
    pub fn record_folder(&mut self, path: PathBuf) {
        push_recent(&mut self.recent_folders, &path);
        self.last_folder = Some(path);
    }

    /// Remove `path` from the recent documents and folders.
    pub fn forget(&mut self, path: &Path) {
        self.recent_documents.retain(|recent| recent != path);
        self.recent_folders.retain(|recent| recent != path);
    }
}

/// Move or add `path` to the front of `recent`, dropping the oldest entries.
fn push_recent(recent: &mut Vec<PathBuf>, path: &Path) {
    recent.retain(|other| other != path);
    recent.insert(0, path.to_path_buf());
    recent.truncate(MAX_RECENT);
}

/// Where settings live for the current user (`%APPDATA%` on Windows), or
/// `None` if the system has no configuration directory.
pub fn default_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("markdown_reader").join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::memory::MemoryFileSystem;

    #[test]
    fn saved_settings_load_back() -> Result<(), SettingsError> {
        // Arrange
        let fs = MemoryFileSystem::default();
        let settings = Settings {
            theme: Some(ThemeChoice::Dark),
            zoom: Zoom::from(130),
            last_folder: Some("notes".into()),
            last_document: Some("notes/a.md".into()),
            recent_documents: vec!["notes/a.md".into()],
            recent_folders: vec!["notes".into()],
        };

        // Act
        settings.save(&fs, Path::new("settings.json"))?;
        let loaded = Settings::load(&fs, Path::new("settings.json"))?;

        // Assert
        assert_eq!(loaded, settings);
        Ok(())
    }

    #[test]
    fn zoom_moves_in_steps_and_stops_at_the_limits() {
        // Arrange
        let normal = Zoom::default();

        // Act + Assert
        assert_eq!(normal.increased().percent(), 110);
        assert_eq!(normal.decreased().percent(), 90);
        assert_eq!(Zoom::from(200).increased(), Zoom::from(200));
        assert_eq!(Zoom::from(50).decreased(), Zoom::from(50));
    }

    #[test]
    fn an_out_of_range_zoom_is_limited() -> Result<(), SettingsError> {
        // Arrange
        let fs = MemoryFileSystem::with_files([("s.json", r#"{"zoom":9000}"#)]);

        // Act
        let loaded = Settings::load(&fs, Path::new("s.json"))?;

        // Assert
        assert_eq!(loaded.zoom.percent(), 200);
        Ok(())
    }

    #[test]
    fn a_missing_file_gives_the_defaults() -> Result<(), SettingsError> {
        // Arrange
        let fs = MemoryFileSystem::default();

        // Act
        let loaded = Settings::load(&fs, Path::new("settings.json"))?;

        // Assert
        assert_eq!(loaded, Settings::default());
        Ok(())
    }

    #[test]
    fn missing_and_unknown_keys_are_tolerated() -> Result<(), SettingsError> {
        // Arrange
        let fs = MemoryFileSystem::with_files([("s.json", r#"{"theme":"light","extra":1}"#)]);

        // Act
        let loaded = Settings::load(&fs, Path::new("s.json"))?;

        // Assert
        assert_eq!(loaded.theme, Some(ThemeChoice::Light));
        assert_eq!(loaded.last_folder, None);
        Ok(())
    }

    #[test]
    fn reopening_a_document_moves_it_to_the_front() {
        // Arrange
        let mut settings = Settings::default();

        // Act
        for name in ["a.md", "b.md", "a.md"] {
            settings.record_document(name.into());
        }

        // Assert
        let expected: Vec<PathBuf> = vec!["a.md".into(), "b.md".into()];
        assert_eq!(settings.recent_documents, expected);
        assert_eq!(settings.last_document, Some("a.md".into()));
    }

    #[test]
    fn only_the_newest_folders_are_kept() {
        // Arrange
        let mut settings = Settings::default();

        // Act
        for index in 0..=MAX_RECENT {
            settings.record_folder(format!("folder-{index}").into());
        }

        // Assert
        assert_eq!(settings.recent_folders.len(), MAX_RECENT);
        let newest = PathBuf::from(format!("folder-{MAX_RECENT}"));
        assert_eq!(settings.recent_folders.first(), Some(&newest));
        assert!(!settings.recent_folders.contains(&"folder-0".into()));
    }

    #[test]
    fn forgotten_paths_leave_the_recent_lists() {
        // Arrange
        let mut settings = Settings::default();
        settings.record_document("a.md".into());
        settings.record_folder("notes".into());

        // Act
        settings.forget(Path::new("a.md"));

        // Assert
        assert!(settings.recent_documents.is_empty());
        assert_eq!(settings.recent_folders.len(), 1);
    }

    #[test]
    fn a_damaged_file_is_reported() {
        // Arrange
        let fs = MemoryFileSystem::with_files([("s.json", "{not json")]);

        // Act
        let loaded = Settings::load(&fs, Path::new("s.json"));

        // Assert
        assert!(matches!(loaded, Err(SettingsError::Format(_))));
    }
}
