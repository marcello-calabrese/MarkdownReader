//! File-system access behind a trait, so the search and export logic can be
//! unit-tested against an in-memory fake instead of the real disk.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use ignore::{WalkBuilder, WalkState};

/// File extensions (lower-case, without the dot) treated as Markdown.
const MARKDOWN_EXTENSIONS: [&str; 6] = ["md", "markdown", "mdown", "mkd", "mkdn", "mdwn"];

/// The file-system operations the reader needs.
///
/// Rust note: a *trait* is like a Python abstract base class (or a `Protocol`).
/// `Send + Sync` promise the implementation can be shared between threads,
/// which the parallel folder search and export require.
pub trait FileSystem: Send + Sync {
    /// Read a file as UTF-8 text.
    ///
    /// Invalid UTF-8 sequences are replaced with U+FFFD so a single badly
    /// encoded file never makes a whole folder search fail.
    ///
    /// # Arguments
    ///
    /// * `path` - File to read
    ///
    /// # Errors
    ///
    /// Returns the underlying [`io::Error`] if the file cannot be read.
    fn read_text(&self, path: &Path) -> io::Result<String>;

    /// Write `bytes` to `path`, creating missing parent directories and
    /// replacing any existing file.
    ///
    /// # Arguments
    ///
    /// * `path` - Destination file
    /// * `bytes` - Complete file contents
    ///
    /// # Errors
    ///
    /// Returns the underlying [`io::Error`] if a directory or the file cannot
    /// be created or written.
    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;

    /// List every Markdown file below `root`, recursively, sorted by path.
    ///
    /// Hidden files and directories (names starting with `.`, such as `.git`)
    /// are skipped, and so is everything excluded by `.gitignore` or `.ignore`
    /// files, such as `node_modules` or `target` build folders.
    ///
    /// # Arguments
    ///
    /// * `root` - Directory to scan
    ///
    /// # Errors
    ///
    /// Returns an [`io::Error`] if `root` itself cannot be read. Unreadable
    /// entries below it are skipped and logged.
    fn markdown_files(&self, root: &Path) -> io::Result<Vec<PathBuf>>;
}

/// Whether `path` has a Markdown file extension (case-insensitive).
///
/// # Arguments
///
/// * `path` - Path to classify
///
/// # Returns
///
/// `true` for extensions such as `.md` or `.markdown`
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use markdown_reader::fs::is_markdown_file;
///
/// assert!(is_markdown_file(Path::new("notes/README.MD")));
/// assert!(!is_markdown_file(Path::new("notes/image.png")));
/// ```
pub fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            MARKDOWN_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
}

/// Decode bytes as UTF-8, replacing invalid sequences.
///
/// Rust note: `String::from_utf8` takes ownership of the buffer and re-uses
/// it without copying when the bytes are valid, which is the common case.
fn decode_utf8_lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// [`FileSystem`] backed by the operating system.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OsFileSystem;

impl FileSystem for OsFileSystem {
    fn read_text(&self, path: &Path) -> io::Result<String> {
        std::fs::read(path).map(decode_utf8_lossy)
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)
    }

    fn markdown_files(&self, root: &Path) -> io::Result<Vec<PathBuf>> {
        // Fail early, with a real error, when the root itself is unusable.
        std::fs::read_dir(root)?;

        // Walk with one thread per core; each sends its finds over a channel
        // (Rust's equivalent of a thread-safe queue).
        let (sender, receiver) = mpsc::channel();
        WalkBuilder::new(root)
            .hidden(true)
            .git_ignore(true)
            // Honor .gitignore even in folders that are not git repositories.
            .require_git(false)
            .build_parallel()
            .run(|| {
                let sender = sender.clone();
                Box::new(move |entry| {
                    match entry {
                        Ok(entry)
                            if entry.file_type().is_some_and(|kind| kind.is_file())
                                && is_markdown_file(entry.path()) =>
                        {
                            // Sending only fails once the receiver is dropped,
                            // which cannot happen before `run` returns.
                            sender.send(entry.into_path()).ok();
                        }
                        Ok(_) => {}
                        Err(error) => tracing::warn!(%error, "skipping unreadable entry"),
                    }
                    WalkState::Continue
                })
            });
        // Close the original sender so the receiver's iterator ends.
        drop(sender);
        let mut files: Vec<PathBuf> = receiver.into_iter().collect();
        // Threads finish in any order; `sort_unstable` restores path order.
        files.sort_unstable();
        Ok(files)
    }
}

#[cfg(test)]
pub(crate) mod memory {
    //! In-memory [`FileSystem`] used by unit tests across the crate.

