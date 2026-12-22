//! Markdown to Microsoft Word (.docx) conversion.
//!
//! The Markdown is parsed into an mdast syntax tree with the `markdown` crate
//! (the same parser the viewer uses) and mapped onto real Word constructs:
//! heading styles (visible in Word's navigation pane), numbered and bulleted
//! lists, tables, hyperlinks, block quotes and monospaced code blocks.
//! Images are exported as their alt text.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{self, Cursor};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use docx_rs::{
    AbstractNumbering, AlignmentType, BreakType, Docx, Hyperlink, HyperlinkType, IndentLevel,
    Level, LevelJc, LevelOverride, LevelText, LineSpacing, NumberFormat, Numbering, NumberingId,
    Paragraph, Run, RunFonts, Shading, ShdType, SpecialIndentType, Start, Style, StyleType, Table,
    TableCell, TableRow, WidthType,
};
use markdown::ParseOptions;
use markdown::mdast::Node;
use rayon::prelude::*;

use crate::fs::FileSystem;
use crate::progress::JobProgress;

/// File extension of exported documents.
pub const DOCX_EXTENSION: &str = "docx";

/// Abstract numbering definition used by bulleted lists.
const BULLET_ABSTRACT_ID: usize = 1;
/// Abstract numbering definition used by ordered lists.
const ORDERED_ABSTRACT_ID: usize = 2;
/// Word supports nine list levels (0-8).
const LIST_LEVELS: usize = 9;
/// Indentation per list level, in twentieths of a point (720 = 0.5 inch).
const LIST_INDENT_TWIPS: i32 = 720;
/// Hanging indent between a list marker and its text.
const LIST_HANGING_TWIPS: i32 = 360;
/// Indentation per block-quote level.
const QUOTE_INDENT_TWIPS: i32 = 567;

const BODY_FONT: &str = "Calibri";
const CODE_FONT: &str = "Consolas";
const CODE_SHADING: &str = "F2F2F2";
const LINK_COLOR: &str = "0563C1";
const HEADING_COLOR: &str = "1F3864";
/// Heading font sizes in half-points, for levels 1-6.
const HEADING_SIZES: [usize; 6] = [36, 30, 26, 24, 22, 22];

