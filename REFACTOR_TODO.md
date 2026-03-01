# WebAppOpener Refactoring TODO

**Branch:** temp-20240301-refactor-code-structure  
**Started:** 2024-03-01  
**Goal:** Complete clean architecture refactor with quality gate compliance

---

## Phase 0: Enhanced Quality Gate Reporting (IMMEDIATE)

### Build.rs Improvements
- [ ] Generate timestamped reports: `report-20240301-143022.md` format
- [ ] Create symlink `report.md` → most recent timestamped report
- [ ] Keep only last 50 reports, delete older ones automatically
- [ ] Cleanup runs only when `WAO_QUALITY_GATE=1`

**Commit message:** "Add timestamped quality reports with retention policy"

---

## Phase 1: Infrastructure Module Completion

### 1.1 infra/desktop.rs - Desktop file I/O
**Functions to move from main.rs:**
- `patch_desktop_file()` - modifies desktop entries
- `extract_exec_from_desktop()` - parses Exec= line
- `scan_existing_desktop()` - searches for existing entries
- `find_new_desktop_file()` - discovers new installations
- `pick_best_candidate()` - selects best match by time
- `prompt_choose_desktop()` - interactive selection

**Tests needed:**
- Desktop file parsing with various formats
- Candidate selection logic with mock files
- Time-based preference validation

**Commit:** "Move desktop file operations to infra/desktop.rs"

### 1.2 infra/browser.rs - Browser operations
**Functions to move:**
- `detect_browser()` - discovers installed browsers
- `can_write_policy()` - permission check
- Components of `managed_install()`

**Tests needed:**
- Browser detection with mock paths
- Policy directory resolution

**Commit:** "Move browser operations to infra/browser.rs"

### 1.3 infra/policy.rs - Chrome policy management
**Functions to move:**
- `can_write_policy()`
- `find_policy_duplicates()`
- `remove_policy_url()`
- `policy_dir_for_browser_name()`

**Tests needed:**
- Policy JSON manipulation
- Duplicate detection logic

**Commit:** "Move policy operations to infra/policy.rs"

---

## Phase 2: Application Use Cases (Orchestration)

### 2.1 app/install.rs - Install flow
**Critical:** Must refactor `install_flow()` first (cyclomatic 84, cognitive 97)

**Break into smaller functions:**
- `prepare_install_context()` - gather inputs
- `fetch_app_metadata()` - resolve URL, fetch manifest
- `create_desktop_entry()` - generate desktop file
- `finalize_installation()` - register and cleanup

**Tests:** Mock I/O adapters, test flow logic

**Commits:**
1. "Refactor install_flow complexity - extract preparation phase"
2. "Refactor install_flow complexity - extract metadata fetching"
3. "Refactor install_flow complexity - extract desktop creation"
4. "Move install flow to app/install.rs"

### 2.2 app/launch.rs - Launch flow
**Functions:**
- `launch_flow()`

**Tests:** Launch logic with mocked browser

**Commit:** "Move launch flow to app/launch.rs"

### 2.3 app/list.rs - List flow
**Functions:**
- `list_flow()`

**Tests:** Registry listing, formatting

**Commit:** "Move list flow to app/list.rs"

### 2.4 app/remove.rs - Remove flow
**Functions:**
- `remove_flow()`

**Tests:** Removal verification

**Commit:** "Move remove flow to app/remove.rs"

### 2.5 app/ports.rs - Trait interfaces
**Traits to define:**
- `DesktopStorage` - desktop file operations
- `RegistryStorage` - registry persistence
- `HttpClient` - HTTP operations (for mocking)

**Purpose:** Enable dependency injection for testing

**Commit:** "Add port traits for dependency injection"

---

## Phase 3: Complexity Reduction (CRITICAL)

### 3.1 Refactor `finalize_after_install`
**Current:** cyclomatic 34, cognitive 56  
**Target:** cyclomatic ≤15, cognitive ≤20

**Extract functions:**
- `wait_for_desktop_file()` - polling logic
- `validate_desktop_entry()` - validation checks
- `create_registry_entry()` - registration

**Commit:** "Reduce finalize_after_install complexity"

### 3.2 Refactor `install_flow`
**Current:** cyclomatic 84, cognitive 97  
**Target:** Each function ≤15

**Strategy:**
- State machine pattern or
- Pipeline with explicit stages
- Early returns to reduce nesting

**Commits:** Multiple atomic commits per extracted function

### 3.3 Refactor `desktop_file_matches`
**Current:** cyclomatic 24, cognitive 30  
**Already moved to domain/util.rs**

**Split into:**
- `check_name_match()` - name validation
- `check_url_match()` - URL presence
- `check_app_id_match()` - app_id validation

**Commit:** "Split desktop_file_matches into focused validators"

---

## Phase 4: Domain Module Completion

### 4.1 Additional pure functions
**Move to domain/util.rs:**
- `shell_escape()` - string manipulation
- `shlex_split()` - string parsing
- `exec_from_text()` - text parsing

