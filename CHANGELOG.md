# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased] - 2026-05-23

### Added
- Web app installation from URL with automatic manifest detection
- Managed PWA support via Chrome policies (system-wide, requires root)
- Simple `--app` window support for per-user installations (no root required)
- Launch installed apps by name or interactive selection
- List installed apps command
- Remove installed apps command
- Manual PWA installation flow for sites requiring authentication
- Non-interactive mode with `--non-interactive` flag
- Dry-run mode with `--dry-run` flag
- `--version` flag
- Direct manifest URL submission support
- Quality gate enforcement with cyclomatic/cognitive complexity thresholds
- Quality reports with timestamped metrics in `target/debug/metrics/`
- Concurrency optimizations for desktop scanning, policy operations, and manifest parsing
- Icon prefetching and concurrent policy operations during install
- Registry cache for improved performance
- Structured logging via `tracing` crate
- Desktop file Name field patching after install
- Bidirectional URL matching in desktop detection (URL in Name or Exec fields)
- Multiple desktop entry disambiguation prompt
- Ctrl+C signal handling for spawned browser children in launch and manual install flows
- RegistryCache integration for caching installed app registries

### Changed
- Restructured codebase to Clean Architecture (domain/infra/app layers)
- Converted synchronous APIs to async Tokio equivalents
- Replaced VERBOSE static with `tracing` crate for structured logging
- Refactored complex functions to meet quality gate thresholds
- Merged desktop and registry scanning into concurrent operations
- Changed icon handling to PNG-only from HTML
- Improved timeout configuration for managed install polling
- Consolidated XDG path handling to the `directories` crate

### Fixed
- Handle localized `Name=` fields in desktop files to avoid panics
- URL resolution for absolute `start_url` paths in web app manifests
- Bidirectional URL matching in desktop scans for better detection
- Performance regressions in desktop file scanning and registry operations
- All pedantic Clippy warnings across the codebase
- Quality gate violations from excessive function complexity
- Suppressed noisy debug logs from `html5ever` and `selectors` crates
- Registry test stability with unique temp paths
- Policy URL deduplication to prevent duplicate entries

### Removed
- Chromiumoxide module and its dependencies
- `--trace-devtools` flag (unused)
- Automatic dashboard icon fetching to simplify UX
