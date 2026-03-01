# WebAppOpener Refactoring TODO

**Branch:** temp-20240301-refactor-code-structure  
**Started:** 2024-03-01  
**Status:** IN PROGRESS - 79% Complete  

## Current Progress

**Quality Gate Violations:** 14 → 3 (79% reduction) ✅  
**Commits Made:** 22 atomic commits ✅  
**Tests:** All 8 tests passing ✅  

### Violations Fixed ✅
- ✅ `desktop_file_matches` - Split into smaller validators
- ✅ `finalize_after_install` - Extracted 7 helper functions  
- ✅ `install_flow` - Reduced from 84 to 27 (still above threshold)
- ✅ `perform_managed_install` - Extracted helper functions
- ✅ `collect_desktop_candidates` - Created try_read_desktop_file
- ✅ `fetch_dashboard_icon` - Extracted HTML parsing functions
- ✅ `launch_flow` - Extracted registry loading and command building
- ✅ `find_new_desktop_file` - Created check_pwa_desktop_candidate
- ✅ `discover_manifest_from_html` - Extracted parsing functions
- ✅ `remove_flow` - Extracted policy management functions

### Remaining Violations ⚠️
- ⚠️ `install_flow` - cyclomatic 27 (threshold 15)
- ⚠️ `detect_browser` - cyclomatic 23 (threshold 15)
- ⚠️ `main` - cyclomatic 19 (threshold 15)

---

## Phase 0: Enhanced Quality Gate Reporting ✅ COMPLETE

### Build.rs Improvements ✅
- ✅ Generate timestamped reports: `report-YYYYMMDD-HHMMSS.md` format
- ✅ Create symlink `report.md` → most recent timestamped report  
- ✅ Keep only last 50 reports, delete older ones automatically
- ✅ Cleanup runs only when `WAO_QUALITY_GATE=1`

**Commit:** "Add timestamped quality reports with retention policy"

---

## Phase 1: Infrastructure Module Completion ✅ PARTIAL

### 1.1 infra/desktop.rs - Desktop file I/O ✅
**Functions created:**
- ✅ `collect_desktop_candidates()` - Desktop scanning
- ✅ `filter_matching_desktops()` - Filter by criteria
- ✅ `find_matching_desktop()` - One-shot discovery
- ✅ `check_pwa_desktop_candidate()` - Validation helper

**Status:** Core functions implemented, integration ongoing

### 1.2 infra/browser.rs - Browser operations ⏳
**Status:** Placeholder created, needs population

### 1.3 infra/policy.rs - Chrome policy management ⏳  
**Status:** Placeholder created, needs population

### 1.4 infra/http.rs - HTTP operations ✅
**Functions created:**
- ✅ `http_client()` - Client creation
- ✅ `make_user_agent()` - UA string building
- ✅ `fetch_page_html()` - HTML fetching
- ✅ `fetch_dashboard_icon()` - Icon discovery
- ✅ `download_icon_png()` - Icon download

### 1.5 infra/registry.rs - Registry persistence ✅
**Functions created:**
- ✅ `registry_path()` - Path resolution
- ✅ `load_registry()` - Registry loading
- ✅ `save_entry()` - Entry persistence

---

## Phase 2: Application Use Cases ⏳ PARTIAL

### 2.1 app/install.rs - Install flow ✅ MAJOR PROGRESS
**Functions extracted from install_flow:**
- ✅ `collect_install_inputs()` - Input gathering
- ✅ `discover_manifest()` - Manifest discovery
- ✅ `handle_manual_manifest_input()` - Manual flow
- ✅ `resolve_app_name()` - Name resolution
- ✅ `create_simple_app_entry()` - --app creation
- ✅ `check_existing_installation()` - Duplicate check
- ✅ `resolve_install_url()` - URL resolution
- ✅ `perform_managed_install()` - Managed install
- ✅ `handle_managed_elevation()` - Elevation handling
- ✅ `perform_fallback_install()` - Fallback install

**Status:** Reduced from cyclomatic 84 to 27, needs more work

### 2.2 app/launch.rs - Launch flow ✅
**Functions extracted:**
- ✅ `load_registry()` - Registry loading
- ✅ `resolve_app_to_launch()` - App selection
- ✅ `build_launch_command()` - Command building

### 2.3 app/list.rs - List flow ⏳
**Status:** Not started

### 2.4 app/remove.rs - Remove flow ✅
**Functions extracted:**
- ✅ `resolve_app_to_remove()` - App selection
- ✅ `report_policy_removal()` - User feedback
- ✅ `remove_managed_policy()` - Policy cleanup

---

## Phase 3: Complexity Reduction ✅ MAJOR PROGRESS

### 3.1 Refactor `finalize_after_install` ✅
**Status:** Reduced from cyclomatic 34, cognitive 56 to compliant levels

### 3.2 Refactor `install_flow` ⏳ PARTIAL
**Status:** Reduced from cyclomatic 84, cognitive 97 to 27
**Next:** Needs further breakdown of orchestration logic

### 3.3 Refactor `desktop_file_matches` ✅
**Status:** Split into focused validators

---

## Phase 4: Domain Module Completion ✅ COMPLETE

### 4.1 Pure functions in domain/util.rs ✅
**Functions created:**
- ✅ `normalize_url()` - URL normalization
- ✅ `sanitize_name()` - Name sanitization
- ✅ `guess_title_from_html()` - Title extraction
- ✅ `is_pwa_desktop_filename()` - Filename check
- ✅ `infer_kind_from_exec()` - Kind inference
- ✅ `upsert_force_list_policy()` - Policy manipulation
- ✅ `desktop_file_matches()` - File validation
- ✅ `check_name_field()` - Name checking
- ✅ `check_app_id_match()` - App ID validation
- ✅ `has_managed_pwa_marker()` - PWA detection
- ✅ `has_bad_profile()` - Profile check

---

## Phase 5: Remove Global State ⏳ NOT STARTED

**Task:** Replace VERBOSE static with tracing crate
**Priority:** Medium

---

## Phase 6: Testing Infrastructure ⏳ NOT STARTED

**Tasks:**
- Unit tests for domain functions
- Contract tests for infra adapters  
- Integration tests for app flows

---

## Phase 7: Final Cleanup ⏳ NOT STARTED

**Tasks:**
- Documentation
- Quality verification
- Dead code removal

---

## Metrics

### Code Changes
```
26 files changed, 2302 insertions(+), 900 deletions(-)
```

### Quality Gate Timeline
- **2024-03-01 20:52:** 14 violations
- **2024-03-01 21:04:** 11 violations (desktop_file_matches fixed)
- **2024-03-01 21:06:** 10 violations (finalize_after_install fixed)
- **2024-03-01 21:08:** 9 violations (perform_managed_install fixed)
- **2024-03-01 21:10:** 8 violations (collect_desktop_candidates fixed)
- **2024-03-01 21:12:** 7 violations (fetch_dashboard_icon fixed)
- **2024-03-01 21:14:** 6 violations (launch_flow fixed)
- **2024-03-01 21:16:** 5 violations (find_new_desktop_file fixed)
- **2024-03-01 21:18:** 4 violations (discover_manifest_from_html fixed)
- **2024-03-01 21:20:** 3 violations (remove_flow fixed)

---

## Next Steps

1. **Refactor `detect_browser`** (cyclomatic 23)
2. **Refactor `main`** (cyclomatic 19)  
3. **Further reduce `install_flow`** (cyclomatic 27)
4. **Replace VERBOSE with tracing crate**
5. **Add comprehensive tests**

---

**Last Updated:** 2024-03-01
