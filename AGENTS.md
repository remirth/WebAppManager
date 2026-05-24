# AGENTS.md

Guide for agentic coding agents working on the waman Rust project.

## Build Commands

```bash
# Build the project
cargo build

# Build release binary
cargo build --release

# Check for compilation errors (faster than build)
cargo check

# Run the application
cargo run -- [ARGS]
```

## Test Commands

```bash
# Run all tests
cargo test

# Run a specific test
cargo test <TEST_NAME>

# Run tests with output
cargo test -- --nocapture
```

## Lint Commands

```bash
# Format code
cargo fmt

# Check formatting
cargo fmt -- --check

# Run Clippy lints
cargo clippy

# Run Clippy with all features and treat warnings as errors
cargo clippy --all-features -- -D warnings

# Run pedantic Clippy (stricter checks - REQUIRED before merge)
cargo clippy --all-features -- -W clippy::pedantic -D warnings

# Fix pedantic Clippy warnings automatically (where possible)
cargo clippy --all-features --fix -- -W clippy::pedantic -D warnings
```

## Code Style Guidelines

### Imports
- Group imports: stdlib first, then external crates, then internal modules
- Use `use crate::` for internal modules
- Avoid wildcard imports (`use foo::*`)

### Formatting
- Follow standard Rustfmt conventions
- Max line length: 100 characters (default)
- Use 4 spaces for indentation
- Trailing commas in multi-line structs/enums

### Types
- Prefer `eyre::Result<T>` for error handling
- Use `PathBuf` over `String` for paths
- Use `Option<T>` and `Result<T, E>` explicitly

### Naming Conventions
- `snake_case` for functions, variables, files
- `PascalCase` for types, structs, enums, traits
- `SCREAMING_SNAKE_CASE` for constants and statics
- `kebab-case` for crate names in Cargo.toml

### Error Handling
- Use `eyre` for error reporting and context
- Use `.wrap_err("message")` to add context
- Use `eyre!("message")` for ad-hoc errors
- Prefer `?` operator over `match` for error propagation
- Use `ok_or_else` for Option-to-Result conversion with context

### Async/Await
- Use `tokio` runtime with `#[tokio::main]`
- Mark async functions with `async fn`
- Use `.await` for async calls
- Prefer `tokio::time::sleep` over `std::thread::sleep` in async contexts

### Unsafe Code
- Avoid unsafe code; use safe abstractions
- If unsafe is necessary, document with `// SAFETY:` comments

### Documentation
- Document public APIs with `///` doc comments
- Include examples in doc comments where helpful
- Use `//` for inline comments explaining why, not what

### Testing
- Write unit tests in the same file under `#[cfg(test)]` module
- Use `assert!`, `assert_eq!`, `assert_ne!` macros
- Test both success and error cases
- Mock external dependencies where appropriate

### Dependencies
- Keep dependencies minimal and well-maintained
- Pin major versions in Cargo.toml
- Use feature flags to reduce compile times (e.g., `default-features = false`)

### Logging/Debugging
- Use `tracing::debug!` and `tracing::trace!` macros for verbose output
- Respect `WAMAN_VERBOSE` env var and `RUST_LOG` for log filtering
- Use `eprintln!` for user-facing error messages
- Use `println!` for normal output

### CLI Design
- Use `clap` derive macros for argument parsing
- Provide sensible defaults for optional arguments
- Use `inquire` for interactive prompts
- Support both interactive and non-interactive modes

## Project Structure

```
src/
  main.rs                   # CLI entry point, command dispatch
  domain/                   # Pure domain types and logic
    mod.rs                  # Module exports
    app_kind.rs             # AppKind enum
    browser.rs              # Browser struct
    desktop_candidate.rs    # DesktopCandidate struct
    manifest.rs             # ManifestInfo struct
    registry.rs             # AppEntry and Registry structs
    util.rs                 # Pure utility functions
  infra/                    # I/O operations (filesystem, HTTP, etc.)
    mod.rs
    browser.rs
    desktop.rs
    filesystem.rs
    http.rs
    policy.rs
    registry_cache.rs       # Cached registry for performance
    system_limits.rs        # System resource detection
  app/                      # Application use cases (orchestration)
    mod.rs
    install.rs
    launch.rs
    list.rs
    remove.rs
Cargo.toml                  # Dependencies and metadata
build.rs                    # Quality gate build script
```

## Common Patterns

### Error Context
```rust
use eyre::{Result, WrapErr, eyre};

fs::read_to_string(&path)
    .wrap_err("failed to read file")?;
```

### Async Function
```rust
async fn fetch_data(url: &str) -> Result<String> {
    let client = reqwest::Client::new();
    let resp = client.get(url).send().await?;
    Ok(resp.text().await?)
}
```

### CLI Subcommand
```rust
#[derive(Subcommand, Debug)]
enum Commands {
    Install { url: String },
    List,
}
```

## Git Workflow

When working on changes, follow this branch-based workflow:

1. **Create a temporary branch** at the start of each job:
   ```bash
   git checkout -b temp-<timestamp>-<brief-description>
   # Example: git checkout -b temp-20240301-fix-manifest-auth
   ```

2. **Make atomic commits** as you work:
   - Each commit should represent a single logical change
   - Write clear commit messages explaining the "why" not just the "what"
    - Example commits:
      - "Add error context to browser launch flow"
      - "Fix URL resolution to handle absolute paths correctly"
      - "Add local manifest file install support with --app-url flag"

3. **Fix all Clippy warnings and pass quality gate before merging**:
   ```bash
   # Check and fix Clippy warnings
   cargo clippy --all-features -- -D warnings
   
   # Run pedantic Clippy (stricter checks - REQUIRED before merge)
   cargo clippy --all-features -- -W clippy::pedantic -D warnings
   
   # Ensure code is properly formatted
   cargo fmt
   
   # Run tests
   cargo test
   
   # Run quality gate (MUST PASS before merging)
   WAMAN_QUALITY_GATE=1 cargo build
   ```
   - All Clippy warnings must be resolved
   - Pedantic Clippy must pass with zero warnings
   - Quality gate must pass with zero violations
   - Review the quality report at `target/debug/metrics/report.md`
   - If violations exist, refactor code to reduce complexity before merging
   - Tests must pass
   
   **Quality Gate Thresholds:**
   - Cyclomatic complexity: ≤15 (warning >10)
   - Cognitive complexity: ≤20 (warning >15)
   - Function arguments: ≤6

4. **Merge back when done**:
   ```bash
   git checkout master  # or the original branch you started from
   git merge --no-ff temp-<timestamp>-<brief-description>
   # The --no-ff flag preserves the branch history
   ```

This approach:
- Keeps the main branch history clean
- Allows easy review of related changes as a group
- Makes it simple to revert an entire feature if needed
- Prevents partially-complete work from affecting the main branch

## Environment Variables

- `WAMAN_VERBOSE`: Enable verbose output (1/true/yes)
- `WAMAN_DEV`: Enable dev mode (1/true/yes)
- `WAMAN_QUALITY_GATE`: Enable quality gate checks during build (1/true). When enabled, the build will fail if code complexity thresholds are exceeded. See quality gate section above.
- `XDG_DATA_HOME`: User data directory
- `XDG_DATA_DIRS`: System data directories
- `LC_ALL` / `LANG`: Language settings for HTTP requests