/// Errors produced while exporting Markdown to Word.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// The Markdown file could not be read.
    #[error("cannot read {}: {source}", path.display())]
    Read {
        /// File that failed to read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The Word file could not be written.
    #[error("cannot write {}: {source}", path.display())]
    Write {
        /// File that failed to write.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The parser rejected the document (only possible for MDX syntax errors).
    #[error("cannot parse Markdown: {0}")]
    Parse(String),
    /// The parser panicked on this input (a known `markdown` 1.0 issue).
    #[error("the Markdown parser failed on this document")]
    ParserPanicked,
    /// The .docx package could not be assembled.
    #[error("cannot build the Word document: {0}")]
    Package(String),
}

/// One file that failed during a folder export.
#[derive(Debug)]
pub struct ExportFailure {
    path: PathBuf,
    error: ExportError,
}

impl ExportFailure {
    /// The Markdown file that failed.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Why it failed.
    pub fn error(&self) -> &ExportError {
        &self.error
    }
}

/// Outcome of [`export_folder`].
#[derive(Debug, Default)]
pub struct FolderExportReport {
    exported: usize,
    failures: Vec<ExportFailure>,
}

impl FolderExportReport {
    /// Number of files converted successfully.
    pub fn exported(&self) -> usize {
        self.exported
    }

    /// Files that could not be converted, in input order.
    pub fn failures(&self) -> &[ExportFailure] {
        &self.failures
    }
}

/// Convert a Markdown document into the bytes of a .docx file.
///
/// # Arguments
///
/// * `markdown` - Markdown source (CommonMark + GitHub extensions)
///
/// # Returns
///
/// The complete .docx package
///
/// # Errors
///
/// Returns [`ExportError::ParserPanicked`] or [`ExportError::Parse`] if the
/// source cannot be parsed, and [`ExportError::Package`] if the package cannot
/// be written.
///
/// # Examples
///
/// ```
/// use markdown_reader::export::markdown_to_docx;
///
/// let bytes = markdown_to_docx("# Title\n\nSome **bold** text.")?;
/// // A .docx file is a ZIP archive, which starts with "PK".
/// assert_eq!(&bytes[..2], b"PK");
/// # Ok::<(), markdown_reader::export::ExportError>(())
/// ```
pub fn markdown_to_docx(markdown: &str) -> Result<Vec<u8>, ExportError> {
    let tree = parse_markdown(markdown)?;
    pack(DocxBuilder::convert(&tree).into_docx())
}

/// Convert Markdown text and write it to `destination`.
///
/// # Arguments
///
/// * `fs` - File system to write to
/// * `markdown` - Markdown source
/// * `destination` - Path of the .docx file to create or replace
///
/// # Errors
///
/// Returns the errors of [`markdown_to_docx`], or [`ExportError::Write`].
pub fn export_document<F>(fs: &F, markdown: &str, destination: &Path) -> Result<(), ExportError>
where
    F: FileSystem + ?Sized,
{
    let bytes = markdown_to_docx(markdown)?;
    fs.write(destination, &bytes)
        .map_err(|source| ExportError::Write {
            path: destination.to_path_buf(),
            source,
        })
}

/// The .docx path a Markdown file is exported to, mirroring its location
/// below `root` inside `output_dir`.
///
/// # Arguments
///
/// * `root` - Folder the Markdown files were found in
/// * `file` - Markdown file below `root`
/// * `output_dir` - Destination folder
///
/// # Returns
///
/// `output_dir/<path relative to root>.docx`; files outside `root` are placed
/// directly in `output_dir`
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use markdown_reader::export::docx_path_for;
///
/// let path = docx_path_for(Path::new("notes"), Path::new("notes/a/b.md"), Path::new("out"));
/// assert_eq!(path, Path::new("out/a/b.docx"));
/// ```
pub fn docx_path_for(root: &Path, file: &Path, output_dir: &Path) -> PathBuf {
    let relative = file
        .strip_prefix(root)
        .ok()
        .or_else(|| file.file_name().map(Path::new))
        .unwrap_or(file);
    output_dir.join(relative).with_extension(DOCX_EXTENSION)
}

/// Export every file in `files` to Word, in parallel.
///
/// The folder structure below `root` is recreated in `output_dir`. A failing
/// file does not stop the others; failures are collected in the report.
///
/// # Arguments
///
/// * `fs` - File system to read from and write to
/// * `root` - Folder the files were found in
/// * `files` - Markdown files to export
/// * `output_dir` - Destination folder
/// * `progress` - Advanced once per file; checked for cancellation
///
/// # Returns
///
/// How many files were exported and which failed
pub fn export_folder<F>(
    fs: &F,
    root: &Path,
    files: &[PathBuf],
    output_dir: &Path,
    progress: &JobProgress,
) -> FolderExportReport
where
    F: FileSystem + ?Sized,
{
    let outcomes: Vec<Result<(), ExportFailure>> = files
        .par_iter()
        .filter_map(|file| {
            if progress.is_cancelled() {
                return None;
            }
            let outcome = fs
                .read_text(file)
                .map_err(|source| ExportError::Read {
                    path: file.clone(),
                    source,
                })
                .and_then(|markdown| {
                    export_document(fs, &markdown, &docx_path_for(root, file, output_dir))
                })
                .map_err(|error| ExportFailure {
                    path: file.clone(),
                    error,
                });
            progress.advance();
            Some(outcome)
        })
        .collect();

    let exported = outcomes.iter().filter(|outcome| outcome.is_ok()).count();
    let failures = outcomes.into_iter().filter_map(Result::err).collect();
    FolderExportReport { exported, failures }
}

/// Parse Markdown with the same extensions the viewer enables.
fn parse_markdown(markdown: &str) -> Result<Node, ExportError> {
    let mut options = ParseOptions::gfm();
    options.constructs.frontmatter = true;
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    // `markdown` 1.0 can panic on some inputs (wooorm/markdown-rs#275). The
    // closure only reads its arguments, so no broken state can leak out of a
    // caught panic; `AssertUnwindSafe` records that reasoning for the compiler.
    catch_unwind(AssertUnwindSafe(|| markdown::to_mdast(markdown, &options)))
        .map_err(|_| ExportError::ParserPanicked)?
        .map_err(|message| ExportError::Parse(message.to_string()))
}

/// Prepare text for a Word run.
///
/// Line breaks become spaces (a Markdown soft line break reads as a space,
/// while Word would drop it and glue the words together), and characters
/// XML 1.0 forbids (other ASCII control characters, except tab) are removed
/// because they would make Word refuse to open the file.
///
/// Rust note: `Cow` ("clone on write") returns the borrowed input untouched in
/// the common case and only allocates a new `String` when something changes.
fn word_text(text: &str) -> Cow<'_, str> {
    if !text.contains(|c: char| c < ' ' && c != '\t') {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .filter_map(|c| match c {
                '\n' => Some(' '),
                '\t' => Some(c),
                _ if c < ' ' => None,
                _ => Some(c),
            })
            .collect(),
    )
}

