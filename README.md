# Markdown Reader

Markdown Reader is a fast, GPU-accelerated desktop application for reading and
searching Markdown notes. It supports both individual documents and large
folders, and can convert Markdown documents into Microsoft Word `.docx` files.

Built with Rust and [GPUI](https://github.com/zed-industries/zed).

## Features

- Render and navigate CommonMark and GitHub-Flavored Markdown files
- Open Markdown files directly from the title bar or command line
- Browse folders with a searchable Markdown file tree
- Find text within the open document
- Search every Markdown file in a folder with parallel, case-insensitive matching
- Jump from folder search results to the matching line in the document
- Export one document or an entire folder to Microsoft Word
- Preserve headings, paragraphs, emphasis, links, lists, tables, quotes, and code blocks
- Represent images as their alt text in Word exports
- Follow the system light/dark theme or switch themes manually
- Reopen the last folder and document, and remember the theme and text size
- Return to recent files and folders from the title bar or welcome screen
- Drag and drop a file or folder onto the window to open it
- Zoom the document text from 50% to 200%
- Run folder searches and exports in the background with cancellation and progress
- Respect `.gitignore`, `.ignore`, hidden directories, `target`, and `node_modules`

## Supported Markdown files

Markdown Reader recognizes these extensions, regardless of letter case:

- `.md`
- `.markdown`
- `.mdown`
- `.mkd`
- `.mkdn`
- `.mdwn`

## Requirements

- Rust and Cargo with Rust 2024 edition support (Rust 1.85 or newer)
- A desktop environment supported by GPUI

On Windows, the GPUI application can be run directly through Cargo.

## Installation

Clone the repository and enter the project directory:

```powershell
git clone <repository-url>
cd MarkdownReader
cargo build --release
```

Replace `<repository-url>` with the GitHub repository URL.

## Running

Start Markdown Reader:

```powershell
cargo run
```

Open a file at startup:

```powershell
cargo run -- C:\path\to\notes.md
```

Open a folder at startup:

```powershell
cargo run -- C:\path\to\notes
```

For a release build without Cargo wrapper output:

```powershell
cargo build --release
.\target\release\markdown_reader.exe C:\path\to\notes.md
```

Set the application log level with `RUST_LOG`:

```powershell
$env:RUST_LOG="debug"
cargo run
```

The default log level is `info`.

## Usage

### Open and browse

Use **Open** to choose a Markdown file or **Folder** to browse a directory.
Markdown Reader recursively scans folders for supported file types while
skipping ignored paths and hidden directories.

Without a path on the command line, the application reopens the last folder and
document. Settings are stored in `%APPDATA%\markdown_reader\settings.json` on
Windows. Once you pick a theme, it is kept; to follow the system theme again,
close the application and remove the `theme` entry from that file.

### Search

To search the open document:

1. Press `Ctrl+F`, or click the search icon in the document header.
2. Enter one or more keywords.
3. Press `F3` or `Shift+F3` to move to the next or previous match.

To search a folder:

1. Open a folder.
2. Press `Ctrl+Shift+F`, or use the search field in the sidebar.
3. Enter keywords separated by spaces.

Folder search requires every entered keyword to occur in a matching file.
Matching is Unicode-aware and case-insensitive. Characters are treated literally,
so punctuation in a search is not interpreted as regular-expression syntax.

### Export to Word

Use **Export to Word** or `Ctrl+E` to save the open document as a `.docx` file.
Use **Export folder** or `Ctrl+Shift+E` to choose an output directory and convert
every Markdown file in the open folder.

Folder exports preserve the relative directory structure below the output folder.
If individual files fail, the export continues and reports the failures.

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+O` | Open file |
| `Ctrl+Shift+O` | Open folder |
| `Ctrl+F` | Find in document |
| `Ctrl+Shift+F` | Find in folder |
| `F3` | Next document match |
| `Shift+F3` | Previous document match |
| `Ctrl+E` | Export open document |
| `Ctrl+Shift+E` | Export open folder |
| `Ctrl+Shift+T` | Toggle light/dark theme |
| `Ctrl++` | Larger document text |
| `Ctrl+-` | Smaller document text |
| `Ctrl+0` | Normal document text size |
| `Ctrl+Q` | Quit |

On macOS, the `Ctrl` shortcuts use `Cmd` instead.

## Word export support

Word export includes:

- Heading styles compatible with Word's navigation pane
- Paragraph text
- Bold and italic text
- Bulleted and numbered lists
- Links
- Tables
- Block quotes
- Monospaced code blocks
- Images represented by alt text

YAML front matter and MDX-specific nodes are not exported as document content.

## Project structure

```text
src/
  main.rs       Application entry point and GPUI window setup
  lib.rs        Public core module declarations
  fs.rs         File-system access and Markdown folder discovery
  search.rs     Document and folder search logic
  export.rs     Markdown-to-.docx conversion
  progress.rs   Shared progress and cancellation state
  settings.rs   Settings remembered between sessions
  ui/
    mod.rs      UI actions and keyboard bindings
    reader.rs   Main application state and document loading
    render.rs   Window layout and controls
    find.rs     In-document find bar
    folder.rs   Folder browser and folder-wide search
    export.rs   Document and folder export jobs
    recent.rs   Recent files and folders
    session.rs  Restoring and saving the session
    jobs.rs     Background-job progress handling
    tests.rs    Headless GPUI integration tests
```

The core file-system, search, export, and progress modules are independent of
the GPUI presentation layer, making the reusable logic easier to test.

## Development

Format the source:

```powershell
cargo fmt
```

Run all tests:

```powershell
cargo test
```

Run Clippy with warnings treated as errors:

```powershell
cargo clippy -- -D warnings
```

Build the application:

```powershell
cargo build
```

Generated build output is stored in `target/`, which is excluded from Git.
Tests include unit coverage for search and export behavior, plus headless GPUI
integration tests for UI actions.

## Architecture notes

- `ignore` walks folders and skips excluded or hidden paths
- `rayon` performs folder search and export work in parallel
- `regex-automata` and `memchr` provide fast, Unicode-aware search
- `markdown` parses CommonMark and GitHub Markdown syntax
- `docx-rs` creates Microsoft Word `.docx` packages
- `tracing` provides structured application logging

## Contributing

Contributions are welcome. Before submitting a change:

1. Add focused tests for new behavior.
2. Run `cargo fmt --check`.
3. Run `cargo test`.
4. Run `cargo clippy -- -D warnings`.

Keep UI state, file-system access, search, export, and reusable logic separated
according to the existing module boundaries.
