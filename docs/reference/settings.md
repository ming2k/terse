# Settings Reference

User-facing preferences in Terse are persisted as `(key, value)` string pairs in
the SQLite `meta` table of the active workspace database (`terse-store`,
ADR-0013). They are not configured through environment variables; see
[Development Environment Variables](../dev/environment-variables.md) for
developer overrides and [Configure Settings and Database](../how-to/configure-settings-and-database.md)
for operational recipes.

## Persisted Keys

| Key | Type / Values | Default | Bounds & Fallback Behavior |
| :--- | :--- | :--- | :--- |
| `settings.theme_mode` | `"light"` \| `"dark"` \| `"auto"` | `"light"` | Unknown values are ignored on load and fall back to the default. `"auto"` follows the OS light/dark preference and falls back to light when unavailable. |
| `settings.font_size` | `f32` (logical px) | `17.0` | Clamped to `12.0..=28.0` on load. Non-numeric values are ignored and fall back to the default. |

## Forward and Backward Compatibility

- Unknown `settings.*` keys in the `meta` table are ignored rather than causing
  a load failure, so opening a workspace written by a newer build degrades
  gracefully.
- Malformed values for known keys are ignored per key; valid sibling settings
  still load normally.