/// Character formatting inherited by nested inline nodes.
///
/// Rust note: `'a` is a *lifetime*: `link` borrows a URL from the syntax tree
/// and the compiler checks that the tree outlives this value.
#[derive(Debug, Clone, Copy, Default)]
struct InlineStyle<'a> {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: Option<&'a str>,
}

/// A formatted run of text, plus the hyperlink it belongs to, if any.
struct StyledRun<'a> {
    run: Run,
    link: Option<&'a str>,
}

/// Layout inherited by nested block nodes.
#[derive(Debug, Clone, Copy, Default)]
struct BlockContext {
    list_depth: usize,
    quote_depth: usize,
}

impl BlockContext {
    /// Left indentation for a paragraph that carries no list marker.
    fn indent(self) -> i32 {
        // Depths are tiny (bounded by nesting in a text file); the casts cannot overflow.
        self.list_depth as i32 * LIST_INDENT_TWIPS + self.quote_depth as i32 * QUOTE_INDENT_TWIPS
    }
}

/// A top-level element of the Word body.
enum BodyElement {
    Paragraph(Box<Paragraph>),
    Table(Box<Table>),
}

/// Walks the mdast tree and accumulates Word elements.
struct DocxBuilder<'a> {
    body: Vec<BodyElement>,
    numberings: Vec<Numbering>,
    /// Link reference definitions (`[id]: url`), keyed by normalized identifier.
    definitions: HashMap<String, &'a str>,
    /// List marker for the next paragraph: (numbering instance, level).
    pending_marker: Option<(usize, usize)>,
    /// Text inserted before the next paragraph's content (task boxes, footnote labels).
    pending_prefix: Option<Cow<'static, str>>,
}

impl<'a> DocxBuilder<'a> {
    /// Convert a whole syntax tree.
    fn convert(tree: &'a Node) -> Self {
        let mut definitions = HashMap::new();
        collect_definitions(tree, &mut definitions);
        let mut builder = Self {
            body: Vec::new(),
            numberings: Vec::new(),
            definitions,
            pending_marker: None,
            pending_prefix: None,
        };
        builder.block(tree, BlockContext::default());
        builder
    }

