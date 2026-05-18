//! Build script with quality gate checks.
//!
//! Runs rust-code-analysis-cli to check code quality metrics and generates
//! reports in target/metrics/. Set `WAMAN_QUALITY_GATE=1` to enable.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

/// Thresholds for quality gate checks.
const THRESHOLDS: Thresholds = Thresholds {
    cyclomatic_max: 15.0,
    cyclomatic_warning: 10.0,
    cognitive_max: 20.0,
    cognitive_warning: 15.0,
    nargs_max: 6.0,
};

struct Thresholds {
    cyclomatic_max: f64,
    cyclomatic_warning: f64,
    cognitive_max: f64,
    cognitive_warning: f64,
    nargs_max: f64,
}

/// Metrics for a single function/space.
#[derive(Debug, Clone)]
struct SpaceMetrics {
    name: String,
    cyclomatic: Option<f64>,
    cognitive: Option<f64>,
    nargs: Option<f64>,
    line_count: Option<usize>,
}

/// Quality issues found in a space.
#[derive(Debug, Clone)]
struct QualityIssue {
    metric_type: String,
    value: f64,
    threshold: f64,
    is_violation: bool,
}

/// Collected metrics for a single file.
#[derive(Debug, Default)]
struct FileMetrics {
    file_path: PathBuf,
    spaces: Vec<SpaceMetrics>,
    issues: Vec<(String, QualityIssue)>, // (space_name, issue)
    violation_count: usize,
    warning_count: usize,
    total_lines: Option<usize>,
}

/// Overall quality gate result.
#[derive(Debug)]
struct QualityReport {
    timestamp: String,
    files: Vec<FileMetrics>,
    total_violations: usize,
    total_warnings: usize,
    passed: bool,
}

fn main() {
    let should_run = env::var("WAMAN_QUALITY_GATE").is_ok_and(|v| v == "1" || v == "true");

    if !should_run {
        println!("cargo:warning=Skipping quality gate (set WAMAN_QUALITY_GATE=1 to enable)");
        return;
    }

    println!("cargo:warning=Running code quality gate...");

    let target_dir = get_target_dir();
    let metrics_dir = target_dir.join("metrics");

    let _ = fs::remove_dir_all(&metrics_dir);
    fs::create_dir_all(&metrics_dir).expect("Failed to create metrics directory");

    let temp_output_dir = metrics_dir.join("raw");
    fs::create_dir_all(&temp_output_dir).expect("Failed to create raw output directory");

    let status = Command::new("rust-code-analysis-cli")
        .args([
            "-m",
            "-p",
            "./src",
            "-O",
            "json",
            "-o",
            temp_output_dir.to_str().unwrap(),
        ])
        .status();

    match status {
        Ok(s) if s.success() => {
            let report = process_metrics_files(&temp_output_dir, &metrics_dir);

            if report.passed {
                if report.total_warnings > 0 {
                    println!(
                        "cargo:warning=Quality gate passed with {} warning(s)",
                        report.total_warnings
                    );
                } else {
                    println!("cargo:warning=Quality gate passed!");
                }
                println!(
                    "cargo:warning=Report: {}",
                    metrics_dir.join("report.md").display()
                );
            } else {
                println!(
                    "cargo:warning=Quality gate FAILED: {} violation(s)",
                    report.total_violations
                );
                println!(
                    "cargo:warning=Report: {}",
                    metrics_dir.join("report.md").display()
                );
                panic!(
                    "Quality gate failed: {} violation(s). \
                     Fix issues or set WAMAN_QUALITY_GATE=0 to bypass.",
                    report.total_violations
                );
            }
        }
        Ok(_) => {
            println!("cargo:warning=rust-code-analysis-cli returned non-zero status");
        }
        Err(e) => {
            println!("cargo:warning=Failed to run rust-code-analysis-cli: {e}");
            println!("cargo:warning=Please install: cargo install rust-code-analysis-cli");
        }
    }
}

fn get_target_dir() -> PathBuf {
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set");
    let out_path = PathBuf::from(out_dir);

    out_path
        .ancestors()
        .nth(3)
        .expect("Could not find target directory")
        .to_path_buf()
}

fn process_metrics_files(raw_dir: &Path, output_dir: &Path) -> QualityReport {
    let mut report = QualityReport {
        timestamp: current_timestamp(),
        files: Vec::new(),
        total_violations: 0,
        total_warnings: 0,
        passed: true,
    };

    let json_files = find_json_files(raw_dir).expect("Failed to find JSON files");

    for file_path in json_files {
        if let Ok(content) = fs::read_to_string(&file_path)
            && let Some(file_metrics) = parse_metrics_file(&content, &file_path)
        {
            report.total_violations += file_metrics.violation_count;
            report.total_warnings += file_metrics.warning_count;
            report.files.push(file_metrics);
        }
    }

    report.passed = report.total_violations == 0;

    generate_markdown_report(&report, output_dir);
    generate_json_output(&report, output_dir);

    report
}

