# Harbor 0.1.0 beta

Harbor is a desktop client for MySQL, MariaDB, PostgreSQL and SQLite. This beta includes SQL editing, table browsing and staged edits, connection safeguards, data export, backup and restore, and redesigned dialogs and menus.

## Before using the beta

- Test with disposable data first and keep independent backups. Staged grid edits require Apply. SQL executed in the console runs immediately.
- The beta targets Linux x86-64 and requires a Wayland session. The release artifact still needs to be built and verified before publication.
- Screen-reader behavior, physical window movement and clean-install behavior still need manual validation on Linux.
- Production and read-only controls are client safeguards. Use appropriately restricted database credentials for enforcement.

## Moving from an earlier development build

The application identifier is `io.jberaldo.harbor`. On first launch, if the new configuration directory does not exist, Harbor copies regular files from `com.example.harbor` into it. The old directory is retained. Subsequent changes are independent, so avoid alternating between the old and new builds when relying on shared drafts.

Release builds look for a saved password under the new system keyring service and fall back to the previous service when needed. Saving or removing a password also removes its previous keyring entry. On macOS debug builds, opted-in passwords are stored in an unencrypted local development file. Back up sensitive configuration and confirm the copied profiles before deleting anything from the previous installation.

## Release verification

Before publishing, confirm CI passes on the release commit, run the database integration suite, and test each packaged artifact on a clean supported system. Check connection, query execution, grid edits and recovery, backup and restore, keyboard focus, accessibility and both window drag targets. Record the test platforms and results with the release. Publish checksums and the corresponding source with the artifacts.

See the [build and packaging guide](development/building.md) and [workspace guide](guide/workspace.md) for installation and usage details.
