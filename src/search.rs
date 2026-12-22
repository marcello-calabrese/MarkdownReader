//! Fast, case-insensitive keyword search, shared by the in-document find bar
//! and the folder-wide search.
//!
//! A query is split into keywords on whitespace. All keywords are compiled
//! into a single multi-pattern automaton (`regex-automata`), which scans a
//! text once using SIMD-accelerated literal prefilters, honors Unicode case
//! folding (`É` matches `é`) and reports byte offsets into the original text.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use regex_automata::meta::{BuildError, Regex};
use regex_automata::util::syntax;
use regex_automata::{Input, MatchKind, PatternSet};

use crate::fs::FileSystem;
use crate::progress::JobProgress;

/// Maximum number of matching lines kept per file in folder results.
/// Matches beyond it are still counted.
pub const MAX_LINES_PER_FILE: usize = 200;

/// Maximum snippet length in bytes shown for one matching line.
const MAX_SNIPPET_BYTES: usize = 240;

/// Bytes of context kept before the first match when a long line is clipped.
const SNIPPET_LEAD_BYTES: usize = 60;

/// Errors produced while compiling a search query.
#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    /// The keywords could not be compiled, e.g. because the query is so long
    /// that the automaton exceeds its size limit.
    ///
    /// Boxed because the build error is large and errors are rare: this keeps
    /// every `Result<_, SearchError>` small.
    #[error("cannot compile search query: {0}")]
    Compile(#[source] Box<BuildError>),
}

fn compile_error(error: BuildError) -> SearchError {
    SearchError::Compile(Box::new(error))
}

/// A compiled keyword query.
///
/// Keywords are matched literally (no wildcards) and case-insensitively.
/// Rust note: `Regex` is internally reference-counted, so cloning a
/// `SearchQuery` is cheap and it can be sent to background threads.
#[derive(Debug, Clone)]
pub struct SearchQuery {
    /// Lower-cased, de-duplicated keywords, longest first.
    keywords: Box<[Box<str>]>,
    /// Reports non-overlapping matches, preferring the longest keyword at a
    /// position; used for highlighting.
    highlighter: Regex,
    /// Reports every keyword present anywhere in a text in one pass; used to
    /// require all keywords in folder search.
    presence: Regex,
}

impl SearchQuery {
    /// Parse and compile a query typed by the user.
    ///
    /// # Arguments
    ///
    /// * `input` - Raw query text; keywords are separated by whitespace
    ///
    /// # Returns
    ///
    /// `Ok(None)` when the input contains no keywords (empty or whitespace)
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::Compile`] if the automaton cannot be built.
    ///
    /// # Examples
    ///
    /// ```
    /// use markdown_reader::search::SearchQuery;
    ///
    /// let query = SearchQuery::parse("Rust  gpui")?.expect("two keywords");
    /// let ranges: Vec<_> = query.find_ranges("GPUI is written in rust").collect();
    /// assert_eq!(ranges, vec![0..4, 19..23]);
    /// # Ok::<(), markdown_reader::search::SearchError>(())
    /// ```
    pub fn parse(input: &str) -> Result<Option<Self>, SearchError> {
        let mut keywords: Vec<Box<str>> = input
            .split_whitespace()
            .map(|keyword| keyword.to_lowercase().into_boxed_str())
            .collect();
        if keywords.is_empty() {
            return Ok(None);
        }
        // Longest first: at a given position the leftmost-first automaton
        // then prefers "rustacean" over "rust". Ties are broken alphabetically
        // so `dedup` can remove repeated keywords.
        keywords.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        keywords.dedup();

        let patterns: Vec<String> = keywords
            .iter()
            .map(|keyword| regex_syntax::escape(keyword))
            .collect();
        let syntax = syntax::Config::new().case_insensitive(true);
        let highlighter = Regex::builder()
            .syntax(syntax)
            .build_many(&patterns)
            .map_err(compile_error)?;
        let presence = Regex::builder()
            .syntax(syntax)
            .configure(Regex::config().match_kind(MatchKind::All))
            .build_many(&patterns)
            .map_err(compile_error)?;

        Ok(Some(Self {
            keywords: keywords.into_boxed_slice(),
            highlighter,
            presence,
        }))
    }

