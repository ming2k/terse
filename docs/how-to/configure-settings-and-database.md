# Configure settings, back up and recover a workspace

## 1. Choose a local workspace

Terse uses the platform application data folder for `workspace.sqlite`.
On Linux the usual path is `~/.local/share/terse/workspace.sqlite`. Use a
local filesystem that supports SQLite locking and durable writes. Give each
workspace a separate filename. If a relative path starts with a dash,
prefix it with `./`, for example `terse --verify ./-notes.sqlite`.
A bare option in place of a path exits with status 2.

```bash
mkdir -p "$HOME/Research"
terse --create "$HOME/Research/papers.sqlite"
terse --db "$HOME/Research/papers.sqlite"
```

`--create` initializes a new file in an existing directory without launching
a window. `--db` can create a workspace on first use. If the database is
missing but `<database>.terse-lock` or `<database>.backups` remains, automatic
creation stops. Check the path and recover the old data first. Use `--create`
only when you intend to start over. Neither command initializes over an
existing empty file or detached SQLite sidecars. Unrelated databases and
unsupported versions are refused. The editor requires a writable file.

One editor can hold the advisory lock per database. A lock file can remain
after exit. **Never delete a lock file, WAL, shared-memory file or journal
to force an open.** Close other clients and check the selected path and its
permissions. Preserve the whole directory if opening continues to fail.
Committed changes may still be in the WAL. Use the backup command below to
transfer an active workspace.

### Upgrading older workspaces

Close older clients. Preserve an independent copy of the closed workspace
directory, including SQLite sidecars, any v6 `blobs/` directory and old
backups. Allow free space for staging copies, media import, a rollback image
and the journal. Opening a supported v1–v6 workspace with `--db` upgrades it
to v7. Terse checks a private candidate before installing it. Missing or
altered tracked media stop conversion. Unsupported changes to the schema,
including custom tables or triggers, and invalid legacy text ranges can also
block opening or conversion. Preserve the original directory. Recover a
known good copy and retry on that copy.

The unrotated `<database>.pre-vN-<nonce>.sqlite` is the pre-upgrade image.
**Keep the old `blobs/` with v6 images.** For rollback, work on a copy in a
separate directory with the matching older client. Save any later changes
separately before reverting. Never point an older build at the upgraded file.

## 2. Switching themes

Open Settings with **Ctrl+,** or the bottom button on the left toolbar.
Choose Light (default), Dark or System. **Ctrl+L** toggles light and dark.

## 3. Editor appearance and behavior

Open **Settings → Appearance** to choose a theme, font, size and line
height. The default is 16 logical pixels with 1.5 line height. Terse keeps
saved sizes and line heights, including an explicit 17 px. Use **Ctrl+=**
or **Ctrl+-** to adjust the font between 12 and 28 pixels. Turn on
**Full-width editor** for long lines or wide tables.

Under **Markdown**, adjust heading scale, quote bars, code and math shading,
and list and quote continuation. Write `# ` before a title to style it as a
heading. An ordinary first line remains body text. Under **Application**,
choose whether to start with the sidebar open, show counts and blink the caret.

Code uses the system monospace font. At the default body size, fenced code
uses 14 logical pixels and 1.5 line height. Leave the opening fence unlabeled
or use `text` or `log` for plain terminal output. For syntax colours, add
`rust`, `python` or `bash` immediately after the opening backticks. Unknown
labels stay plain.

To copy a block without the fences, hover over it and click **Copy code**
in the upper right. If the header is off screen or crowded, place the caret
inside the block and choose **Copy code** from **Ctrl+K**. The copy preserves
indentation and intentional blank lines. Visual wrapping adds no characters.

Changes are saved to the current workspace. See the [settings reference](../reference/settings.md).

## 4. Verify, back up and restore

A v7 snapshot contains committed notes, captures, settings and managed media.
Use a new filename in an existing destination directory for each copy.
The following commands operate without a window on the current format.

```bash
terse --verify "$HOME/Research/papers.sqlite"
terse --backup "$HOME/Research/papers.sqlite" /mnt/backup/papers-01.sqlite
terse --verify-strict /mnt/backup/papers-01.sqlite
terse --restore /mnt/backup/papers-01.sqlite "$HOME/Research/recovered.sqlite"
terse --verify-strict "$HOME/Research/recovered.sqlite"
terse --db "$HOME/Research/recovered.sqlite"
```

