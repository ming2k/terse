# Keyboard Shortcuts Reference

Complete cheatsheet of the keys `terse-app` actually handles, as implemented by
`handle_key` in `crates/terse-app/src/app.rs`.

---

## 1. Navigation

There are no navigation keybindings. Switch views by clicking the activity-strip
icons on the left edge of the window (Note / Today / Inbox / Library), or the
contextual buttons inside a page (for example *Go to inbox* on the Today page).

| Where | Action |
| :--- | :--- |
| Activity strip | Switch between **Note**, **Today**, **Inbox**, and **Library**. |
| Activity strip `+` | Create a new note. |

---

## 2. Global Shortcuts

| Shortcut | Action |
| :--- | :--- |
| **`Ctrl+S`** | Save immediately (otherwise autosave fires 800 ms after the last keystroke). |
| **`Ctrl+L`** | Toggle light/dark theme; the choice persists in the workspace `meta` table (ADR-0013). |
| **`Ctrl+N`** | Create a new note. |
| **`Ctrl+Shift+I`** | Toggle the in-process runtime DevTools (`Cmd+Option+I` on macOS). Debug builds only: the shell requests `DevtoolsMode::On` under `debug_assertions`, and the shortcut is owned by `liboptics_app`, which strips the key before `build` runs, so it never reaches the editor as formatting input (ADR-0029). |

---

## 3. Note Editor: History and Clipboard

| Shortcut | Action |
| :--- | :--- |
| **`Ctrl+Z`** | Undo. |
| **`Ctrl+Shift+Z`** | Redo. |
| **`Ctrl+Y`** | Redo. |
| **`Ctrl+C`** | Copy the selection as plain text. |
| **`Ctrl+X`** | Cut the selection (copy, then delete as an ordinary undoable edit). |
| **`Ctrl+V`** | Paste; the payload is Markdown-parsed, but stays literal inside code blocks. |

> Selection currently has no `Ctrl+A` binding; `Editor::select_all` exists in
> `terse-editor` but is not wired to a key.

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
| **`Up` / `Down`** | Move the caret | By *visual* line through the retained layout, keeping a goal column. |
| **`Home` / `End`** | Visual line edges | Jump to the start/end of the current wrapped visual line. |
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

---

## 6. Inbox (Quick Capture)

| Shortcut | Action |
| :--- | :--- |
| **`Ctrl+Enter`** (or `Cmd+Enter`) | Commit the capture composer. |
| `Enter` | Newline inside the multi-line composer (not a commit). |

The commit is deferred until after that frame's chrome build, so the composer
cannot re-insert the Return as a newline into the freshly cleared buffer.

---

## 7. Library

| Shortcut | Action |
| :--- | :--- |
| **`Delete`** (bare, no modifiers) | Move the selected note to Trash. |
| `Enter` in the search field | Run the search (same as the *Go* button). |

Delete is ignored while the search field has focus, so editing a query never
trashes a note. Trashed notes are restored or permanently deleted from the
**Trash** section with the *Restore* / *Delete forever…* buttons, not a key.
