# How to Configure Settings and Database

This guide covers configuring workspace database locations, toggling visual themes,
adjusting typography settings, and managing automated snapshot backups.

---

## 1. Choosing a Database Path

By default, Terse stores all notes, blocks, relations, and settings in a single
SQLite database located at:

- **Linux**: `~/.local/share/terse/workspace.sqlite`
- **macOS**: `~/Library/Application Support/terse/workspace.sqlite`
- **Windows**: `%APPDATA%\terse\workspace.sqlite`

### Running Against a Custom Workspace
You can run Terse against a dedicated project vault, a USB drive, or an isolated
scratch database using the `--db` flag:

```bash
# Launch against a dedicated research workspace
terse --db ~/Research/papers.sqlite

# Launch against a temporary scratch database for testing
terse --db /tmp/scratch.sqlite
```

If the target database does not exist, Terse creates it automatically and applies
all schema migrations.

### Single-Instance Advisory Lock
To prevent two windows from racing autosave over one database, Terse takes an
exclusive advisory lock on `<data-dir>/terse.lock` at startup (the lock lives
beside the database, not on it — SQLite manages its own file locking). If
another Terse instance already holds it, the second instance exits with a clear
message instead of silently overwriting the first one's edits.

---

## 2. Switching Themes

Terse provides two carefully calibrated color palettes inherited from the Wisp
design language:

- **Light Theme**: Warm paper-like background (`#FBFBFA`), crisp dark text (`#2E2E2E`),
  and subtle blue accenting.
- **Dark Theme**: Low-contrast night background (`#1E1E1E`), soft light text (`#E6E6E6`),
  and muted sapphire blue accents.

### Toggling Themes
- Press **`Ctrl+L`** to cycle between theme modes.
- By default, Terse resolves against your system desktop preference (`system`).
- Your selection is automatically persisted in the `meta` table and remembered
  across application launches.

---

## 3. Editor Font Size

The default body font size is **17.0 pt**, set at a 1.5 line height for optimal reading
cadence and comfortable editing.

- Setting values are persisted under the keys `settings.font_size` in the SQLite
  `meta` table (see the [settings reference](../reference/settings.md)).
- Values are clamped between **12.0 pt** and **28.0 pt** on load to prevent UI
  breakage.

---

## 4. Automated Rolling Snapshot Backups

To guard against hardware failure or accidental overwrites, Terse maintains
non-blocking snapshot backups using SQLite's native `VACUUM INTO`:

- **Location**: Backups are stored in a `backups/` subdirectory beside your database
  file (e.g. `~/.local/share/terse/backups/`).
- **Cadence**: A snapshot is taken at startup when an existing healthy database is
  opened, at most once every 20 hours (gated on the timestamp embedded in the
  newest snapshot's filename, not its mtime). A freshly created or
  just-quarantined database is skipped.
- **Retention**: Terse retains the **5 most recent snapshot files**, automatically
  pruning older snapshots to conserve disk space.
- **Restoration**: A snapshot is a fully valid, standalone SQLite database file.
  To restore from a backup, simply launch Terse with `--db` pointing to the snapshot
  file or copy it over your primary `workspace.sqlite`.
