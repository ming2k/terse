# Keyboard Shortcuts Reference

Complete cheatsheet of the keys `terse-app` actually handles, as implemented by
`handle_key` in `crates/terse-app/src/app.rs`.

---

## 1. Navigation

Use the sidebar to search and open notes. Right-click a note for export and trash actions.

| Where | Action |
| :--- | :--- |
| Trash in the left toolbar | Restore a note or confirm permanent deletion. |
| Notes header `+` (status bar when the list is hidden) | Create a new note. |

---

## 2. Global Shortcuts

| Shortcut | Action |
| :--- | :--- |
| **`Ctrl+F`** | Open workspace search and focus the search field. Escape returns to Notes. |
| **`Ctrl+,`** | Open or close Settings. Escape also closes Settings. |
| **`Ctrl+\`** | Toggle the notes sidebar. |
| **`Ctrl+S`** | Save immediately. Autosave is scheduled after 800 ms idle or five seconds since the first unsaved edit, whichever comes first. |
| **`Ctrl+L`** | Toggle light/dark theme; the choice persists in the workspace `settings` table. |
| **`Ctrl+N`** | Create a new note. |
| **`Ctrl+Shift+I`** | Toggle the in-process runtime DevTools (`Cmd+Option+I` on macOS). Debug builds only: the shell requests `DevtoolsMode::On` under `debug_assertions`, and the shortcut is owned by `liboptics_app`, which strips the key before `build` runs, so it never reaches the editor as formatting input (ADR-0003). |

---

## 3. Note Editor: History and Clipboard

| Shortcut | Action |
| :--- | :--- |
| **`Ctrl+Z`** | Undo. |
| **`Ctrl+Shift+Z`** | Redo. |
| **`Ctrl+Y`** | Redo. |
| **`Ctrl+A`** | Select the whole note. |
| **`Ctrl+C`** | Copy the selection as plain text. |
| **`Ctrl+X`** | Cut the selection (copy, then delete as an ordinary undoable edit). |
| **`Ctrl+V`** | Paste; clipboard images and local image paths are archived into the workspace blob store (`![...](blob://<hash>)`), while text preserves empty lines and Markdown comments. Clipboard line endings are normalized to LF. |
| **`Ctrl+Shift+M`** | Open the file picker to archive a local image into the workspace blob store and insert it at the caret. |

---

## 4. Note Editor: Formatting

| Shortcut | Action |
| :--- | :--- |
| **`Ctrl+B`** | Toggle **bold** (`**`). |
| **`Ctrl+I`** | Toggle *italic* (`*`). |
| **`Ctrl+E`** | Toggle the focused block between paragraph and fenced code block. |
| **`Ctrl+M`** | Toggle the focused block between paragraph and display math (`$$`). |

---

## 5. Note Editor: Motion and Editing

| Shortcut | Action | Boundary semantics |
| :--- | :--- | :--- |
| **`Left` / `Right`** | Move the caret | One grapheme cluster (UAX #29); never splits a codepoint. |
| **`Ctrl+Left` / `Ctrl+Right`** | Move by word | Uses the platform's word-modifier convention (`Alt` on macOS). |
| **`Up` / `Down`** | Move the caret | Keep the same Markdown source column across wrapped rows. Each grapheme counts once, including markers. Short rows stop at the end and preserve the goal column. |
| **`Home` / `End`** | Source row edges | Jump to the start/end of the current wrapped Markdown source row. |
| **`Ctrl+Home` / `Ctrl+End`** | Document edges | Jump to the very start/end of the document. |
| **`Shift` + any motion** | Extend the selection | Anchors at the previous caret position. |
| **`Enter`** | Split block | Splits at the caret into two blocks. |
| **`Shift+Enter`** | Soft break | Inserts a literal `\n` instead of splitting the block. |
| **`Backspace`** | Delete back | At offset 0, merges into the previous block. |
| **`Ctrl+Backspace`** | Delete word back | Same platform word-modifier as above. |
| **`Delete`** | Delete forward | At block end, merges the following block in. |
| **`Ctrl+Delete`** | Delete word forward | |
| **`Tab` / `Shift+Tab`** | Indent / outdent | Rewrites the block's leading indentation as text. |
| **`Escape`** | Cancel IME preedit | While composing, every other key belongs to the IME candidate window. |