    /// Convert a block-level node (and its descendants).
    fn block(&mut self, node: &'a Node, context: BlockContext) {
        match node {
            Node::Root(root) => self.blocks(&root.children, context),
            Node::Paragraph(paragraph) => {
                let paragraph = self.inline_paragraph(&paragraph.children, InlineStyle::default());
                self.push_paragraph(paragraph, context);
            }
            Node::Heading(heading) => {
                let level = usize::from(heading.depth.clamp(1, 6));
                let paragraph = self
                    .inline_paragraph(&heading.children, InlineStyle::default())
                    .style(&format!("Heading{level}"));
                self.push_paragraph(paragraph, context);
            }
            Node::Blockquote(quote) => {
                let nested = BlockContext {
                    quote_depth: context.quote_depth + 1,
                    ..context
                };
                self.blocks(&quote.children, nested);
            }
            Node::List(list) => self.list(list, context),
            Node::ListItem(item) => self.blocks(&item.children, context),
            Node::Code(code) => self.code_block(&code.value, context),
            Node::Math(math) => self.code_block(&math.value, context),
            Node::Table(table) => self.table(table),
            Node::ThematicBreak(_) => {
                let paragraph = Paragraph::new()
                    .add_run(Run::new().add_text("* * *"))
                    .align(AlignmentType::Center);
                self.push_paragraph(paragraph, context);
            }
            Node::Html(html) => {
                let paragraph =
                    Paragraph::new().add_run(Run::new().add_text(word_text(&html.value)));
                self.push_paragraph(paragraph, context);
            }
            Node::FootnoteDefinition(footnote) => {
                let label = footnote.label.as_deref().unwrap_or(&footnote.identifier);
                self.pending_prefix = Some(Cow::Owned(format!("[{label}] ")));
                self.blocks(&footnote.children, context);
            }
            // Metadata and definitions are not rendered (the viewer hides them too).
            Node::Definition(_) | Node::Yaml(_) | Node::Toml(_) => {}
            // MDX constructs are disabled in `parse_markdown`, so they never occur.
            Node::MdxjsEsm(_)
            | Node::MdxFlowExpression(_)
            | Node::MdxJsxFlowElement(_)
            | Node::MdxTextExpression(_)
            | Node::MdxJsxTextElement(_) => {}
            // Rows and cells only appear inside tables; treat strays as plain blocks.
            Node::TableRow(row) => self.blocks(&row.children, context),
            Node::TableCell(cell) => {
                let paragraph = self.inline_paragraph(&cell.children, InlineStyle::default());
                self.push_paragraph(paragraph, context);
            }
            // Inline nodes never sit directly in a block container in mdast;
            // wrap a stray one in its own paragraph rather than dropping it.
            Node::Text(_)
            | Node::InlineCode(_)
            | Node::InlineMath(_)
            | Node::Emphasis(_)
            | Node::Strong(_)
            | Node::Delete(_)
            | Node::Break(_)
            | Node::Link(_)
            | Node::LinkReference(_)
            | Node::Image(_)
            | Node::ImageReference(_)
            | Node::FootnoteReference(_) => {
                let paragraph =
                    self.inline_paragraph(std::slice::from_ref(node), InlineStyle::default());
                self.push_paragraph(paragraph, context);
            }
        }
    }

    fn blocks(&mut self, nodes: &'a [Node], context: BlockContext) {
        for node in nodes {
            self.block(node, context);
        }
    }

    /// Convert a list: every item's first block receives the list marker.
    fn list(&mut self, list: &'a markdown::mdast::List, context: BlockContext) {
        let level = context.list_depth.min(LIST_LEVELS - 1);
        // A fresh numbering instance per list restarts the count at `start`.
        let id = self.numberings.len() + 1;
        let numbering = if list.ordered {
            let start = list.start.map_or(1, |start| start as usize);
            Numbering::new(id, ORDERED_ABSTRACT_ID)
                .add_override(LevelOverride::new(level).start(start))
        } else {
            Numbering::new(id, BULLET_ABSTRACT_ID)
        };
        self.numberings.push(numbering);

        let nested = BlockContext {
            list_depth: context.list_depth + 1,
            ..context
        };
        for item in &list.children {
            self.pending_marker = Some((id, level));
            if let Node::ListItem(item) = item {
                self.pending_prefix = item
                    .checked
                    .map(|checked| Cow::Borrowed(if checked { "[x] " } else { "[ ] " }));
            }
            self.block(item, nested);
        }
        self.pending_marker = None;
    }

    /// Convert a fenced/indented code block (or display math) to one shaded,
    /// monospaced paragraph with a line break per source line.
    fn code_block(&mut self, code: &str, context: BlockContext) {
        let style = InlineStyle {
            code: true,
            ..InlineStyle::default()
        };
        let paragraph =
            code.lines()
                .enumerate()
                .fold(Paragraph::new(), |paragraph, (index, line)| {
                    let paragraph = if index == 0 {
                        paragraph
                    } else {
                        paragraph.add_run(Run::new().add_break(BreakType::TextWrapping))
                    };
                    paragraph.add_run(styled_run(line, style))
                });
        self.push_paragraph(paragraph, context);
    }

