#!/usr/bin/env bash
set -euo pipefail
# -----------------------------------------------------------------------------
# Code Quality Gate using rust-code-analysis-cli
#
# What this script does
# - Runs rust-code-analysis-cli over ./src and collects metrics in JSON.
# - Auto-discovers available metric keys in the output (e.g., cyclomatic,
#   cognitive, nargs, nom, etc.) and logs them.
# - Enforces fixed standards (no baseline):
#     Per-function ceilings:
#       - cyclomatic complexity (e.g., <= 15)
#       - cognitive complexity if present (e.g., <= 20)
#       - number of arguments (nargs) if present (e.g., <= 6)
#       - maximum nesting depth if present (e.g., <= 4)
#     Per-file ceilings:
#       - average cyclomatic per function in a file (e.g., <= 5)
#       - functions per file (uses 'nom' metric if present, else computed)
#     Global:
#       - optionally fail if any parse errors are reported
# - Produces a Markdown report at ./.metrics/current/report.md containing:
#     - Discovered metric keys
#     - Selected keys and the configured limits
#     - Per-file summaries (values vs limits)
#     - Per-function summaries (values vs limits)
#     - Explicit “Violations” and “Warnings” sections listing each breach
# - Exits non-zero if any violations are found; logs progress and errors.
#
# Operational notes
# - The rust-code-analysis-cli flag -o expects a directory, not a file path.
# - The script retries via stdout capture if no file is written.
# - jq is required to parse and aggregate JSON. The script is defensive against
#   missing keys or variant JSON structure.
# - To adjust standards, change the threshold variables near the top of the file.
#
# rust-code-analysis-cli quick reference (as of 0.0.25+)
# - Purpose: language-agnostic static code metrics (Rust, plus several other
#   languages). Exposes function and file level metrics such as:
#     - cyclomatic: McCabe cyclomatic complexity per function
#     - cognitive: Cognitive complexity per function (if supported)
#     - nargs: Number of arguments per function
#     - nom: Number of methods/functions per file (may require summing per node)
#     - loc/lloc/sloc: Lines of code metrics
#     - mi: Maintainability Index
#     - halstead: Halstead metrics group (operands/operators)
#     - nexits: Number of exit points
# - Common flags:
#     -m              Compute metrics
#     -p <path>       Source path to analyze (e.g., ./src)
#     -O <format>     Output format: json | yaml | toml | cbor
#     -o <dir>        Output directory (the tool writes files inside this dir)
#     --pr            Pretty-print output (if supported by your version)
#   Some builds also support:
#     -l <lang>       Restrict to language (e.g., rust)
#     -f <filter>     Filter nodes (e.g., -f -error), often with --count
# - Behavior details:
#     - When -o is a directory, the tool creates one or more files within it.
#       Filenames can vary by version; scripts should discover them dynamically.
#     - JSON structure can differ between versions; scripts should probe for keys
#       rather than assume a fixed schema.
#
# CI integration
# - Add this script to your repo (e.g., ./code_analysis.sh) and run it in CI
#   after build/format/lint steps. Fail the job if the exit code is non-zero.
# - Commit the Markdown report as an artifact to inspect violations offline.
#
# Troubleshooting
# - If you get “The output parameter must be a directory,” ensure -o points to
#   a directory (e.g., ./.metrics/current).
# - If “No metrics file produced,” confirm there are supported source files in
#   ./src, add -m to compute metrics, and ensure your rust-code-analysis-cli
#   version supports the flags used.
# - To inspect available metric names in your JSON:
#     jq '[.. | objects | select(has("metrics")) | .metrics | keys[]] | unique | sort' ./.metrics/current/code_analysis.json
# -----------------------------------------------------------------------------

# ---------- Config ----------
PROJECT_PATH="./src"
OUT_DIR="./.metrics/current"
OUT_FORMAT="json"
REPORT_FILE="${OUT_DIR}/report.md"

# Per-function ceilings
MAX_FUNC_CYCLO=15
MAX_FUNC_COGNITIVE=20
MAX_FUNC_ARGS=6
MAX_FUNC_NESTING=4  # only if present

# Per-file ceilings
MAX_FILE_AVG_CYCLO=5
MAX_FILE_FUNC_COUNT=200  # prefers 'nom' if present, else computed