    /// The normalized keywords (lower-cased, de-duplicated, longest first).
    pub fn keywords(&self) -> &[Box<str>] {
        &self.keywords
    }

    /// Iterate over the byte ranges of every keyword occurrence in `haystack`,
    /// in order and without overlaps.
    ///
    /// # Arguments
    ///
    /// * `haystack` - Text to search
    ///
    /// # Returns
    ///
    /// A lazy iterator of byte ranges; each range lies on `char` boundaries
    pub fn find_ranges<'a>(&'a self, haystack: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        self.highlighter
            .find_iter(haystack)
            .map(|found| found.range())
    }

    /// Whether every keyword occurs somewhere in `haystack`.
    ///
    /// # Arguments
    ///
    /// * `haystack` - Text to test
    ///
    /// # Returns
    ///
    /// `true` when each keyword appears at least once (keywords may overlap)
    pub fn matches_all_keywords(&self, haystack: &str) -> bool {
        if self.keywords.len() == 1 {
            // Single keyword: a plain existence check can stop at the first hit.
            return self.highlighter.is_match(haystack);
        }
        let mut found = PatternSet::new(self.presence.pattern_len());
        self.presence
            .which_overlapping_matches(&Input::new(haystack), &mut found);
        found.is_full()
    }
}

/// One line of a file that contains at least one keyword.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineHit {
    line_number: usize,
    snippet: Arc<str>,
    highlights: Vec<Range<usize>>,
    source_range: Range<usize>,
}

impl LineHit {
    /// 1-based line number in the file.
    pub fn line_number(&self) -> usize {
        self.line_number
    }

    /// The line's text, trimmed and clipped to a readable length.
    ///
    /// Shared (`Arc`) so a UI can display it without copying the text.
    pub fn snippet(&self) -> &Arc<str> {
        &self.snippet
    }

    /// Byte ranges of the keyword occurrences inside [`LineHit::snippet`].
    pub fn highlights(&self) -> &[Range<usize>] {
        &self.highlights
    }

    /// Byte range of the line's first match in the whole file, used to jump
    /// to it when the result is opened.
    pub fn source_range(&self) -> Range<usize> {
        self.source_range.clone()
    }
}

/// Search results for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHits {
    path: PathBuf,
    match_count: usize,
    lines: Vec<LineHit>,
}

impl FileHits {
    /// The file the matches were found in.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Total number of keyword occurrences in the file.
    pub fn match_count(&self) -> usize {
        self.match_count
    }

    /// Matching lines, in file order, at most [`MAX_LINES_PER_FILE`].
    pub fn lines(&self) -> &[LineHit] {
        &self.lines
    }
}

/// A matching line being assembled while scanning matches.
struct PendingLine {
    line_number: usize,
    line: Range<usize>,
    matches: Vec<Range<usize>>,
}

impl PendingLine {
    /// Convert into a [`LineHit`], clipping long lines around the first match.
    fn finish(self, text: &str) -> LineHit {
        let first = self.matches[0].clone();
        let mut start = self.line.start;
        let mut end = self.line.end;
        if end - start > MAX_SNIPPET_BYTES {
            start =
                text.floor_char_boundary(first.start.saturating_sub(SNIPPET_LEAD_BYTES).max(start));
            end = text.floor_char_boundary((start + MAX_SNIPPET_BYTES).min(end));
        }
        // Trim indentation and trailing whitespace (including the `\r` of CRLF files).
        let window = &text[start..end];
        let trimmed_start = window.trim_start();
        start += window.len() - trimmed_start.len();
        let snippet = trimmed_start.trim_end();
        let snippet_end = start + snippet.len();

        let highlights = self
            .matches
            .iter()
            .filter(|range| range.start >= start && range.end <= snippet_end)
            .map(|range| range.start - start..range.end - start)
            .collect();
        LineHit {
            line_number: self.line_number,
            snippet: Arc::from(snippet),
            highlights,
            source_range: first,
        }
    }
}