    /// Convert a GFM table; the first row is the header and is bold.
    fn table(&mut self, table: &'a markdown::mdast::Table) {
        let rows = table
            .children
            .iter()
            .enumerate()
            .filter_map(|(row_index, row)| match row {
                Node::TableRow(row) => Some((row_index, row)),
                _ => None,
            })
            .map(|(row_index, row)| {
                let header = InlineStyle {
                    bold: row_index == 0,
                    ..InlineStyle::default()
                };
                let cells = row
                    .children
                    .iter()
                    .map(|cell| {
                        let children = cell.children().map_or(&[][..], Vec::as_slice);
                        TableCell::new().add_paragraph(self.inline_paragraph(children, header))
                    })
                    .collect();
                TableRow::new(cells)
            })
            .collect();
        let table = Table::new(rows).width(5000, WidthType::Pct);
        self.body.push(BodyElement::Table(Box::new(table)));
    }

    /// Apply list markers, prefixes and indentation, then append the paragraph.
    fn push_paragraph(&mut self, mut paragraph: Paragraph, context: BlockContext) {
        if let Some(prefix) = self.pending_prefix.take() {
            paragraph.children.insert(
                0,
                docx_rs::ParagraphChild::Run(Box::new(Run::new().add_text(prefix))),
            );
        }
        if let Some((id, level)) = self.pending_marker.take() {
            paragraph = paragraph.numbering(NumberingId::new(id), IndentLevel::new(level));
        } else if context.list_depth > 0 || context.quote_depth > 0 {
            paragraph = paragraph.indent(Some(context.indent()), None, None, None);
        }
        if context.quote_depth > 0 {
            paragraph = paragraph.style("Quote");
        }
        self.body.push(BodyElement::Paragraph(Box::new(paragraph)));
    }

    /// Build a paragraph from inline nodes, grouping linked runs into hyperlinks.
    fn inline_paragraph(&self, nodes: &'a [Node], style: InlineStyle<'a>) -> Paragraph {
        let mut runs = Vec::new();
        for node in nodes {
            self.collect_runs(node, style, &mut runs);
        }
        let mut paragraph = Paragraph::new();
        let mut runs = runs.into_iter().peekable();
        while let Some(StyledRun { run, link }) = runs.next() {
            let Some(url) = link else {
                paragraph = paragraph.add_run(run);
                continue;
            };
            // Gather every consecutive run of the same link into one hyperlink.
            let mut hyperlink = Hyperlink::new(url, HyperlinkType::External).add_run(run);
            while let Some(next) = runs.next_if(|next| next.link == Some(url)) {
                hyperlink = hyperlink.add_run(next.run);
            }
            paragraph = paragraph.add_hyperlink(hyperlink);
        }
        paragraph
    }