# Warnings (soft)
WARN_FUNC_CYCLO=12
WARN_FILE_AVG_CYCLO=4

# Global
ENFORCE_NO_PARSE_ERRORS=true

# ---------- Utils ----------
log() { printf "[code-analysis] %s\n" "$*" >&2; }
need() { command -v "$1" >/dev/null 2>&1 || { log "ERROR: Missing dependency: $1"; exit 127; }; }

# We still want to trap, but we will narrow the risky parts
trap 'log "ERROR: Script aborted at line $LINENO"; echo "Wrote report to: ${REPORT_FILE}" >&2; exit 1' ERR

# ---------- Prep ----------
need rust-code-analysis-cli
need jq
mkdir -p "${OUT_DIR}"

log "rust-code-analysis-cli version: $(rust-code-analysis-cli --version 2>/dev/null || echo 'unknown')"
log "Running analysis on ${PROJECT_PATH}"

# ---------- Run tool ----------
CMD=(rust-code-analysis-cli -m -p "${PROJECT_PATH}" -O "${OUT_FORMAT}" -o "${OUT_DIR}")
log "Exec: ${CMD[*]}"

set +e
RCA_OUT="$("${CMD[@]}" 2>&1)"
RCA_EXIT=$?
set -e

if [ $RCA_EXIT -ne 0 ]; then
  {
    echo "# Code Quality Report"
    echo
    echo "Tool failed with exit code ${RCA_EXIT}."
    echo
    echo "## Tool output"
    echo
    echo '```text'
    echo "${RCA_OUT}"
    echo '```'
  } >"${REPORT_FILE}"
  log "ERROR: rust-code-analysis-cli failed (exit ${RCA_EXIT})"
  exit $RCA_EXIT
fi

# Find JSON produced
produced="$(find "${OUT_DIR}" -type f -name "*.${OUT_FORMAT}" -printf "%T@ %p\n" \
  | sort -nr | head -n1 | awk '{print $2}')"
CUR_METRICS="${OUT_DIR}/code_analysis.${OUT_FORMAT}"

if [ -n "${produced:-}" ] && [ -f "${produced}" ]; then
  cp -f "${produced}" "${CUR_METRICS}"
else
  log "No output file detected, retry via stdout capture"
  rust-code-analysis-cli -m -p "${PROJECT_PATH}" -O "${OUT_FORMAT}" >"${CUR_METRICS}" 2> "${OUT_DIR}/stderr.txt" || true
fi

# Validate JSON
if ! jq -e type "${CUR_METRICS}" >/dev/null 2>&1; then
  {
    echo "# Code Quality Report"
    echo
    echo "No valid metrics JSON could be obtained."
    echo
    echo "## First run output"
    echo
    echo '```text'
    echo "${RCA_OUT}"
    echo '```'
    if [ -s "${OUT_DIR}/stderr.txt" ]; then
      echo
      echo "## Second run stderr"
      echo
      echo '```text'
      cat "${OUT_DIR}/stderr.txt"
      echo '```'
    fi
  } >"${REPORT_FILE}"
  log "ERROR: Invalid or empty JSON at ${CUR_METRICS}"
  exit 1
fi

# Optional parse error count (best-effort)
PARSE_ERRS=0
if [ "${ENFORCE_NO_PARSE_ERRORS}" = "true" ]; then
  if rust-code-analysis-cli -p "${PROJECT_PATH}" -f -error --count 2>/dev/null | grep -Eq '^[1-9][0-9]*$'; then
    PARSE_ERRS=1
  fi
fi

# ---------- Discover keys ----------
has_key() {
  jq -e --arg k "$1" '.. | objects | select(has("metrics")) | .metrics | has($k)' "${CUR_METRICS}" >/dev/null
}

DISCOVERED_KEYS="$(jq -r '[.. | objects | select(has("metrics")) | .metrics | keys[]] | unique | sort[]' "${CUR_METRICS}" 2>/dev/null || true)"

KEY_CYCLO=""; has_key cyclomatic && KEY_CYCLO="cyclomatic"
KEY_COGN="";  has_key cognitive  && KEY_COGN="cognitive"
KEY_ARGS="";  has_key nargs      && KEY_ARGS="nargs"
KEY_NEST="";  for k in nesting max_nesting nesting_level; do has_key "$k" && KEY_NEST="$k" && break; done
KEY_NOM="";   has_key nom        && KEY_NOM="nom"