fn find_json_files(dir: &Path) -> Result<Vec<PathBuf>, std::io::Error> {
    let mut files = Vec::new();

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_dir() {
            files.extend(find_json_files(&path)?);
        } else if path.extension().is_some_and(|e| e == "json") {
            files.push(path);
        }
    }

    Ok(files)
}

fn parse_metrics_file(content: &str, _file_path: &Path) -> Option<FileMetrics> {
    use serde_json::Value;

    let data: Value = serde_json::from_str(content).ok()?;
    let mut file_metrics = FileMetrics::default();

    // Extract file path from the JSON's name field (e.g., "./src/main.rs")
    let source_path = data
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("unknown");

    file_metrics.file_path = PathBuf::from(source_path);

    // Parse file-level metrics (for total LOC)
    if let Some(metrics) = data.get("metrics")
        && let Some(loc) = metrics.get("loc")
    {
        file_metrics.total_lines = loc
            .get("sloc")
            .and_then(serde_json::Value::as_f64)
            .and_then(|v| {
                // SAFETY: Line counts from rust-code-analysis should always be reasonable
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                if (0.0..=1_000_000_000.0).contains(&v) {
                    Some(v as usize)
                } else {
                    None
                }
            });
    }

    if let Some(spaces) = data.get("spaces").and_then(|s| s.as_array()) {
        for space in spaces {
            if let Some(space_metrics) = parse_space_metrics(space) {
                check_space_quality(&space_metrics, &mut file_metrics);
                file_metrics.spaces.push(space_metrics);
            }
        }
    }

    Some(file_metrics)
}

fn parse_space_metrics(space: &serde_json::Value) -> Option<SpaceMetrics> {
    let name = space
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("unknown")
        .to_string();

    let metrics = space.get("metrics")?;

    // rust-code-analysis-cli provides metrics as objects with "sum" field
    // e.g., "cyclomatic": {"sum": 15.0, "average": 3.0, ...}
    let get_metric_sum = |key: &str| {
        metrics
            .get(key)
            .and_then(|m| m.get("sum"))
            .and_then(serde_json::Value::as_f64)
    };

    let line_count = get_metric_sum("loc").and_then(|v| {
        // SAFETY: Line counts from rust-code-analysis should always be reasonable
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        if (0.0..=1_000_000_000.0).contains(&v) {
            Some(v as usize)
        } else {
            None
        }
    });
    Some(SpaceMetrics {
        name,
        cyclomatic: get_metric_sum("cyclomatic"),
        cognitive: get_metric_sum("cognitive"),
        nargs: get_metric_sum("nargs"),
        line_count,
    })
}

fn check_space_quality(space_metrics: &SpaceMetrics, file_metrics: &mut FileMetrics) {
    // Check cyclomatic complexity
    if let Some(cyclo) = space_metrics.cyclomatic {
        if cyclo > THRESHOLDS.cyclomatic_max {
            file_metrics.issues.push((
                space_metrics.name.clone(),
                QualityIssue {
                    metric_type: "cyclomatic".to_string(),
                    value: cyclo,
                    threshold: THRESHOLDS.cyclomatic_max,
                    is_violation: true,
                },
            ));
            file_metrics.violation_count += 1;
        } else if cyclo > THRESHOLDS.cyclomatic_warning {
            file_metrics.issues.push((
                space_metrics.name.clone(),
                QualityIssue {
                    metric_type: "cyclomatic".to_string(),
                    value: cyclo,
                    threshold: THRESHOLDS.cyclomatic_warning,
                    is_violation: false,
                },
            ));
            file_metrics.warning_count += 1;
        }
    }

    // Check cognitive complexity
    if let Some(cognitive) = space_metrics.cognitive {
        if cognitive > THRESHOLDS.cognitive_max {
            file_metrics.issues.push((
                space_metrics.name.clone(),
                QualityIssue {
                    metric_type: "cognitive".to_string(),
                    value: cognitive,
                    threshold: THRESHOLDS.cognitive_max,
                    is_violation: true,
                },
            ));
            file_metrics.violation_count += 1;
        } else if cognitive > THRESHOLDS.cognitive_warning {
            file_metrics.issues.push((
                space_metrics.name.clone(),
                QualityIssue {
                    metric_type: "cognitive".to_string(),
                    value: cognitive,
                    threshold: THRESHOLDS.cognitive_warning,
                    is_violation: false,
                },
            ));
            file_metrics.warning_count += 1;
        }
    }

    // Check nargs
    if let Some(nargs) = space_metrics.nargs
        && nargs > THRESHOLDS.nargs_max
    {
        file_metrics.issues.push((
            space_metrics.name.clone(),
            QualityIssue {
                metric_type: "nargs".to_string(),
                value: nargs,
                threshold: THRESHOLDS.nargs_max,
                is_violation: true,
            },
        ));
        file_metrics.violation_count += 1;
    }
}