/// Search one text for a query, grouping matches by line.
///
/// # Arguments
///
/// * `query` - Compiled keywords
/// * `text` - Full file contents
///
/// # Returns
///
/// `None` unless every keyword occurs in `text`; otherwise the total match
/// count and up to [`MAX_LINES_PER_FILE`] matching lines
///
/// # Examples
///
/// ```
/// use markdown_reader::search::{SearchQuery, search_text};
///
/// let query = SearchQuery::parse("fast")?.expect("one keyword");
/// let (count, lines) = search_text(&query, "# Title\nFast and fast.\n").expect("matches");
/// assert_eq!(count, 2);
/// assert_eq!(lines[0].line_number(), 2);
/// # Ok::<(), markdown_reader::search::SearchError>(())
/// ```
pub fn search_text(query: &SearchQuery, text: &str) -> Option<(usize, Vec<LineHit>)> {
    if !query.matches_all_keywords(text) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut hits = Vec::new();
    let mut match_count = 0;
    let mut line_number = 1;
    // Newlines before `counted_until` have already been added to `line_number`.
    let mut counted_until = 0;
    let mut pending: Option<PendingLine> = None;

    for found in query.find_ranges(text) {
        match_count += 1;
        if let Some(line) = pending.as_mut().filter(|line| found.start < line.line.end) {
            line.matches.push(found);
            continue;
        }
        if let Some(line) = pending.take() {
            hits.push(line.finish(text));
        }
        if hits.len() == MAX_LINES_PER_FILE {
            // Keep counting matches, but stop building lines.
            continue;
        }
        // `memchr` counts newlines with SIMD; each byte is scanned only once.
        line_number += memchr::memchr_iter(b'\n', &bytes[counted_until..found.start]).count();
        counted_until = found.start;
        let line_start = memchr::memrchr(b'\n', &bytes[..found.start]).map_or(0, |i| i + 1);
        let line_end =
            memchr::memchr(b'\n', &bytes[found.start..]).map_or(bytes.len(), |i| found.start + i);
        pending = Some(PendingLine {
            line_number,
            line: line_start..line_end,
            matches: vec![found],
        });
    }
    if let Some(line) = pending {
        hits.push(line.finish(text));
    }
    Some((match_count, hits))
}

