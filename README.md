<p align="center">
  <img src="crates/zed/resources/app-icon-zedi.png" width="136" alt="Zedi">
</p>

<h1 align="center">Zedi</h1>

<p align="center">
  <strong>A Zed fork with a one-letter I(DEA).</strong>
</p>

<p align="center">
  <strong>English</strong> · <a href="./README.zh-CN.md">简体中文</a>
</p>

[Zed](https://github.com/zed-industries/zed) with the everyday JetBrains workflows stock Zed is missing: Search Everywhere, inline Show Usages, Choose Implementation, Quick Definition, Recent Locations, Paste from History, Git change popovers, selection history, and a JetBrains gutter. Everything is on by default, and it installs alongside official Zed without touching it.

## Stock Zed vs. Zedi

| JetBrains Workflow                                                                                                    | Stock Zed                                  | Zedi (default)                                                                                                                              |
| --------------------------------------------------------------------------------------------------------------------- | ------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------- |
| **Search Everywhere** (double <kbd>Shift</kbd>)                                                                       | Command palette / separate finders         | Unified 6-tab popup (`All`, `Types`, `Files`, `Symbols`, `Actions`, `Text`)                                                                 |
| **Show Usages** (<kbd>Alt</kbd>+<kbd>F7</kbd> / <kbd>Cmd</kbd>-click)                                                 | Full-tab multibuffer                       | Inline popup at cursor with live preview below                                                                                              |
| **Choose Implementation** (<kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>B</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>B</kbd>)  | Multibuffer or full picker                 | Compact one-click declaration chooser (also via gutter arrow)                                                                               |
| **Quick Definition** (<kbd>Alt</kbd>+<kbd>Space</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd>)                | Jumps away to the definition               | Peeks at the definition in a popup without moving your cursor                                                                               |
| **Find Tool Window** (optional)                                                                                       | New multibuffer tab every time             | Reusable right-hand pane (`adjacent_pane`)                                                                                                  |
| **Recent Locations** (<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd>)   | Recent files only                          | Recently visited or edited code spots with live preview                                                                                     |
| **Paste from History** (<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd>) | System clipboard only                      | Searchable last 50 copies & cuts with preview                                                                                               |
| **Git Hunk Popover & Selection History**                                                                              | Inline diff expansion; file history only   | Floating hunk popover with rollback/copy + `Show History for Selection`                                                                     |
| **JetBrains Gutter**                                                                                                  | Separate breakpoint column; no impl arrows | Breakpoints on line numbers + tinted lines, git bar next to code, impl arrows                                                               |
| **Run Anything & Bookmarks**                                                                                          | Different bindings                         | Double <kbd>Ctrl</kbd> for tasks; <kbd>F3</kbd> / <kbd>Alt</kbd>+<kbd>F3</kbd> / <kbd>Cmd</kbd>+<kbd>F3</kbd> (<kbd>F11</kbd> on Linux/Win) |
| **Side-by-Side Install**                                                                                              | —                                          | Isolated `Zedi.app`, `~/.config/zedi`, `zedi` CLI, and `zedi://` links                                                                      |

## What Zedi adds

### Search Everywhere

Double-tap <kbd>Shift</kbd> (`search_everywhere::Toggle`) for one popup with six tabs: **All**, **Types**, **Files**, **Symbols**, **Actions**, and **Text**. Press <kbd>Tab</kbd> / <kbd>Shift</kbd>+<kbd>Tab</kbd> to switch, with **All** grouped by kind.

- Open it empty for recent files in **All** / **Files**, or every available action with its shortcut in **Actions**.
- Files, actions, and project-local LSP symbols are fuzzy-matched (including `foo::Bar` paths), keeping external dependencies and ignored files out of the way.
- The **Text** tab searches text across project files and jumps straight to the matching line and column.
- <kbd>Enter</kbd> opens a regular tab (never a transient preview tab) or runs an action; <kbd>Cmd</kbd>+<kbd>Enter</kbd> opens in a split.
- Drag any edge to resize, drag the tab bar to move, double-click the tab bar to re-center. Size and position persist.

### Inline LSP Navigation: Show Usages, Choose Implementation & Quick Definition

With `"lsp_results_location": "popup"` and `"code_lens": "on"` enabled by default, code navigation stays anchored right next to your code:

- **Show Usages** (<kbd>Alt</kbd>+<kbd>F7</kbd>, <kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>F7</kbd>, <kbd>Cmd</kbd>-click on a definition, or an `"N references"` code lens) opens right below the symbol with its kind, name, declaring file, and count. Single-click previews a row below without losing your spot; double-click or <kbd>Enter</kbd> jumps (<kbd>Cmd</kbd>+<kbd>Enter</kbd> splits). Type to filter, drag to resize, <kbd>Esc</kbd> to close.
- **Choose Implementation / Declaration** (<kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>B</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>B</kbd>, an `"N implementations"` code lens, a gutter implementation arrow, or any Go to Definition / Type Definition / Declaration with multiple targets) opens a compact, no-preview list like `Shape for Circle (in shapes.rs[18])`. One click or <kbd>Enter</kbd> jumps immediately.
- **Quick Definition** (<kbd>Alt</kbd>+<kbd>Space</kbd> on macOS, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> on Linux & Windows; `lsp_locations::QuickDefinition`) shows the symbol's definition in a preview-focused popup right below the cursor without jumping away, even when there is only a single definition.
- **Prefer IDEA's Find tool window?** Set `"lsp_results_location": "adjacent_pane"`. Results land in a single reusable pane on the right instead of piling up tabs. <kbd>Enter</kbd> opens back in the original pane; <kbd>Esc</kbd> closes the results.

### Recent Locations

Press <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> on macOS (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> on Linux & Windows; `recent_locations::Toggle`) to jump back to recently visited spots across files, each listed with its highlighted line of code above a live preview.

- Press the shortcut again while the popup is open (or click **Show changed only**) to filter down to recently edited locations, with nearby edits collapsed into one entry.
- Type to filter, <kbd>Enter</kbd> to jump, <kbd>Cmd</kbd>+<kbd>Enter</kbd> to open in a split.

### Paste from History

Press <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> on macOS (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> on Linux & Windows; `clipboard_history::PasteFromHistory`) to pick from the last 50 items you copied or cut, including anything newly copied from another app. Each entry shows a full preview below so you can filter and paste earlier snippets without re-copying.

### Git Change Popover & Selection History

- **Git Change Popover** (`"git": { "hunk_popup": true }`, default on): click any git diff bar in the gutter to see the original code in a floating popover without shifting lines around. Syntax-highlighted with word-level diff marks, plus a toolbar to step to the previous/next change, roll back the hunk, expand the diff inline, or copy the original text.
- **Show History for Selection** (`git::ShowHistoryForSelection`, also in the editor context menu): select any lines in a tracked file to view only the commits that touched that line range (`git log -L`) in the Git Graph.

### JetBrains Gutter & Keymap Extras

- **JetBrains Gutter** (`"gutter": { "jetbrains_layout": true }`, default on): click a line number to toggle a breakpoint right on top of it (enabled breakpoint lines get a subtle background tint), the git diff strip moves inward next to the code, and items with implementations get a clickable arrow icon in the gutter to jump to implementations.
- **Run Anything**: double-tap <kbd>Ctrl</kbd> (`task::Spawn`) to launch tasks from anywhere.
- **Bookmarks**: <kbd>F3</kbd> / <kbd>Alt</kbd>+<kbd>F3</kbd> / <kbd>Cmd</kbd>+<kbd>F3</kbd> on macOS (<kbd>F11</kbd> / <kbd>Ctrl</kbd>+<kbd>F11</kbd> / <kbd>Shift</kbd>+<kbd>F11</kbd> on Linux & Windows) to toggle, label, and view bookmarks.

### Runs Alongside Official Zed

Zedi keeps its own app name (`Zedi`), config and data directories (`~/.config/zedi` and `~/Library/Application Support/Zedi` on macOS, with matching `zedi` / `Zedi` paths on Linux and Windows), `zedi` CLI, and `zedi://` links. On macOS it installs as its own `/Applications/Zedi.app` (`dev.zedi.Zedi`). Auto-update is off (an official update would overwrite Zedi with stock Zed), and telemetry is off.

## Download

Every week, after syncing with upstream Zed, a new build for Apple silicon Macs is published to [Releases](https://github.com/mor9x/zedi/releases/latest). Download `Zedi-<version>-<date>-macos-aarch64.zip`, unzip it, and move `Zedi.app` to `/Applications`. The app isn't notarized, so clear the quarantine flag once before opening it:

```bash
xattr -dr com.apple.quarantine /Applications/Zedi.app
```

Zedi doesn't update itself. To update, download a newer release.

## Build & Install

**macOS (app bundle):** Install [Zed's macOS build prerequisites](./docs/src/development/macos.md), then run:

```bash
script/bundle-zedi
```

Builds release, bundles `Zedi.app`, and drops it into `/Applications`.

- Pass `--no-install` to only create `target/release/bundle/osx/Zedi.app`.
- For the `zedi` terminal command (`/usr/local/bin/zedi`), open Zedi and choose **Zedi → Install CLI** in the menu bar.
- `cargo run` runs a dev-channel debug build right next to `/Applications/Zedi.app`.

**Linux & Windows (from source):** Follow Zed's [Linux](./docs/src/development/linux.md) or [Windows](./docs/src/development/windows.md) build prerequisites, then run:

```bash
cargo build --release --bin zedi
```

## Defaults & Tweaks

Everything above is on out of the box. Override anything in `~/.config/zedi/settings.json`:

```jsonc
{
    "base_keymap": "JetBrains", // includes double-Shift, Quick Definition, Recent Locations, Paste from History, etc.
    "lsp_results_location": "popup", // "adjacent_pane", "picker", or "multi_buffer"
    "code_lens": "on", // "off" or "menu"
    "gutter": { "jetbrains_layout": true },
    "git": { "hunk_popup": true },
}
```

If you switch `base_keymap` away from `"JetBrains"` and still want specific shortcuts, bind actions like `search_everywhere::Toggle`, `lsp_locations::QuickDefinition`, `recent_locations::Toggle`, or `clipboard_history::PasteFromHistory` in `~/.config/zedi/keymap.json`.

Bringing your `~/.config/zed/settings.json` over? Copy it to `~/.config/zedi/settings.json` and remove any explicit `"base_keymap": "Zed"` or `"lsp_results_location": "multi_buffer"` lines so Zedi's defaults take over.

## Staying Close to Zed

Zedi keeps its diff small. Every day, the [`zedi_release.yml`](.github/workflows/zedi_release.yml) workflow merges upstream `zed/main` into `main`, like GitHub's **Sync fork** button. Every week, it also publishes a release.

<details>
<summary>Merging upstream by hand (for example, to resolve conflicts)</summary>

```bash
git remote add zed https://github.com/zed-industries/zed.git
git fetch zed
git merge zed/main
```

</details>

## License

Based on [Zed](https://github.com/zed-industries/zed) by Zed Industries (`GPL-3.0-or-later`, with `Apache-2.0` components where marked).

Zedi is an independent fork and is not affiliated with or endorsed by Zed Industries or JetBrains. JetBrains, IntelliJ IDEA, RustRover, and WebStorm are trademarks of JetBrains s.r.o.