#[allow(clippy::too_many_lines)]
fn generate_markdown_report(report: &QualityReport, output_dir: &Path) {
    let mut md = String::new();

    // Header
    md.push_str("# Waman Quality Gate Report\n\n");
    let _ = write!(md, "**Generated:** {}\n\n", report.timestamp);

    // Status
    if report.passed {
        if report.total_warnings > 0 {
            md.push_str("## Status: PASSED WITH WARNINGS\n\n");
        } else {
            md.push_str("## Status: PASSED\n\n");
        }
    } else {
        md.push_str("## Status: FAILED\n\n");
    }

    // Summary
    md.push_str("## Summary\n\n");
    let _ = writeln!(md, "- Files analyzed: {}", report.files.len());
    let _ = writeln!(md, "- Total violations: {}", report.total_violations);
    let _ = writeln!(md, "- Total warnings: {}", report.total_warnings);
    md.push('\n');

    // File details
    md.push_str("## File Details\n\n");

    for file in &report.files {
        let file_name = file.file_path.display();
        let _ = writeln!(md, "### {file_name}");
        md.push('\n');

        // Get total lines from file-level metrics
        let total_lines = file.total_lines.unwrap_or(0);

        let _ = writeln!(md, "- Lines of code: {total_lines}");
        let _ = writeln!(md, "- Functions: {}", file.spaces.len());

        if file.violation_count > 0 {
            let _ = writeln!(md, "- Violations: {}", file.violation_count);
        }
        if file.warning_count > 0 {
            let _ = writeln!(md, "- Warnings: {}", file.warning_count);
        }

        md.push('\n');

        // Function details
        if !file.issues.is_empty() {
            md.push_str("#### Issues\n\n");
            md.push_str("| Function | Metric | Value | Threshold | Status |\n");
            md.push_str("|----------|--------|-------|-----------|--------|\n");

            for (space_name, issue) in &file.issues {
                let status = if issue.is_violation {
                    "VIOLATION"
                } else {
                    "WARNING"
                };
                let _ = writeln!(
                    md,
                    "| `{}` | {} | {:.1} | {:.1} | {} |",
                    space_name, issue.metric_type, issue.value, issue.threshold, status
                );
            }

            md.push('\n');
        }
    }

    // Violations summary
    if report.total_violations > 0 {
        md.push_str("## Violations Found\n\n");

        for file in &report.files {
            for (space_name, issue) in &file.issues {
                if issue.is_violation {
                    let file_name = file.file_path.display();
                    let _ = writeln!(
                        md,
                        "- `{}::{}`: {} = {:.1} > {:.1}",
                        file_name, space_name, issue.metric_type, issue.value, issue.threshold
                    );
                }
            }
        }

        md.push('\n');
    }

    // Warnings summary
    if report.total_warnings > 0 {
        md.push_str("## Warnings\n\n");

        for file in &report.files {
            for (space_name, issue) in &file.issues {
                if !issue.is_violation {
                    let file_name = file.file_path.display();
                    let _ = writeln!(
                        md,
                        "- `{}::{}`: {} = {:.1} > {:.1}",
                        file_name, space_name, issue.metric_type, issue.value, issue.threshold
                    );
                }
            }
        }

        md.push('\n');
    }

    // Thresholds
    md.push_str("## Thresholds\n\n");
    let _ = writeln!(
        md,
        "- Cyclomatic complexity: {} (warning: {})",
        THRESHOLDS.cyclomatic_max, THRESHOLDS.cyclomatic_warning
    );
    let _ = writeln!(
        md,
        "- Cognitive complexity: {} (warning: {})",
        THRESHOLDS.cognitive_max, THRESHOLDS.cognitive_warning
    );
    let _ = writeln!(md, "- Number of arguments: {}", THRESHOLDS.nargs_max);

    // Generate timestamped filename: report-YYYYMMDD-HHMMSS.md
    let timestamp_compact = current_timestamp_compact();
    let timestamped_path = output_dir.join(format!("report-{timestamp_compact}.md"));
    fs::write(&timestamped_path, md).expect("Failed to write timestamped markdown report");

    // Create/update symlink to latest report
    let symlink_path = output_dir.join("report.md");
    let _ = fs::remove_file(&symlink_path); // Remove old symlink if exists
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&timestamped_path, &symlink_path).expect("Failed to create symlink");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::symlink_file;
        symlink_file(&timestamped_path, &symlink_path).expect("Failed to create symlink");
    }

    // Clean up old reports (keep last 50)
    cleanup_old_reports(output_dir, 50);
}