Check each exit status before proceeding. Verification checks structure,
foreign keys, titles, full-text content, attachment references and managed
bytes. Missing or corrupt managed media fail both verification modes.
A note or capture may already contain a `blob://` URI with no corresponding
managed attachment. `--verify` reports these counts and can still succeed.
Use `--verify-strict` to require zero unresolved references. Exit status 0
means success, 1 signals an operational or verification failure, and 2
indicates invalid arguments. On failure keep all copies. An unresolved URI
alone cannot supply missing bytes.

Backup and restore preserve the workspace identity. Choose a fresh destination
with no existing file, journals, lock or backup directory. To recover a rolling
snapshot or a v7 `<database>.pre-gc-<nonce>.sqlite` image, use its path as
the input to `--restore`. Editing reserved recovery images directly is
blocked. Compare notes, search results and images before selecting the
restored copy as your working file. Changes in different copies do not
synchronize.

### Recover when verification asks you to rebuild search

An earlier version can have a different title for the same Markdown source.
If verification reports “rebuild search before publishing a snapshot”,
preserve the input and choose a new filename outside the backup directory.
The source can be either the current v7 workspace or a reserved v7 snapshot.

```bash
terse --reindex-copy /mnt/backup/papers-01.sqlite "$HOME/Research/reindexed.sqlite"
terse --verify-strict "$HOME/Research/reindexed.sqlite"
terse --db "$HOME/Research/reindexed.sqlite"
```

Check each command's exit status before continuing. The first command
rebuilds note titles and search indexes on a temporary copy and verifies it
before publishing. It never overwrites an existing file. It cannot repair
damaged notes or recover missing attachments. Strict verification also
reports unresolved references. Compare notes, search results, trash and
images before using the copy. Retain the original until you are satisfied.

### Automatic local snapshots

The app checks existing workspaces in the background on launch. For a newly
created workspace the first check is after 15 minutes. While running, Terse
targets one verified snapshot every 20 hours and retries a failed check
after 15 minutes. Look beside the database under
`<database>.backups/<workspace-id>/snapshot-<timestamp>.sqlite`.

Rotation keeps the five newest verified snapshots belonging to that workspace
and the five newest that pass strict verification. Usually these are the same
five files. If attachment references no longer resolve, Terse may keep up to
ten verified snapshots so recent text and earlier attachments remain available.
Failed validation of the new snapshot leaves the previous recovery points
in place. Pre-upgrade and pre-GC images are kept outside rotation.
Damaged, unrelated and previously opened copies may consume additional space.
Each snapshot can cost about one full database image. Keep separate backups
on independent storage for device loss. Protect snapshots, legacy files,
exports and recovery drafts like the original data. Deleting a note from the
workspace does not erase historical copies.

### Portable exports

Choose a fresh Markdown filename. Export can replace an existing ordinary
`.md` or `.markdown` file. It refuses to replace SQLite databases, journals,
managed snapshots and existing recovery drafts. Generated assets can reuse
an existing file only when its bytes match. Keep the exported Markdown and
the adjacent assets directory together. Terse replaces spaces and characters
that could change the meaning of a Markdown link with underscores. For
example, `My Notes.md` uses `My_Notes_assets/`.

## 5. Recover unsaved text

Stop typing for 800 ms or press **Ctrl+S** to request a save. Continuous
input also schedules a save after five seconds. If saving fails, keep the
window open, resolve the reported problem and retry or export the current
draft. A failed save blocks switching notes.

On a normal close with a failed final save, Terse exits with an error and
tries to write `recovery/<workspace-id>/note-<id>-v<version>-<time>/draft.md`
beside the workspace or in the user's local app data directory. Check the
next launch notice for the directory. With attachments it also attempts
`portable.md` and an assets folder. The source draft can survive even if the
asset export failed. Compare the text with the saved note, reconcile manually
and retain the original until you verify the result. A draft preserves text.
Only a database snapshot preserves block identities and document history
metadata. Forced termination or a failure on both volumes can lose unsaved
edits.