/// Search many files in parallel.
///
/// Unreadable files are logged and skipped. When `progress` is cancelled,
/// files not yet started are skipped and the partial result is returned.
///
/// # Arguments
///
/// * `fs` - File system to read from
/// * `paths` - Files to search
/// * `query` - Compiled keywords
/// * `progress` - Advanced once per file; checked for cancellation
///
/// # Returns
///
/// One [`FileHits`] per file containing every keyword, in the order of `paths`
pub fn search_files<F>(
    fs: &F,
    paths: &[PathBuf],
    query: &SearchQuery,
    progress: &JobProgress,
) -> Vec<FileHits>
where
    // `?Sized` also accepts trait objects such as `dyn FileSystem`.
    F: FileSystem + ?Sized,
{
    paths
        .par_iter()
        .filter_map(|path| {
            if progress.is_cancelled() {
                return None;
            }
            let result = match fs.read_text(path) {
                Ok(text) => search_text(query, &text).map(|(match_count, lines)| FileHits {
                    path: path.clone(),
                    match_count,
                    lines,
                }),
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "skipping unreadable file");
                    None
                }
            };
            progress.advance();
            result
        })
        // Rayon's `collect` keeps the input order even though work is parallel.
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::memory::MemoryFileSystem;

    fn query(input: &str) -> SearchQuery {
        SearchQuery::parse(input)
            .expect("query compiles")
            .expect("query has keywords")
    }

    #[test]
    fn empty_input_has_no_query() {
        // Arrange + Act
        let parsed = SearchQuery::parse("   \t ").expect("parses");

        // Assert
        assert!(parsed.is_none());
    }

    #[test]
    fn keywords_are_normalized_deduplicated_and_longest_first() {
        // Arrange + Act
        let query = query("Rust rust RUSTACEAN gpui");

        // Assert
        let keywords: Vec<&str> = query.keywords().iter().map(AsRef::as_ref).collect();
        assert_eq!(keywords, vec!["rustacean", "gpui", "rust"]);
    }

    #[test]
    fn matches_are_case_insensitive_including_unicode() {
        // Arrange
        let query = query("ÉTÉ");

        // Act
        let ranges: Vec<_> = query.find_ranges("un été chaud").collect();

        // Assert
        assert_eq!(ranges, vec![3..8]);
    }

    #[test]
    fn regex_metacharacters_are_matched_literally() {
        // Arrange
        let query = query("a.b (x)");

        // Act
        let ranges: Vec<_> = query.find_ranges("axb a.b (x) x").collect();

        // Assert
        assert_eq!(ranges, vec![4..7, 8..11]);
    }

    #[test]
    fn longest_keyword_wins_at_the_same_position() {
        // Arrange
        let query = query("rust rustacean");

        // Act
        let ranges: Vec<_> = query.find_ranges("rustacean rust").collect();

        // Assert
        assert_eq!(ranges, vec![0..9, 10..14]);
    }

    #[test]
    fn all_keywords_are_required_even_when_they_overlap() {
        // Arrange: "bc" only occurs inside a match of "ab".
        let query = query("ab bc");

        // Act + Assert
        assert!(query.matches_all_keywords("xabcx"));
        assert!(!query.matches_all_keywords("ab only"));
    }

    #[test]
    fn search_text_groups_matches_by_line() {
        // Arrange
        let query = query("fox");
        let text = "intro\n  The fox and the fox.\r\nno match\nfox";

        // Act
        let (count, lines) = search_text(&query, text).expect("matches");

        // Assert
        assert_eq!(count, 3);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].line_number(), 2);
        assert_eq!(lines[0].snippet().as_ref(), "The fox and the fox.");
        assert_eq!(lines[0].highlights(), &[4..7, 16..19]);
        assert_eq!(&text[lines[0].source_range()], "fox");
        assert_eq!(lines[1].line_number(), 4);
        assert_eq!(lines[1].highlights().len(), 1);
        assert_eq!(lines[1].highlights()[0], 0..3);
    }

    #[test]
    fn search_text_rejects_text_missing_a_keyword() {
        // Arrange
        let query = query("alpha omega");

        // Act + Assert
        assert!(search_text(&query, "alpha only").is_none());
    }

    #[test]
    fn long_lines_are_clipped_on_char_boundaries_around_the_match() {
        // Arrange: multibyte padding so naive byte slicing would panic.
        let padding = "é".repeat(400);
        let text = format!("{padding}needle{padding}");
        let query = query("needle");

        // Act
        let (_, lines) = search_text(&query, &text).expect("matches");

        // Assert
        let line = &lines[0];
        assert!(line.snippet().len() <= MAX_SNIPPET_BYTES);
        let highlight = line.highlights()[0].clone();
        assert_eq!(&line.snippet()[highlight], "needle");
    }

    #[test]
    fn line_list_is_capped_but_all_matches_are_counted() {
        // Arrange
        let text = "hit\n".repeat(MAX_LINES_PER_FILE + 50);
        let query = query("hit");

        // Act
        let (count, lines) = search_text(&query, &text).expect("matches");

        // Assert
        assert_eq!(count, MAX_LINES_PER_FILE + 50);
        assert_eq!(lines.len(), MAX_LINES_PER_FILE);
        assert_eq!(
            lines[MAX_LINES_PER_FILE - 1].line_number(),
            MAX_LINES_PER_FILE
        );
    }

    #[test]
    fn search_files_returns_matching_files_in_input_order() {
        // Arrange
        let fs = MemoryFileSystem::with_files([
            ("b.md", "gpui and rust"),
            ("a.md", "only rust"),
            ("c.md", "Rust GPUI"),
        ]);
        let paths: Vec<PathBuf> = ["b.md", "a.md", "c.md", "missing.md"]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let progress = JobProgress::new(paths.len());

        // Act
        let results = search_files(&fs, &paths, &query("rust gpui"), &progress);

        // Assert
        let found: Vec<&Path> = results.iter().map(FileHits::path).collect();
        assert_eq!(found, vec![Path::new("b.md"), Path::new("c.md")]);
        assert_eq!(results[0].match_count(), 2);
        assert_eq!(progress.completed(), paths.len());
    }

    #[test]
    fn cancelled_search_skips_remaining_files() {
        // Arrange
        let fs = MemoryFileSystem::with_files([("a.md", "rust")]);
        let paths = vec![PathBuf::from("a.md")];
        let progress = JobProgress::new(1);
        progress.cancel();

        // Act
        let results = search_files(&fs, &paths, &query("rust"), &progress);

        // Assert
        assert!(results.is_empty());
        assert_eq!(progress.completed(), 0);
    }
}
