# Keyboard Shortcuts Reference

Use these shortcuts while the note editor has focus.

---

## 1. Navigation

Use the sidebar to search and open notes. Right-click a note for export and trash actions.

| Where | Action |
| :--- | :--- |
| Trash in the left toolbar | Right-click a trashed note to restore or permanently delete it, or use **Empty** in the Trash header to clear all trashed notes. |
| Notes header `+` (left toolbar when the list is hidden) | Create a new note. |
| Sidebar edge divider | Drag to resize the notes panel. |

---

## 2. Global Shortcuts

| Shortcut | Action |
| :--- | :--- |
| **`Ctrl+K`** | Open the command palette to jump to a note or run an action. With the caret in a nonempty fenced code block, **Copy code** copies the body without the fences. Escape closes the palette. |
| **`Ctrl+F`** | Open workspace search and focus the search field. Escape returns to Notes. |
| **`Ctrl+,`** | Open or close Settings. Escape also closes Settings. |
| **`Ctrl+\`** | Toggle the notes sidebar. |
| **`Ctrl+S`** | Save immediately. Autosave is scheduled after 800 ms idle or five seconds since the first unsaved edit, whichever comes first. |
| **`Ctrl+L`** | Toggle light/dark theme; the choice persists in the workspace `settings` table. |
| **`Ctrl+N`** | Create a new note. |
| **`Ctrl+Shift+I`** | Toggle runtime DevTools in debug builds when Portico includes developer tools. |

---

## 3. Note Editor: History and Clipboard

| Shortcut | Action |
| :--- | :--- |
| **`Ctrl+Z`** | Undo. |
| **`Ctrl+Shift+Z`** | Redo. |
| **`Ctrl+Y`** | Redo. |
| **`Ctrl+A`** | Select the whole note. |
| **`Ctrl+C`** | Copy selected Markdown source as plain text, including formatting markers. |
| **`Ctrl+X`** | Cut the selection (copy, then delete as an ordinary undoable edit). |
| **`Ctrl+V`** | Paste text or an image. Text keeps empty lines and Markdown comments. Terse converts CRLF and CR to LF. |
| **`Ctrl+Shift+M`** | Open the file picker to archive a local image into the workspace blob store and insert it at the caret. |

---

### What happens to line breaks?

In ordinary prose, **Enter** and **Shift+Enter** each copy as one newline.
Press Enter twice to include a blank line. Automatic wrapping adds nothing to
the clipboard. Selecting only a newline shows a short highlight at the end
of the row. Saving a note keeps the distinction between the two keys.
Pasting plain text back into an empty paragraph gives each ordinary line its
own block, so the spacing can change.

Pasting two plain lines into the middle of a word keeps the surrounding text
on the first and last lines. If the paste contains a heading, list, quote,
divider, fenced block or table, Terse places the group on separate rows to
keep its Markdown structure. Inside code or display math the paste stays
literal. Undo restores the original text and selection in one step.

### Images, delayed replies and large selections

In prose, Terse archives clipboard images and single-line paths to existing
local image files in the workspace. A path with a line break stays text.
Inside fenced code or display math, paste requests text only. When replacing
a selection, the earlier end determines how Terse handles the paste.

Keep the selection in place until the paste completes. Moving it, editing
the note or switching notes cancels a pending paste. Terse accepts one
request at a time. It waits up to two seconds for a text reply after the
optional image check. On Linux a timed-out request can reserve the clipboard
for up to five seconds from the text request while late replies are discarded.
On Wayland, middle-click in the editor to paste the primary selection at the
current caret. If two native replies could overlap, Terse cancels both.

For a single text paste or cut the safe limit is **1,048,571 UTF-8 bytes**.
A larger delivery may be incomplete. Terse displays a warning and leaves the
note and selection unchanged. Use smaller sections or export the note for a
large transfer. You can still copy a larger selection to another application.

## 4. Note Editor: Formatting

| Shortcut | Action |
| :--- | :--- |
| **`Ctrl+B`** | Toggle **bold** (`**`). |
| **`Ctrl+I`** | Toggle *italic* (`*`). |
| **`Ctrl+Shift+X`** | Toggle ~~strikethrough~~ (`~~`). |
| **`Ctrl+\``** | Toggle `inline code` (`` ` ``). |
| **`Ctrl+Shift+H`** | Toggle ==highlight== (`==`). |
| **`Ctrl+E`** | Toggle the focused block between paragraph and fenced code block. |
| **`Ctrl+M`** | Toggle the focused block between paragraph and display math (`$$`). |
| **Click checkbox** | Toggle a task item (`- [ ] ` ↔ `- [x] `) directly in place. |
| **`Ctrl+Click` link** | Open an external `http://`, `https://`, or `mailto:` link in the system browser (`Cmd+Click` on macOS). |

---

## 5. Note Editor: Motion and Editing

| Shortcut | Action | Boundary semantics |
| :--- | :--- | :--- |
| **`Left` / `Right`** | Move the caret | One grapheme cluster (UAX #29); never splits a codepoint. |
| **`Ctrl+Left` / `Ctrl+Right`** | Move by word | Uses the platform's word-modifier convention (`Alt` on macOS). Word movement, word deletion and double-click selection keep combined characters intact. |
| **`Up` / `Down`** | Move the caret | Move by painted visual row while preserving the horizontal goal position across short rows. |
| **`Home` / `End`** | Visual line edges | Jump to the start/end of the current painted visual line. |
| **`Ctrl+Home` / `Ctrl+End`** | Document edges | Jump to the very start/end of the document. |
| **`Shift` + any motion** | Extend the selection | Anchors at the previous caret position. |
| **`Enter`** | Split block | In prose, start a new block with paragraph spacing. Lists, quotes, tables and fences have contextual Enter behavior. |
| **`Shift+Enter`** | Line break | Insert one visible line break inside the block, with normal line spacing and no marker continuation. |
| **`Backspace`** | Delete back | At offset 0, merges into the previous block. |
| **`Ctrl+Backspace`** | Delete word back | Same platform word-modifier as above. |
| **`Delete`** | Delete forward | At block end, merges the following block in. |
| **`Ctrl+Delete`** | Delete word forward | |
| **`Tab` / `Shift+Tab`** | Indent / outdent | Rewrites the block's leading indentation as text. |
| **`Escape`** | Cancel IME preedit | While composing, every other key belongs to the IME candidate window. |
