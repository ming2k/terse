# Settings Reference

User-facing preferences in Terse are persisted as `(key, value)` string pairs in
the SQLite `settings` table of the active workspace database.
See [Configure settings and recover a workspace](../how-to/configure-settings-and-database.md).

## Persisted Keys

| Key | Type / Values | Default | Bounds & Fallback Behavior |
| :--- | :--- | :--- | :--- |
| `settings.theme_mode` | `"light"` \| `"dark"` \| `"auto"` | `"light"` | Unknown values are ignored on load and fall back to the default. `"auto"` follows the OS light/dark preference and falls back to light when unavailable. |
| `settings.font_size` | `f32` (logical px) | `17.0` | Clamped to `12.0..=28.0` on load. Non-numeric values are ignored and fall back to the default. |
| `settings.body_font` | sans, serif, mono | sans | Uses the generic Optics font family. Code retains its monospace style. |
| `settings.line_height` | 1.4, 1.7, 2.0 | 1.7 | Body line height as a multiple of font size. |
| `settings.wide_page` | boolean | false | Use available editor width beyond the default 40 em measure. |
| `settings.compact_headings` | boolean | false | Reduce heading size relative to body text. |
| `settings.accent_quotes` | boolean | false | Use the theme accent for quote bars. |
| `settings.code_background` | boolean | true | Shade fenced code and math blocks. |
| `settings.continue_markers` | boolean | true | Continue lists and quotes on Enter. |
| `settings.open_sidebar` | boolean | true | Show the notes panel at startup. |
| `settings.show_counts` | boolean | true | Show word and character counts when space permits. |
| `settings.blink_caret` | boolean | true | Blink the editor caret when idle. |

## Forward and Backward Compatibility

- Unknown keys and future values of known keys survive unrelated preference changes. A newer unsupported
  database format is refused before any preference updates.
- Malformed values fall back per key. Database read errors propagate to the
  application and prevent an accidental rewrite with defaults.