    /// Flatten an inline node into formatted runs.
    fn collect_runs(&self, node: &'a Node, style: InlineStyle<'a>, runs: &mut Vec<StyledRun<'a>>) {
        let mut push = |text: &str, style: InlineStyle<'a>| {
            runs.push(StyledRun {
                run: styled_run(text, style),
                link: style.link,
            });
        };
        match node {
            Node::Text(text) => push(&text.value, style),
            Node::InlineCode(code) => push(
                &code.value,
                InlineStyle {
                    code: true,
                    ..style
                },
            ),
            Node::InlineMath(math) => push(
                &math.value,
                InlineStyle {
                    code: true,
                    ..style
                },
            ),
            Node::Html(html) => push(&html.value, style),
            Node::Image(image) => push(
                &image_placeholder(&image.alt),
                InlineStyle {
                    italic: true,
                    ..style
                },
            ),
            Node::ImageReference(image) => {
                push(
                    &image_placeholder(&image.alt),
                    InlineStyle {
                        italic: true,
                        ..style
                    },
                );
            }
            Node::FootnoteReference(footnote) => {
                let label = footnote.label.as_deref().unwrap_or(&footnote.identifier);
                push(&format!("[{label}]"), style);
            }
            Node::Break(_) => runs.push(StyledRun {
                run: Run::new().add_break(BreakType::TextWrapping),
                link: style.link,
            }),
            Node::Emphasis(node) => self.collect_children(
                &node.children,
                InlineStyle {
                    italic: true,
                    ..style
                },
                runs,
            ),
            Node::Strong(node) => self.collect_children(
                &node.children,
                InlineStyle {
                    bold: true,
                    ..style
                },
                runs,
            ),
            Node::Delete(node) => self.collect_children(
                &node.children,
                InlineStyle {
                    strike: true,
                    ..style
                },
                runs,
            ),
            Node::Link(link) => {
                self.collect_children(
                    &link.children,
                    InlineStyle {
                        link: Some(&link.url),
                        ..style
                    },
                    runs,
                );
            }
            Node::LinkReference(reference) => {
                let link = self
                    .definitions
                    .get(&normalize_identifier(&reference.identifier))
                    .copied();
                self.collect_children(&reference.children, InlineStyle { link, ..style }, runs);
            }
            // Block-level or invisible nodes inside inline content: keep any text they hold.
            Node::Root(_)
            | Node::Paragraph(_)
            | Node::Heading(_)
            | Node::Blockquote(_)
            | Node::List(_)
            | Node::ListItem(_)
            | Node::Code(_)
            | Node::Math(_)
            | Node::Table(_)
            | Node::TableRow(_)
            | Node::TableCell(_)
            | Node::ThematicBreak(_)
            | Node::FootnoteDefinition(_)
            | Node::Definition(_)
            | Node::Yaml(_)
            | Node::Toml(_)
            | Node::MdxjsEsm(_)
            | Node::MdxFlowExpression(_)
            | Node::MdxJsxFlowElement(_)
            | Node::MdxTextExpression(_)
            | Node::MdxJsxTextElement(_) => {
                if let Some(children) = node.children() {
                    self.collect_children(children, style, runs);
                }
            }
        }
    }

    fn collect_children(
        &self,
        nodes: &'a [Node],
        style: InlineStyle<'a>,
        runs: &mut Vec<StyledRun<'a>>,
    ) {
        for node in nodes {
            self.collect_runs(node, style, runs);
        }
    }

    /// Assemble styles, numbering and body into a Word document.
    fn into_docx(self) -> Docx {
        let mut docx = Docx::new()
            .default_fonts(
                RunFonts::new()
                    .ascii(BODY_FONT)
                    .hi_ansi(BODY_FONT)
                    .cs(BODY_FONT),
            )
            .default_size(22)
            .default_line_spacing(LineSpacing::new().after(120))
            .add_style(quote_style())
            .add_abstract_numbering(list_definition(BULLET_ABSTRACT_ID, false))
            .add_abstract_numbering(list_definition(ORDERED_ABSTRACT_ID, true));
        for level in 1..=HEADING_SIZES.len() {
            docx = docx.add_style(heading_style(level));
        }
        for numbering in self.numberings {
            docx = docx.add_numbering(numbering);
        }
        for element in self.body {
            docx = match element {
                BodyElement::Paragraph(paragraph) => docx.add_paragraph(*paragraph),
                BodyElement::Table(table) => docx.add_table(*table),
            };
        }
        docx
    }
}

/// Serialize a Word document into .docx (ZIP) bytes.
fn pack(docx: Docx) -> Result<Vec<u8>, ExportError> {
    let mut buffer = Cursor::new(Vec::new());
    docx.build()
        .pack(&mut buffer)
        .map_err(|error| ExportError::Package(error.to_string()))?;
    Ok(buffer.into_inner())
}

/// Record every `[id]: url` definition so reference links can be resolved.
fn collect_definitions<'a>(node: &'a Node, definitions: &mut HashMap<String, &'a str>) {
    if let Node::Definition(definition) = node {
        definitions
            .entry(normalize_identifier(&definition.identifier))
            // CommonMark: the first definition of an identifier wins.
            .or_insert(&definition.url);
    }
    for child in node.children().into_iter().flatten() {
        collect_definitions(child, definitions);
    }
}