**Tests:** Unit tests for edge cases

**Commit:** "Add remaining pure utility functions"

### 4.2 New domain types
**Consider creating:**
- `InstallContext` struct - reduces function arguments
- `ManifestDiscovery` enum - discovery strategies

**Commit:** "Add domain types for install context"

---

## Phase 5: Remove Global State

### 5.1 Replace VERBOSE static with tracing
**Setup:**
- Add `tracing` crate dependency
- Configure subscriber with filtering
- Replace `vprintln!` macro with `tracing::debug!`

**Context struct:**
```rust
pub struct Context {
    pub verbose: bool,
    pub trace_fetch: bool,
    pub trace_devtools: bool,
    pub client: reqwest::Client,
}
```

**Changes:**
- Pass `Context` through function calls
- Update all function signatures
- Remove static VERBOSE

**Commits:**
1. "Add tracing crate and basic setup"
2. "Create Context struct for dependency injection"
3. "Replace vprintln! with tracing macros"
4. "Remove VERBOSE static, use Context throughout"

---

## Phase 6: Testing Infrastructure

### 6.1 Unit tests for domain
**Test coverage:**
- [ ] `normalize_url()` - edge cases
- [ ] `sanitize_name()` - special chars
- [ ] `guess_title_from_html()` - HTML parsing
- [ ] `is_pwa_desktop_filename()` - patterns
- [ ] `infer_kind_from_exec()` - command parsing
- [ ] `upsert_force_list_policy()` - JSON ops
- [ ] `desktop_file_matches()` - validation logic

**Commit:** "Add comprehensive unit tests for domain functions"

### 6.2 Contract tests for infra
**Test coverage:**
- [ ] `application_dirs()` returns valid paths
- [ ] Registry save/load roundtrip
- [ ] Desktop file read/write
- [ ] Policy JSON manipulation

**Commit:** "Add contract tests for infrastructure adapters"

### 6.3 Integration tests
**Test coverage:**
- [ ] Install → launch → remove cycle
- [ ] Error handling paths
- [ ] Mock I/O adapter tests

**Commit:** "Add integration tests for main workflows"

---

## Phase 7: Final Cleanup

### 7.1 Documentation
- [ ] Module-level docs for all modules
- [ ] Public API documentation with examples
- [ ] Update README.md if needed

**Commit:** "Add comprehensive documentation"

### 7.2 Quality verification
- [ ] `WAO_QUALITY_GATE=1 cargo build` - 0 violations
- [ ] `cargo clippy --all-features -- -D warnings` - 0 warnings
- [ ] `cargo test` - all tests pass
- [ ] Review `target/debug/metrics/report.md`

**Commit:** "Final quality gate compliance fixes"

### 7.3 Cleanup
- [ ] Remove dead code
- [ ] Verify naming conventions
- [ ] Check all imports are used

**Commit:** "Remove dead code and finalize cleanup"

---

## Current Metrics Baseline

**main.rs:** ~2071 lines (was ~2300, reduced by 229 lines)

**Quality Gate Violations:**
- `desktop_file_matches`: cyclomatic 24, cognitive 30
- `main`: cyclomatic 19
- `install_flow`: cyclomatic 84, cognitive 97
- `launch_flow`: cyclomatic 16
- `remove_flow`: cyclomatic 20
- `discover_manifest_from_html`: cyclomatic 19
- `detect_browser`: cyclomatic 23
- `finalize_after_install`: cyclomatic 34, cognitive 56
- `find_new_desktop_file`: cyclomatic 16, cognitive 23
- `fetch_dashboard_icon`: cyclomatic 16

**Target:** All functions cyclomatic ≤15, cognitive ≤20

---

## Implementation Notes

### Order of Operations:
1. Phase 0: Fix build.rs reporting (timestamped files)
2. Phase 3: Fix complexity violations (critical for quality gate)
3. Phase 1: Move I/O to infra modules
4. Phase 2: Move flows to app modules
5. Phase 4: Complete domain module
6. Phase 5: Remove global state
7. Phase 6: Add tests
8. Phase 7: Final cleanup

### Commit Strategy:
- Each checkbox = potential commit
- Complexity reduction = multiple atomic commits
- Tests committed with code they test
- Clear commit messages explaining "why"

### Quality Gate Enforcement:
- Run `WAO_QUALITY_GATE=1 cargo build` before each commit
- Fix violations before moving to next phase
- Track improvements in report timeline

---

**Status Tracker:**
- [ ] Phase 0: Timestamped reports
- [ ] Phase 1: Infrastructure modules
- [ ] Phase 2: Application modules
- [ ] Phase 3: Complexity reduction
- [ ] Phase 4: Domain completion
- [ ] Phase 5: Remove global state
- [ ] Phase 6: Tests
- [ ] Phase 7: Final cleanup

**Last Updated:** 2024-03-01
