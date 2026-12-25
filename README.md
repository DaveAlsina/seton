# Seton

> [!NOTE]
> Seton is under active development — features and behavior may change.

A fast, local-first desktop note-taking app built with Rust and [GPUI](https://www.gpui.rs/). Capture thoughts without worrying about folders, attach context (tags, links, images), and find everything later with full-text search, a concept graph, and a calendar view.

*(Yes, `SETON` is `NOTES` backwards.)*

## Highlights

- **Local-first storage** — SQLite + FTS5 full-text search, stored locally on your machine.
- **Rich contexts** — attach tags, URLs (with background title fetching), and images to any note.
- **Markdown & math, live** — notes are plain Markdown but look finished as you type: headings, lists, tables, code blocks and LaTeX math, with the symbols out of sight.
- **Multiple views** — instant search, tag co-occurrence graph, calendar density grid, and Markdown export.
- **Quick-capture overlay** — run `seton capture` (great on a global shortcut) to jot down a note from anywhere.

## Installation

### 1. Prerequisites

Install **Rust 1.95+** via [rustup](https://rustup.rs/):

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustup update stable
```

#### System dependencies

<details open>
<summary><strong>Ubuntu / Debian</strong> (tested on Ubuntu 26.04.1 LTS)</summary>

```bash
sudo apt update
sudo apt install build-essential pkg-config libfontconfig1-dev libxkbcommon-dev libxkbcommon-x11-dev
```

</details>

<details>
<summary><strong>Fedora</strong></summary>

```bash
sudo dnf install gcc pkgconf-pkg-config fontconfig-devel libxkbcommon-devel libxkbcommon-x11-devel
```

</details>

<details>
<summary><strong>Arch Linux</strong></summary>

```bash
sudo pacman -S base-devel pkgconf fontconfig libxkbcommon libxkbcommon-x11
```

</details>

<details>
<summary><strong>macOS</strong></summary>

```bash
xcode-select --install
```

</details>

### 2. Install Seton

#### Option A — Install directly with Cargo (recommended)

```bash
cargo install --git https://github.com/cbr4l0k/seton seton
```

This installs the `seton` binary into `~/.cargo/bin`.

#### Option B — Build from source

```bash
git clone https://github.com/cbr4l0k/seton.git
cd seton
cargo build --release
```

Then install the binary onto your `PATH` (for example `~/.local/bin`):

```bash
mkdir -p "$HOME/.local/bin"
cp target/release/seton "$HOME/.local/bin/seton"
```

*(Alternatively, run `cargo install --path crates/seton` from the repo root.)*

### 3. Linux Desktop Entry (Optional)

To launch Seton from your desktop app launcher (e.g. pressing the Super/Win key):

```bash
mkdir -p "$HOME/.local/share/applications"

cat > "$HOME/.local/share/applications/seton.desktop" <<EOF
[Desktop Entry]
Version=1.0
Type=Application
Name=Seton
GenericName=Note Taking Application
Comment=Your personal notes
Exec=$(command -v seton || echo "$HOME/.local/bin/seton")
Icon=accessories-text-editor
Terminal=false
Categories=Office;Utility;
StartupNotify=true
EOF

chmod 644 "$HOME/.local/share/applications/seton.desktop"
```

## Usage

```bash
seton                  # Open or focus the main window
seton capture          # Toggle the floating quick-capture overlay
seton --help           # Show all CLI flags
```

### Essential Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl/⌘ + Enter` | Save note and start a new one |
| `Ctrl/⌘ + S` | Save note in place |
| `Ctrl/⌘ + N` | New note |
| `Ctrl/⌘ + K` | Search notes |
| `Ctrl/⌘ + T` | Add tag or URL context |
| `Enter` | Start writing in the open note |
| `Ctrl/⌘ + click` | Open a link in a note |
| `Ctrl/⌘ + \` | Show / hide the notes rail |
| `Ctrl/⌘ + G` | Toggle concept graph |
| `Ctrl/⌘ + D` | Toggle calendar |
| `Ctrl/⌘ + ,` | Open settings |

### Formatting Shortcuts

These work while writing, on the selection or on the word (or line) at the caret. Press again to undo the format. Notes are saved as plain Markdown; typing the symbols yourself works too.

| Shortcut | Format | Written as |
| --- | --- | --- |
| `Ctrl/⌘ + B` | Bold | `**text**` |
| `Ctrl/⌘ + I` | Italic | `*text*` |
| `Ctrl/⌘ + U` | Underline | `<u>text</u>` |
| `Ctrl/⌘ + Shift + X` | Strikethrough | `~~text~~` |
| `Ctrl/⌘ + Shift + B` | Quote | `> text` |
| `Ctrl/⌘ + Shift + L` | Bulleted list | `- text` |
| `Ctrl/⌘ + Shift + O` | Numbered list | `1. text` |

`Enter` continues a list and leaves it from an empty item; `Tab` and `Shift + Tab` nest items. Links, code and equations show their source while the caret is in them.

### Data Directory

Seton stores its database and images in your OS data directory (`com.seton.thoughtinbox`). Override it with `SETON_DATA_DIR`.

## Development

```bash
cargo run -p seton
cargo test
```

See [docs/gpui-architecture.md](docs/gpui-architecture.md) for the crate layout and UI architecture.
