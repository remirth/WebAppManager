# Async Conversion TODO

This file tracks the conversion of synchronous APIs to their async tokio equivalents.

## Priority 1: Hot Paths (Registry & Icon Operations)

### File: src/main.rs

#### Async Functions Needing tokio::fs
- [ ] `launch_flow()` (line 519, 564) - registry reads
- [ ] `list_flow()` (line 566) - registry read
- [ ] `remove_flow()` (lines 586, 610, 638) - registry read/write, desktop file removal
- [ ] `finalize_after_install()` (lines 1211, 1215, 1285, 1289, 1340, 1366) - desktop file operations
- [ ] `find_new_desktop_file()` (lines 1495, 1511, 1516) - file polling
- [ ] `download_icon_png()` (lines 1997, 2003) - icon download & save
- [ ] `create_user_desktop_app_with_icon()` (lines 1819, 1821) - desktop file creation
- [ ] `create_user_desktop_app_with_cached_html()` (lines 1950, 1952) - desktop file creation

#### Functions to Convert from sync to async:
- [ ] `patch_desktop_file()` (lines 1340, 1366) - file read/write
- [ ] `extract_exec_from_desktop()` (line 1604) - file read
- [ ] `scan_existing_desktop()` (lines 1625, 1629) - directory scanning
- [ ] `find_policy_duplicates()` (lines 1648, 1654) - policy file reading
- [ ] `remove_policy_url()` (lines 1716, 1722, 1735) - policy file read/write
- [ ] `save_registry()` (lines 1748, 1750, 1758) - registry write
- [ ] `managed_install()` (lines 1085, 1090, 1095) - policy directory operations

#### Command Operations (std::process → tokio::process)
- [ ] `launch_flow()` (line 553) - browser launch
- [ ] `make_user_agent()` (line 670) - version check
- [ ] `get_xdg_default_browser()` (lines 894-897) - xdg-settings
- [ ] `managed_install()` (lines 1104-1110) - policy browser spawn
- [ ] `reexec_as_root()` (lines 2022-2044) - pkexec/sudo

#### Sleep Operations (std::thread::sleep → tokio::time::sleep)
- [ ] `finalize_after_install()` (line 1271) - polling loop
- [ ] Test functions (line 2320) - test sleep

## Priority 2: Supporting Functions

### Import Updates Required
- [ ] Replace `use std::fs;` with `use tokio::fs;`
- [ ] Replace `use std::process::{Child, Command, Stdio};` with:
  - `use tokio::process::{Child, Command};`
  - `use std::process::Stdio;` (keep for compatibility)

### Cargo.toml Changes
- [ ] Add `fs` feature to tokio: `features = ["macros", "rt-multi-thread", "time", "process", "fs"]`

## Conversion Strategy

### For sync functions that need async:
1. Change signature from `fn name()` to `async fn name()`
2. Add `.await` after fs operations: `fs::read_to_string(path).await?`
3. Add `.await` after Command operations: `Command::new(...).spawn()?.wait().await?`
4. Replace `std::thread::sleep` with `tokio::time::sleep(...).await`

### For callers of converted functions:
1. Add `.await` when calling the now-async function
2. Or use `.await` in the call chain

## Notes

- **Error types**: tokio::fs returns tokio::io::Error instead of std::io::Error, but they convert automatically with `?`
- **DirectoryEntry**: tokio::fs::DirEntry has same API as std::fs::DirEntry
- **Metadata**: tokio::fs::Metadata has same API as std::fs::Metadata
- **Testing**: Test functions can also be async when using `#[tokio::test]`

## Files Modified
- `Cargo.toml` - Add tokio fs feature
- `src/main.rs` - Update imports and all async functions
