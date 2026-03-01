use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

fn main() {
    // Only run quality gate if WAO_QUALITY_GATE is set to 1
    let should_run = env::var("WAO_QUALITY_GATE")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);

    if !should_run {
        println!("cargo:warning=Skipping quality gate (set WAO_QUALITY_GATE=1 to enable)");
        return;
    }

    println!("cargo:warning=Running code quality gate...");

    // Create output directory in target
    let out_dir = env::var("OUT_DIR").unwrap();
    let metrics_dir = Path::new(&out_dir).join("metrics");

    // Clean and recreate
    let _ = fs::remove_dir_all(&metrics_dir);
    fs::create_dir_all(&metrics_dir).expect("Failed to create metrics directory");

    // Run rust-code-analysis-cli
    let status = Command::new("rust-code-analysis-cli")
        .args(&[
            "-m",
            "-p",
            "./src",
            "-O",
            "json",
            "-o",
            metrics_dir.to_str().unwrap(),
        ])
        .status();

    match status {
        Ok(s) if s.success() => {
            // Process all JSON files
            let mut total_violations = 0;
            let mut total_warnings = 0;

            match find_json_files(&metrics_dir) {
                Ok(files) => {
                    for file in files {
                        if let Ok(content) = fs::read_to_string(&file) {
                            let (violations, warnings) = check_metrics(&content, &file);
                            total_violations += violations;
                            total_warnings += warnings;
                        }
                    }

                    if total_violations > 0 {
                        panic!("Quality gate failed: {} violation(s). Fix issues or set WAO_QUALITY_GATE=0 to bypass.", total_violations);
                    }

                    if total_warnings > 0 {
                        println!(
                            "cargo:warning=Quality gate passed with {} warning(s)",
                            total_warnings
                        );
                    } else {
                        println!("cargo:warning=Quality gate passed!");
                    }
                }
                Err(e) => {
                    println!("cargo:warning=Could not read metrics files: {}", e);
                }
            }
        }
        Ok(_) => {
            println!("cargo:warning=rust-code-analysis-cli returned non-zero status");
        }
        Err(e) => {
            println!("cargo:warning=Failed to run rust-code-analysis-cli: {}", e);
            println!("cargo:warning=Please install: cargo install rust-code-analysis-cli");
        }
    }
}

fn find_json_files(dir: &Path) -> Result<Vec<std::path::PathBuf>, std::io::Error> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            files.extend(find_json_files(&path)?);
        } else if path.extension().map(|e| e == "json").unwrap_or(false) {
            files.push(path);
        }
    }
    Ok(files)
}

fn check_metrics(json_output: &str, file_path: &Path) -> (usize, usize) {
    use serde_json::Value;

    let data: Value = match serde_json::from_str(json_output) {
        Ok(v) => v,
        Err(_) => return (0, 0),
    };

    let mut violations = 0;
    let mut warnings = 0;

    // Check for spaces in the output
    if let Some(spaces) = data.get("spaces").and_then(|s| s.as_array()) {
        for space in spaces {
            if let Some(metrics) = space.get("metrics").and_then(|m| m.as_object()) {
                let space_name = space
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("unknown");

                // Check cyclomatic complexity
                if let Some(cyclo) = metrics.get("cyclomatic").and_then(|c| c.as_f64()) {
                    if cyclo > 15.0 {
                        println!(
                            "cargo:warning=VIOLATION: {} has cyclomatic complexity {} > 15",
                            space_name, cyclo as i32
                        );
                        violations += 1;
                    } else if cyclo > 10.0 {
                        println!(
                            "cargo:warning=WARNING: {} has elevated cyclomatic complexity {}",
                            space_name, cyclo as i32
                        );
                        warnings += 1;
                    }
                }

                // Check cognitive complexity
                if let Some(cognitive) = metrics.get("cognitive").and_then(|c| c.as_f64()) {
                    if cognitive > 20.0 {
                        println!(
                            "cargo:warning=VIOLATION: {} has cognitive complexity {} > 20",
                            space_name, cognitive as i32
                        );
                        violations += 1;
                    } else if cognitive > 15.0 {
                        println!(
                            "cargo:warning=WARNING: {} has elevated cognitive complexity {}",
                            space_name, cognitive as i32
                        );
                        warnings += 1;
                    }
                }

                // Check nargs (number of arguments)
                if let Some(nargs) = metrics.get("nargs").and_then(|n| n.as_f64()) {
                    if nargs > 6.0 {
                        println!(
                            "cargo:warning=VIOLATION: {} has {} arguments > 6",
                            space_name, nargs as i32
                        );
                        violations += 1;
                    }
                }
            }
        }
    }

    (violations, warnings)
}