fn generate_json_output(report: &QualityReport, output_dir: &Path) {
    use serde_json::json;

    let mut files = Vec::new();

    for file in &report.files {
        let mut spaces = Vec::new();
        let mut issues = Vec::new();

        for space in &file.spaces {
            spaces.push(json!({
                "name": space.name,
                "cyclomatic": space.cyclomatic,
                "cognitive": space.cognitive,
                "nargs": space.nargs,
                "line_count": space.line_count,
            }));
        }

        for (space_name, issue) in &file.issues {
            issues.push(json!({
                "function": space_name,
                "metric": issue.metric_type,
                "value": issue.value,
                "threshold": issue.threshold,
                "is_violation": issue.is_violation,
            }));
        }

        files.push(json!({
            "file": file.file_path.display().to_string(),
            "spaces": spaces,
            "issues": issues,
            "violation_count": file.violation_count,
            "warning_count": file.warning_count,
        }));
    }

    let output = json!({
        "timestamp": report.timestamp,
        "passed": report.passed,
        "total_violations": report.total_violations,
        "total_warnings": report.total_warnings,
        "files_analyzed": report.files.len(),
        "files": files,
    });

    // Generate timestamped JSON filename: report-YYYYMMDD-HHMMSS.json
    let timestamp_compact = current_timestamp_compact();
    let timestamped_path = output_dir.join(format!("report-{timestamp_compact}.json"));
    fs::write(
        &timestamped_path,
        serde_json::to_string_pretty(&output).unwrap(),
    )
    .expect("Failed to write timestamped JSON output");

    // Create/update symlink to latest JSON
    let symlink_path = output_dir.join("latest.json");
    let _ = fs::remove_file(&symlink_path); // Remove old symlink if exists
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&timestamped_path, &symlink_path).expect("Failed to create JSON symlink");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::symlink_file;
        symlink_file(&timestamped_path, &symlink_path).expect("Failed to create JSON symlink");
    }
}

/// Returns compact timestamp for filenames: YYYYMMDD-HHMMSS
fn current_timestamp_compact() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let now = SystemTime::now();
    let since_epoch = now.duration_since(UNIX_EPOCH).expect("Time went backwards");
    let secs: i64 = since_epoch
        .as_secs()
        .try_into()
        .expect("Timestamp too large");

    // Format as YYYYMMDD-HHMMSS for compact filenames
    let datetime = chrono::DateTime::from_timestamp(secs, 0).expect("Invalid timestamp");

    datetime.format("%Y%m%d-%H%M%S").to_string()
}

fn current_timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let now = SystemTime::now();
    let since_epoch = now.duration_since(UNIX_EPOCH).expect("Time went backwards");
    let secs: i64 = since_epoch
        .as_secs()
        .try_into()
        .expect("Timestamp too large");

    // Format as YYYY-MM-DD HH:MM:SS
    let datetime = chrono::DateTime::from_timestamp(secs, 0).expect("Invalid timestamp");

    datetime.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Cleans up old timestamped reports, keeping only the last N.
fn cleanup_old_reports(output_dir: &Path, keep_last: usize) {
    let mut report_files: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();

    // Collect all report files with timestamps
    if let Ok(entries) = fs::read_dir(output_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");

            // Match both report-YYYYMMDD-HHMMSS.md and report-YYYYMMDD-HHMMSS.json
            let ext_matches = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("json"));
            if file_name.starts_with("report-")
                && !file_name.starts_with("report.md")
                && ext_matches
                && let Ok(metadata) = entry.metadata()
                && let Ok(modified) = metadata.modified()
            {
                report_files.push((path, modified));
            }
        }
    }

    // Sort by modification time (newest first)
    report_files.sort_by_key(|b| std::cmp::Reverse(b.1));

    // Remove old files beyond keep_last
    if report_files.len() > keep_last {
        for (old_path, _) in &report_files[keep_last..] {
            let _ = fs::remove_file(old_path);
        }
    }
}