/// Normalize a link label for matching (case-insensitive, collapsed whitespace).
fn normalize_identifier(identifier: &str) -> String {
    identifier
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn image_placeholder(alt: &str) -> String {
    if alt.is_empty() {
        "[Image]".to_owned()
    } else {
        format!("[Image: {alt}]")
    }
}

fn code_fonts() -> RunFonts {
    RunFonts::new()
        .ascii(CODE_FONT)
        .hi_ansi(CODE_FONT)
        .cs(CODE_FONT)
}

fn code_shading() -> Shading {
    Shading::new().shd_type(ShdType::Clear).fill(CODE_SHADING)
}

/// Create a run of `text` with the given character formatting.
fn styled_run(text: &str, style: InlineStyle<'_>) -> Run {
    let mut run = Run::new().add_text(word_text(text));
    if style.bold {
        run = run.bold();
    }
    if style.italic {
        run = run.italic();
    }
    if style.strike {
        run = run.strike();
    }
    if style.code {
        run = run.fonts(code_fonts()).shading(code_shading());
    }
    if style.link.is_some() {
        run = run.color(LINK_COLOR).underline("single");
    }
    run
}

/// Paragraph style for heading `level` (1-6), using Word's built-in style
/// names so headings appear in the navigation pane and tables of contents.
fn heading_style(level: usize) -> Style {
    Style::new(format!("Heading{level}"), StyleType::Paragraph)
        .name(format!("heading {level}"))
        .based_on("Normal")
        .next("Normal")
        .bold()
        .size(HEADING_SIZES[level - 1])
        .color(HEADING_COLOR)
        .outline_lvl(level - 1)
}

fn quote_style() -> Style {
    Style::new("Quote", StyleType::Paragraph)
        .name("Quote")
        .based_on("Normal")
        .italic()
        .color("595959")
}

/// Numbering definition for bulleted (`ordered == false`) or ordered lists.
fn list_definition(id: usize, ordered: bool) -> AbstractNumbering {
    const BULLETS: [&str; 3] = ["\u{2022}", "\u{25E6}", "\u{25AA}"];
    const ORDERED_FORMATS: [&str; 3] = ["decimal", "lowerLetter", "lowerRoman"];
    (0..LIST_LEVELS).fold(AbstractNumbering::new(id), |numbering, level| {
        let (format, text) = if ordered {
            (ORDERED_FORMATS[level % 3], format!("%{}.", level + 1))
        } else {
            ("bullet", BULLETS[level % 3].to_owned())
        };
        // Levels are below 9, so the cast cannot overflow.
        let indent = (level as i32 + 1) * LIST_INDENT_TWIPS;
        numbering.add_level(
            Level::new(
                level,
                Start::new(1),
                NumberFormat::new(format),
                LevelText::new(text),
                LevelJc::new("left"),
            )
            .indent(
                Some(indent),
                Some(SpecialIndentType::Hanging(LIST_HANGING_TWIPS)),
                None,
                None,
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::memory::MemoryFileSystem;

    /// Convert Markdown and return the generated `word/document.xml`.
    fn document_xml(markdown: &str) -> String {
        let tree = parse_markdown(markdown).expect("parses");
        let document = DocxBuilder::convert(&tree).into_docx().build().document;
        String::from_utf8(document).expect("document XML is UTF-8")
    }

    #[test]
    fn produces_a_zip_package() {
        // Arrange + Act
        let bytes = markdown_to_docx("# Hello\n\nWorld").expect("exports");

        // Assert
        assert_eq!(&bytes[..2], b"PK");
    }

    #[test]
    fn headings_use_word_heading_styles() {
        // Arrange + Act
        let xml = document_xml("# One\n\n### Three");

        // Assert
        assert!(xml.contains(r#"<w:pStyle w:val="Heading1" />"#));
        assert!(xml.contains(r#"<w:pStyle w:val="Heading3" />"#));
    }

    #[test]
    fn inline_formatting_maps_to_run_properties() {
        // Arrange + Act
        let xml = document_xml("**bold** *italic* ~~gone~~ `code`");

        // Assert
        assert!(xml.contains("<w:b />"));
        assert!(xml.contains("<w:i />"));
        assert!(xml.contains("<w:strike />"));
        assert!(xml.contains(CODE_FONT));
    }

    #[test]
    fn links_become_hyperlinks_including_reference_links() {
        // Arrange + Act
        let xml = document_xml(
            "[inline](https://a.example) and [ref][Docs]\n\n[docs]: https://b.example",
        );

        // Assert
        assert_eq!(xml.matches("<w:hyperlink").count(), 2);
    }

    #[test]
    fn each_list_gets_its_own_numbering_and_nested_levels() {
        // Arrange
        let markdown = "1. one\n2. two\n   - nested\n\n- bullet";

        // Act
        let tree = parse_markdown(markdown).expect("parses");
        let numberings = DocxBuilder::convert(&tree).numberings.len();
        let xml = document_xml(markdown);

        // Assert
        assert_eq!(numberings, 3);
        assert!(xml.contains(r#"<w:ilvl w:val="1" />"#));
    }

    #[test]
    fn task_list_items_get_checkbox_prefixes() {
        // Arrange + Act
        let xml = document_xml("- [x] done\n- [ ] todo");

        // Assert
        assert!(xml.contains("[x] "));
        assert!(xml.contains("[ ] "));
    }

    #[test]
    fn tables_are_exported_with_every_cell() {
        // Arrange + Act
        let xml = document_xml("| A | B |\n|---|---|\n| 1 | 2 |");

        // Assert
        assert_eq!(xml.matches("<w:tc>").count(), 4);
    }

    #[test]
    fn code_blocks_keep_every_line() {
        // Arrange + Act
        let xml = document_xml("```rust\nfn main() {}\nlet x = 1;\n```");

        // Assert
        assert!(xml.contains("fn main() {}"));
        assert!(xml.contains("let x = 1;"));
        assert!(xml.contains(r#"<w:br w:type="textWrapping" />"#));
    }

    #[test]
    fn front_matter_is_not_exported() {
        // Arrange + Act
        let xml = document_xml("---\ntitle: secret\n---\n\nBody");

        // Assert
        assert!(!xml.contains("secret"));
        assert!(xml.contains("Body"));
    }

    #[test]
    fn word_text_only_allocates_when_text_changes() {
        // Arrange + Act
        let clean = word_text("tab\tok");
        let dirty = word_text("soft\r\nbreak\u{7}!");

        // Assert
        assert!(matches!(clean, Cow::Borrowed("tab\tok")));
        assert_eq!(dirty, "soft break!");
    }

    #[test]
    fn soft_line_breaks_keep_words_apart() {
        // Arrange + Act
        let xml = document_xml("first line\nsecond line");

        // Assert
        assert!(xml.contains("first line second line"));
    }

    #[test]
    fn docx_path_mirrors_folder_structure() {
        // Arrange
        let root = Path::new("notes");

        // Act
        let inside = docx_path_for(root, Path::new("notes/sub/page.md"), Path::new("out"));
        let outside = docx_path_for(root, Path::new("elsewhere/page.md"), Path::new("out"));

        // Assert
        assert_eq!(inside, Path::new("out/sub/page.docx"));
        assert_eq!(outside, Path::new("out/page.docx"));
    }

    #[test]
    fn export_folder_converts_files_and_reports_failures() {
        // Arrange
        let fs = MemoryFileSystem::with_files([("notes/a.md", "# A"), ("notes/sub/b.md", "B")]);
        let files: Vec<PathBuf> = ["notes/a.md", "notes/sub/b.md", "notes/missing.md"]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let progress = JobProgress::new(files.len());

        // Act
        let report = export_folder(&fs, Path::new("notes"), &files, Path::new("out"), &progress);

        // Assert
        assert_eq!(report.exported(), 2);
        assert_eq!(report.failures().len(), 1);
        assert_eq!(report.failures()[0].path(), Path::new("notes/missing.md"));
        assert!(matches!(
            report.failures()[0].error(),
            ExportError::Read { .. }
        ));
        assert!(fs.bytes("out/a.docx").is_some());
        assert!(fs.bytes("out/sub/b.docx").is_some());
        assert_eq!(progress.completed(), 3);
    }
}
