# Terse contributor guidance

<!-- BEGIN DOCGOV DIRECTIVES -->
## Documentation governance <!-- @docgov-anchor -->

- Keep the [recovery guide](docs/how-to/configure-settings-and-database.md)
  aligned with the CLI, backup retention and on-disk admission rules.
  Public guides should work without internal developer documentation.
- Preserve accepted [architecture decisions](docs/adr/index.md) as history.
  For a changed persistence contract, document the decision, alternatives
  and verification in a new ADR and update the index.
- Use disposable synthetic workspaces for fault injection, migration tests
  and recovery drills. Keep historical SQL fixtures intact. Add the new
  fixture and replay coverage with each format change.
- The [persistence checks](docs/dev/standards/persistence-guardrails.md) cover
  migrations, writes, recovery and fixture history. Run the core checks for
  store or editor changes and the full checks for desktop or CLI changes.
  Run `docgov check` for documentation changes.
<!-- END DOCGOV DIRECTIVES -->