    use std::collections::BTreeMap;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::RwLock;

    use super::{FileSystem, decode_utf8_lossy, is_markdown_file};

    /// A fake file system holding files in a sorted map.
    ///
    /// `RwLock` allows many parallel readers (the rayon workers) and one writer.
    #[derive(Debug, Default)]
    pub(crate) struct MemoryFileSystem {
        files: RwLock<BTreeMap<PathBuf, Vec<u8>>>,
    }

    impl MemoryFileSystem {
        /// Build a file system from `(path, contents)` pairs.
        pub(crate) fn with_files<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
            let files = files
                .into_iter()
                .map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()))
                .collect();
            Self {
                files: RwLock::new(files),
            }
        }

        /// The raw bytes stored at `path`, if any.
        pub(crate) fn bytes(&self, path: &str) -> Option<Vec<u8>> {
            self.files
                .read()
                .expect("test file-system lock poisoned")
                .get(Path::new(path))
                .cloned()
        }
    }

    impl FileSystem for MemoryFileSystem {
        fn read_text(&self, path: &Path) -> io::Result<String> {
            self.files
                .read()
                .expect("test file-system lock poisoned")
                .get(path)
                .cloned()
                .map(decode_utf8_lossy)
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        }

        fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
            self.files
                .write()
                .expect("test file-system lock poisoned")
                .insert(path.to_path_buf(), bytes.to_vec());
            Ok(())
        }

        fn markdown_files(&self, root: &Path) -> io::Result<Vec<PathBuf>> {
            Ok(self
                .files
                .read()
                .expect("test file-system lock poisoned")
                .keys()
                .filter(|path| path.starts_with(root) && is_markdown_file(path))
                .cloned()
                .collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_markdown_extensions_case_insensitively() {
        // Arrange
        let markdown = ["a.md", "b.MARKDOWN", "c.Mdown", "d.mkd", "e.mkdn", "f.mdwn"];
        let other = ["a.txt", "b.md.bak", "README", "c.docx"];

        // Act + Assert
        assert!(
            markdown
                .iter()
                .all(|name| is_markdown_file(Path::new(name)))
        );
        assert!(!other.iter().any(|name| is_markdown_file(Path::new(name))));
    }

    #[test]
    fn decodes_invalid_utf8_with_replacement_characters() {
        // Arrange
        let bytes = vec![b'o', b'k', 0xFF, b'!'];

        // Act
        let text = decode_utf8_lossy(bytes);

        // Assert
        assert_eq!(text, "ok\u{FFFD}!");
    }

    #[test]
    fn os_file_system_lists_markdown_files_sorted_and_skips_hidden_and_ignored() -> io::Result<()> {
        // Arrange
        let dir = tempfile::tempdir()?;
        let fs = OsFileSystem;
        fs.write(&dir.path().join("b.md"), b"# B")?;
        fs.write(&dir.path().join("nested/a.markdown"), b"# A")?;
        fs.write(&dir.path().join(".git/ignored.md"), b"# hidden")?;
        fs.write(&dir.path().join("notes.txt"), b"plain")?;
        fs.write(&dir.path().join(".gitignore"), b"node_modules/\n")?;
        fs.write(
            &dir.path().join("node_modules/pkg/README.md"),
            b"# dependency",
        )?;

        // Act
        let files = fs.markdown_files(dir.path())?;

        // Assert
        let expected = vec![
            dir.path().join("b.md"),
            dir.path().join("nested/a.markdown"),
        ];
        assert_eq!(files, expected);
        Ok(())
    }

    #[test]
    fn os_file_system_round_trips_text() -> io::Result<()> {
        // Arrange
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("deep/er/file.md");

        // Act
        OsFileSystem.write(&path, "héllo".as_bytes())?;
        let text = OsFileSystem.read_text(&path)?;

        // Assert
        assert_eq!(text, "héllo");
        Ok(())
    }

    #[test]
    fn os_file_system_reports_missing_root() {
        // Arrange
        let missing = Path::new("this/folder/does/not/exist");

        // Act
        let result = OsFileSystem.markdown_files(missing);

        // Assert
        assert!(result.is_err());
    }

    #[test]
    fn memory_file_system_filters_by_root_and_extension() -> io::Result<()> {
        // Arrange
        let fs = memory::MemoryFileSystem::with_files([
            ("docs/a.md", "a"),
            ("docs/b.txt", "b"),
            ("other/c.md", "c"),
        ]);

        // Act
        let files = fs.markdown_files(Path::new("docs"))?;

        // Assert
        assert_eq!(files, vec![PathBuf::from("docs/a.md")]);
        Ok(())
    }
}