# ---------- jq lib ----------
# Note: read with -d '' will exit non-zero at EOF, so we handle it specially
JQ_LIB=$(cat <<'JQ'
def is_func:
  (has("kind") and ((.kind|tostring|ascii_downcase) | contains("function") or contains("method")))
  or (has("name") and (.name|type=="string") and has("metrics"));

def file_path: .path // .filename // .file // null;

def walk_funcs:
  (.. | objects | select(has("metrics"))) as $it
  | $it
  | select(is_func)
  | {file: ($it|file_path), name: ($it.name // $it.function // "<?>"), metrics: ($it.metrics // {})};
JQ
)

# ---------- Build datasets defensively ----------
build_or_die() {
  local label="$1"; shift
  set +e
  local out
  out=$("$@" 2>&1)
  local ec=$?
  set -e
  if [ $ec -ne 0 ]; then
    {
      echo "# Code Quality Report"
      echo
      echo "Step '${label}' failed."
      echo
      echo "## Error output"
      echo
      echo '```text'
      echo "$out"
      echo '```'
      echo
      echo "## JSON head (first 200 lines)"
      echo
      echo '```json'
      sed -n '1,200p' "${CUR_METRICS}"
      echo '```'
    } >"${REPORT_FILE}"
    log "ERROR: ${label} failed"
    exit 1
  fi
  printf "%s" "$out"
}

# Write JQ lib to temp file for use with jq -f
JQ_FILE="${OUT_DIR}/analysis.jq"
cat > "$JQ_FILE" << 'JQEOF'
def is_func:
  (has("kind") and ((.kind|tostring|ascii_downcase) | contains("function") or contains("method")))
  or (has("name") and (.name|type=="string") and has("metrics"));

def file_path: .path // .filename // .file // null;

def walk_funcs:
  (.. | objects | select(has("metrics"))) as $it
  | $it
  | select(is_func)
  | {file: ($it|file_path), name: ($it.name // $it.function // "<?>"), metrics: ($it.metrics // {})};
JQEOF

# Per-function rows
FUNC_ROWS_JSON=$(
  jq -c --arg kc "$KEY_CYCLO" --arg kg "$KEY_COGN" --arg ka "$KEY_ARGS" --arg kn "$KEY_NEST" -f "$JQ_FILE" \
    "[ walk_funcs | {file, name, cyclo: (if \$kc != \"\" and (.metrics[\$kc]|type)==\"number\" then .metrics[\$kc] else null end), cogn: (if \$kg != \"\" and (.metrics[\$kg]|type)==\"number\" then .metrics[\$kg] else null end), args: (if \$ka != \"\" and (.metrics[\$ka]|type)==\"number\" then .metrics[\$ka] else null end), nest: (if \$kn != \"\" and (.metrics[\$kn]|type)==\"number\" then .metrics[\$kn] else null end)} ]" \
    "${CUR_METRICS}" 2>&1
) || {
  log "ERROR: Failed to build function rows"
  echo "$FUNC_ROWS_JSON" > "${REPORT_FILE}"
  exit 1
}

# Per-file rows
FILE_ROWS_JSON=$(
  jq -c --arg kc "$KEY_CYCLO" --arg knom "$KEY_NOM" -f "$JQ_FILE" \
    '[walk_funcs | select(.file != null) | .file] as $files | ($files | group_by(.)[] | {file: .[0], func_count: length}) as $counts | (if $kc != "" then [walk_funcs | select(.file != null and ((.metrics[$kc]|type)=="number")) | {file:.file, v:(.metrics[$kc])}] | group_by(.file)[] | {file: .[0].file, avg_cyclo: ((map(.v)|add) / length)} else [] end) as $avgc | (if $knom != "" then [ .. | objects | select(has("metrics") and ((.metrics[$knom]|type)=="number")) | {file:(.path // .filename // .file // null), nom:(.metrics[$knom])} ] | group_by(.file)[] | {file: .[0].file, nom: (map(.nom)|add)} else [] end) as $nomrows | (($counts | map({key:.file, value:{file:.file, func_count:.func_count}})) + ($avgc | map({key:.file, value:{file:.file, avg_cyclo:.avg_cyclo}})) + ($nomrows| map({key:.file, value:{file:.file, nom:.nom}}))) | group_by(.key)[] | reduce .[] as $e ({}; . * $e.value)' \
    "${CUR_METRICS}" 2>&1
) || {
  log "ERROR: Failed to build file rows"
  echo "$FILE_ROWS_JSON" > "${REPORT_FILE}"
  exit 1
}
# ---------- Build report ----------
{
  echo "# Code Quality Report"
  echo
  echo "## Context"
  echo
  echo "- Project path: ${PROJECT_PATH}"
  echo "- Output dir: ${OUT_DIR}"
  echo "- Format: ${OUT_FORMAT}"
  echo
  echo "## Limits"
  echo
  echo "- Per-function:"
  echo "  - Cyclomatic <= ${MAX_FUNC_CYCLO}"
  echo "  - Cognitive <= ${MAX_FUNC_COGNITIVE}"
  echo "  - Args (nargs) <= ${MAX_FUNC_ARGS}"
  echo "  - Nesting <= ${MAX_FUNC_NESTING}"
  echo "- Per-file:"
  echo "  - Avg cyclomatic <= ${MAX_FILE_AVG_CYCLO}"
  echo "  - Functions per file <= ${MAX_FILE_FUNC_COUNT}"
  if [ "${ENFORCE_NO_PARSE_ERRORS}" = "true" ]; then
    echo "- Parse errors: not allowed"
  fi
  echo
  echo "## Discovered metric keys"
  echo
  if [ -n "${DISCOVERED_KEYS}" ]; then
    echo "${DISCOVERED_KEYS}" | sed 's/^/- /'
  else
    echo "- <none>"
  fi
  echo
  echo "## Selected metric keys"
  echo
  echo "- cyclomatic: ${KEY_CYCLO:-<not found>}"
  echo "- cognitive: ${KEY_COGN:-<not found>}"
  echo "- nargs: ${KEY_ARGS:-<not found>}"
  echo "- nesting: ${KEY_NEST:-<not found>}"
  echo "- nom (functions per file): ${KEY_NOM:-<not found>}"
  echo
  echo "## Per-file summary (values vs limits)"
  echo
  if [ -n "${FILE_ROWS_JSON}" ] && [ "${FILE_ROWS_JSON}" != "null" ]; then
    echo "${FILE_ROWS_JSON}" | jq -r --argjson LAVG ${MAX_FILE_AVG_CYCLO} --argjson LFC ${MAX_FILE_FUNC_COUNT} '
      .[] | "- " + (.file // "<unknown>")
        + (if has("avg_cyclo") then " | avg cyclomatic: " + ((.avg_cyclo//0)|tostring) + " / " + ($LAVG|tostring) else "" end)
        + (if has("nom")
            then " | functions (nom): " + ((.nom//0)|tostring) + " / " + ($LFC|tostring)
            else " | functions: " + ((.func_count//0)|tostring) + " / " + ($LFC|tostring)
           end)
    '
  else
    echo "- <no files>"
  fi
  echo
  echo "## Per-function summary (values vs limits)"
  echo
  if [ -n "${FUNC_ROWS_JSON}" ] && [ "${FUNC_ROWS_JSON}" != "null" ]; then
    echo "${FUNC_ROWS_JSON}" | jq -r \
      --argjson LCY ${MAX_FUNC_CYCLO} --argjson LCO ${MAX_FUNC_COGNITIVE} \
      --argjson LA ${MAX_FUNC_ARGS}  --argjson LN ${MAX_FUNC_NESTING} '
      .[] | "- " + (.file // "<unknown>") + " :: " + (.name // "<??>")
        + (if .cyclo != null then " | cyclo: " + (.cyclo|tostring) + " / " + ($LCY|tostring) else "" end)
        + (if .cogn  != null then " | cognitive: " + (.cogn|tostring) + " / " + ($LCO|tostring) else "" end)
        + (if .args  != null then " | args: " + (.args|tostring) + " / " + ($LA|tostring) else "" end)
        + (if .nest  != null then " | nesting: " + (.nest|tostring) + " / " + ($LN|tostring) else "" end)
    '
  else
    echo "- <no functions>"
  fi
  echo
} >"${REPORT_FILE}"

# ---------- Evaluate ----------
VIOLATIONS=0
WARNINGS=0

# Violations: per-function
[ -n "$KEY_CYCLO" ] && VIOLATIONS=$((VIOLATIONS + $(echo "${FUNC_ROWS_JSON}" | jq --argjson lim ${MAX_FUNC_CYCLO} '[ .[] | select(.cyclo != null and .cyclo > $lim) ] | length')))
[ -n "$KEY_COGN" ]  && VIOLATIONS=$((VIOLATIONS + $(echo "${FUNC_ROWS_JSON}" | jq --argjson lim ${MAX_FUNC_COGNITIVE} '[ .[] | select(.cogn != null and .cogn > $lim) ] | length')))
[ -n "$KEY_ARGS" ]  && VIOLATIONS=$((VIOLATIONS + $(echo "${FUNC_ROWS_JSON}" | jq --argjson lim ${MAX_FUNC_ARGS} '[ .[] | select(.args != null and .args > $lim) ] | length')))
[ -n "$KEY_NEST" ]  && VIOLATIONS=$((VIOLATIONS + $(echo "${FUNC_ROWS_JSON}" | jq --argjson lim ${MAX_FUNC_NESTING} '[ .[] | select(.nest != null and .nest > $lim) ] | length')))

# Violations: per-file
if [ -n "$KEY_CYCLO" ]; then
  VIOLATIONS=$((VIOLATIONS + $(echo "${FILE_ROWS_JSON}" | jq --argjson lim ${MAX_FILE_AVG_CYCLO} '[ .[] | select(has("avg_cyclo") and .avg_cyclo > $lim) ] | length')))
fi
if [ -n "$KEY_NOM" ]; then
  VIOLATIONS=$((VIOLATIONS + $(echo "${FILE_ROWS_JSON}" | jq --argjson lim ${MAX_FILE_FUNC_COUNT} '[ .[] | select(has("nom") and .nom > $lim) ] | length')))
else
  VIOLATIONS=$((VIOLATIONS + $(echo "${FILE_ROWS_JSON}" | jq --argjson lim ${MAX_FILE_FUNC_COUNT} '[ .[] | select(has("func_count") and .func_count > $lim) ] | length')))
fi

# Parse errors
if [ "${ENFORCE_NO_PARSE_ERRORS}" = "true" ] && [ $PARSE_ERRS -ne 0 ]; then
  VIOLATIONS=$((VIOLATIONS + 1))
fi

# Warnings
if [ $WARN_FUNC_CYCLO -gt 0 ] && [ -n "$KEY_CYCLO" ]; then
  WARNINGS=$((WARNINGS + $(echo "${FUNC_ROWS_JSON}" | jq --argjson lim ${WARN_FUNC_CYCLO} '[ .[] | select(.cyclo != null and .cyclo > $lim) ] | length')))
fi
if [ $WARN_FILE_AVG_CYCLO -gt 0 ] && [ -n "$KEY_CYCLO" ]; then
  WARNINGS=$((WARNINGS + $(echo "${FILE_ROWS_JSON}" | jq --argjson lim ${WARN_FILE_AVG_CYCLO} '[ .[] | select(has("avg_cyclo") and .avg_cyclo > $lim) ] | length')))
fi

# Append violations and warnings with details
{
  echo "## Violations"
  if [ $VIOLATIONS -gt 0 ]; then
    # Per-function
    [ -n "$KEY_CYCLO" ] && echo "${FUNC_ROWS_JSON}" | jq -r --argjson lim ${MAX_FUNC_CYCLO} '
      [ .[] | select(.cyclo != null and .cyclo > $lim)
        | "- cyclomatic: " + (.cyclo|tostring) + " / " + ($lim|tostring)
          + " :: " + (.file // "<unknown>") + " :: " + (.name // "<??>")
      ] | .[]?'
    [ -n "$KEY_COGN" ] && echo "${FUNC_ROWS_JSON}" | jq -r --argjson lim ${MAX_FUNC_COGNITIVE} '
      [ .[] | select(.cogn != null and .cogn > $lim)
        | "- cognitive: " + (.cogn|tostring) + " / " + ($lim|tostring)
          + " :: " + (.file // "<unknown>") + " :: " + (.name // "<??>")
      ] | .[]?'
    [ -n "$KEY_ARGS" ] && echo "${FUNC_ROWS_JSON}" | jq -r --argjson lim ${MAX_FUNC_ARGS} '
      [ .[] | select(.args != null and .args > $lim)
        | "- args: " + (.args|tostring) + " / " + ($lim|tostring)
          + " :: " + (.file // "<unknown>") + " :: " + (.name // "<??>")
      ] | .[]?'
    [ -n "$KEY_NEST" ] && echo "${FUNC_ROWS_JSON}" | jq -r --argjson lim ${MAX_FUNC_NESTING} '
      [ .[] | select(.nest != null and .nest > $lim)
        | "- nesting: " + (.nest|tostring) + " / " + ($lim|tostring)
          + " :: " + (.file // "<unknown>") + " :: " + (.name // "<??>")
      ] | .[]?'
    # Per-file
    [ -n "$KEY_CYCLO" ] && echo "${FILE_ROWS_JSON}" | jq -r --argjson lim ${MAX_FILE_AVG_CYCLO} '
      [ .[] | select(has("avg_cyclo") and .avg_cyclo > $lim)
        | "- file avg cyclomatic: " + (.avg_cyclo|tostring) + " / " + ($lim|tostring)
          + " :: " + (.file // "<unknown>")
      ] | .[]?'
    if [ -n "$KEY_NOM" ]; then
      echo "${FILE_ROWS_JSON}" | jq -r --argjson lim ${MAX_FILE_FUNC_COUNT} '
        [ .[] | select(has("nom") and .nom > $lim)
          | "- file functions (nom): " + (.nom|tostring) + " / " + ($lim|tostring)
            + " :: " + (.file // "<unknown>")
        ] | .[]?'
    else
      echo "${FILE_ROWS_JSON}" | jq -r --argjson lim ${MAX_FILE_FUNC_COUNT} '
        [ .[] | select(has("func_count") and .func_count > $lim)
          | "- file functions: " + (.func_count|tostring) + " / " + ($lim|tostring)
            + " :: " + (.file // "<unknown>")
        ] | .[]?'
    fi
    if [ "${ENFORCE_NO_PARSE_ERRORS}" = "true" ] && [ $PARSE_ERRS -ne 0 ]; then
      echo "- parse errors detected by rust-code-analysis-cli"
    fi
  else
    echo "- None"
  fi
  echo
  echo "## Warnings"
  if [ $WARNINGS -gt 0 ]; then
    if [ $WARN_FUNC_CYCLO -gt 0 ] && [ -n "$KEY_CYCLO" ]; then
      echo "${FUNC_ROWS_JSON}" | jq -r --argjson lim ${WARN_FUNC_CYCLO} '
        [ .[] | select(.cyclo != null and .cyclo > $lim)
          | "- cyclomatic: " + (.cyclo|tostring) + " / " + ($lim|tostring)
            + " :: " + (.file // "<unknown>") + " :: " + (.name // "<??>")
        ] | .[]?'
    fi
    if [ $WARN_FILE_AVG_CYCLO -gt 0 ] && [ -n "$KEY_CYCLO" ]; then
      echo "${FILE_ROWS_JSON}" | jq -r --argjson lim ${WARN_FILE_AVG_CYCLO} '
        [ .[] | select(has("avg_cyclo") and .avg_cyclo > $lim)
          | "- file avg cyclomatic: " + (.avg_cyclo|tostring) + " / " + ($lim|tostring)
            + " :: " + (.file // "<unknown>")
        ] | .[]?'
    fi
  else
    echo "- None"
  fi
  echo
  echo "## Debug"
  echo
  echo "Tool command:"
  echo
  echo '```bash'
  printf "%q " "${CMD[@]}"
  echo
  echo '```'
  echo
  echo "Tool output (first run):"
  echo
  echo '```text'
  echo "${RCA_OUT}"
  echo '```'
  echo
  echo "Metrics JSON head (first 200 lines):"
  echo
  echo '```json'
  sed -n '1,200p' "${CUR_METRICS}"
  echo '```'
} >>"${REPORT_FILE}"

# ---------- Outcome ----------
log "Wrote report: ${REPORT_FILE}"

if [ $VIOLATIONS -gt 0 ]; then
  log "FAIL: ${VIOLATIONS} violation(s). See ${REPORT_FILE}"
  exit 1
fi

log "PASS: quality gate satisfied. See ${REPORT_FILE}"
