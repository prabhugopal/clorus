#!/bin/bash
# The Clorus test suite: every test under tests/, on both engines, plus the
# REPL sessions, error snapshots and project tests. See docs/guides/TESTING.md.

# NOTE: deliberately no `set -e`. Every test failure is captured via
# PASSED/FAILED/SKIPPED counters and test_failures.log; the script must run
# the full suite and report a complete summary, not stop at the first
# failure it hits.

# Colors for output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

CLORUS_BIN="${CLORUS_BIN:-./target/release/clorus}"
TEST_DIR="./tests"
PASSED=0
FAILED=0
SKIPPED=0
export CLORUS_HOME="${CLORUS_HOME:-$(pwd)}"
# Engines for semantics parity checks. Values: "jit", "aot"
CLORUS_TEST_ENGINES="${CLORUS_TEST_ENGINES:-jit aot}"
CLORUS_TEST_TIMEOUT_SECONDS="${CLORUS_TEST_TIMEOUT_SECONDS:-60}"
# Each command of a project test: one may build a Rust bridge from nothing,
# compiling its crates with Cargo, which takes minutes, not seconds.
CLORUS_PROJECT_TIMEOUT_SECONDS="${CLORUS_PROJECT_TIMEOUT_SECONDS:-600}"
# Test runs in parallel: every (test file, engine) pair is one job. Default:
# all but two of the machine's logical CPUs.
default_jobs() {
    local cpus
    cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 2)
    [ "$cpus" -gt 3 ] && echo $((cpus - 2)) || echo 2
}
CLORUS_TEST_JOBS="${CLORUS_TEST_JOBS:-$(default_jobs)}"
CLORUS_TEST_ISOLATE="${CLORUS_TEST_ISOLATE:-1}"
CLORUS_TEST_ISOLATION_ROOT="${CLORUS_TEST_ISOLATION_ROOT:-/tmp/clorus-test-isolation}"
# Where failures' details are written: two suites run at once (the release
# and debug-rc builds) each give their own.
CLORUS_TEST_FAILURES="${CLORUS_TEST_FAILURES:-test_failures.log}"

# Check if clorus binary exists
if [ ! -f "$CLORUS_BIN" ]; then
    echo -e "${RED}Error: Clorus binary not found at $CLORUS_BIN${NC}"
    echo "Please run: cargo build --release"
    exit 1
fi
CLORUS_BIN_ABS="$(cd "$(dirname "$CLORUS_BIN")" && pwd)/$(basename "$CLORUS_BIN")"

# --bless-errors: write each error snapshot's output as its expected output.
# --bless-projects: the same for project tests.
BLESS_ERRORS=0
BLESS_PROJECTS=0
for arg in "$@"; do
    [ "$arg" = "--bless-errors" ] && BLESS_ERRORS=1
    [ "$arg" = "--bless-projects" ] && BLESS_PROJECTS=1
done

# Detect timeout command (timeout on Linux, gtimeout on macOS with coreutils)
TIMEOUT_CMD=""
PROJECT_TIMEOUT_CMD=""
for tool in timeout gtimeout; do
    if command -v "$tool" &> /dev/null; then
        TIMEOUT_CMD="$tool ${CLORUS_TEST_TIMEOUT_SECONDS}s"
        PROJECT_TIMEOUT_CMD="$tool ${CLORUS_PROJECT_TIMEOUT_SECONDS}s"
        break
    fi
done

echo "================================================"
echo "  CLORUS COMPREHENSIVE TEST SUITE"
echo "================================================"
echo "  Engines: $CLORUS_TEST_ENGINES"
echo "  Parallel jobs: $CLORUS_TEST_JOBS"
echo "  Isolated artifacts: $CLORUS_TEST_ISOLATE"
if [ -n "$TIMEOUT_CMD" ]; then
    echo "  Timeout: ${CLORUS_TEST_TIMEOUT_SECONDS}s per test, ${CLORUS_PROJECT_TIMEOUT_SECONDS}s per project command"
else
    echo "  Timeout: disabled (timeout command not found)"
fi
echo ""

# Run one Clorus program in the given engine, writing combined output to
# $3. Every invocation gets its own build output directory
# (CLORUS_TARGET_DIR), so parallel AOT builds never share object files or
# executables. Returns 99 for an unknown engine.
invoke_clorus() {
    local mode=$1
    local test_file=$2
    local output=$3
    local run_flag=""
    case "$mode" in
        aot) run_flag="--aot" ;;
        jit) ;;
        *) return 99 ;;
    esac

    local target_dir
    target_dir=$(mktemp -d "/tmp/clorus-test-target.XXXXXX")
    # Run from tests/, the suite's project (tests/Clorus.toml), so a test
    # requires fixtures.* as any project requires its namespaces.
    local env_vars=(CLORUS_ENTRY_FILE="${test_file#"$TEST_DIR"/}" CLORUS_TARGET_DIR="$target_dir")
    if [ "$CLORUS_TEST_ISOLATE" = "1" ]; then
        local root="${CLORUS_TEST_ISOLATION_ROOT}/${mode}"
        mkdir -p "$root/cargo-target" "$root/tmp"
        env_vars+=(CARGO_TARGET_DIR="$root/cargo-target" TMPDIR="$root/tmp")
    fi

    local code=0
    (cd "$TEST_DIR" && env "${env_vars[@]}" $TIMEOUT_CMD "$CLORUS_BIN_ABS" run $run_flag) >"$output" 2>&1 || code=$?
    rm -rf "$target_dir"
    return $code
}

run_one() {
    invoke_clorus "$1" "$2" "${3:-/dev/null}"
}

# The engines a test file says it runs on (";; ENGINES: jit"), else all.
# A file whose behaviour differs by engine says so: eval needs the
# compiler, which the JIT engine has and a program built ahead of time
# does not, so the two are tested by separate files.
test_engines() {
    local engines
    engines=$(rg "^;+\\s*ENGINES:\\s*(.+)$" "$1" -r '$1' | head -n 1)
    echo "${engines:-$CLORUS_TEST_ENGINES}"
}

expected_compile_error() {
    local test_file=$1
    rg "^;\\s*EXPECT_COMPILE_ERROR:\\s*(.+)$" "$test_file" -r '$1' | head -n 1
}

run_test_mode() {
    local mode=$1
    local test_file=$2
    local expected_error=$3
    local result_file=$4
    local output_file
    local exit_code=0

    output_file=$(mktemp "/tmp/clorus-test-output.XXXXXX")

    if [ -n "$expected_error" ]; then
        invoke_clorus "$mode" "$test_file" "$output_file" || exit_code=$?
        if [ "$exit_code" -eq 99 ]; then
            echo "SKIP" > "$result_file"
            echo "  File: $test_file (mode=$mode, reason=unknown-engine)" > "${result_file}.details"
            rm -f "$output_file"
            return 0
        fi

        if [ "$exit_code" -ne 0 ] && rg -q --fixed-strings "$expected_error" "$output_file"; then
            echo "PASS" > "$result_file"
        else
            echo "FAIL" > "$result_file"
            {
                echo "  File: $test_file (mode=$mode, expected_compile_error=$expected_error)"
                echo "  Output: $output_file"
            } > "${result_file}.details"
        fi
    else
        if run_one "$mode" "$test_file" "$output_file"; then
            echo "PASS" > "$result_file"
        else
            local code=$?
            if [ "$code" -eq 99 ]; then
                echo "SKIP" > "$result_file"
                echo "  File: $test_file (mode=$mode, reason=unknown-engine)" > "${result_file}.details"
            else
                echo "FAIL" > "$result_file"
                # 124 is the timeout's exit code: a slow test, not a wrong one.
                local reason="exit=$code"
                [ "$code" -eq 124 ] && reason="timed out after ${CLORUS_TEST_TIMEOUT_SECONDS}s"
                {
                    echo "  File: $test_file (mode=$mode, $reason)"
                    # What it printed last, so a failure seen once (a flaky
                    # one) can still be told apart.
                    tail -n 15 "$output_file" | sed 's/^/    | /'
                } > "${result_file}.details"
            fi
        fi
    fi

    rm -f "$output_file"
}

# One job: "index<TAB>engine<TAB>file". Writes the result to
# $CLORUS_TEST_RESULTS/<index> (and <index>.details on failure).
run_job() {
    local index mode test_file
    IFS=$'\t' read -r index mode test_file <<< "$1"
    run_test_mode "$mode" "$test_file" "$(expected_compile_error "$test_file")" \
        "$CLORUS_TEST_RESULTS/$index"
}

# Parallel workers are separate shells: they need these.
export -f invoke_clorus run_one expected_compile_error run_test_mode run_job
export CLORUS_BIN CLORUS_BIN_ABS TEST_DIR TIMEOUT_CMD CLORUS_TEST_TIMEOUT_SECONDS CLORUS_TEST_ISOLATE CLORUS_TEST_ISOLATION_ROOT

# Run every test in a category, all engines, CLORUS_TEST_JOBS at a time;
# results are reported in the same order as a sequential run.
run_category() {
    local category=$1
    local category_path="$TEST_DIR/$category"

    if [ ! -d "$category_path" ]; then
        echo -e "${YELLOW}⚠ Category $category not found${NC}"
        return
    fi

    echo -e "\n${BLUE}=== Testing: $category ===${NC}"

    local test_files=()
    while IFS= read -r -d '' file; do
        test_files+=("$file")
    done < <(find "$category_path" -name "*.clrs" -print0 | sort -z)

    local labels=()
    local jobs_file
    jobs_file=$(mktemp "/tmp/clorus-test-jobs.XXXXXX")
    local index=0 test_file mode
    for test_file in "${test_files[@]}"; do
        local engines
        engines=" $(test_engines "$test_file") "
        for mode in $CLORUS_TEST_ENGINES; do
            [[ "$engines" == *" $mode "* ]] || continue
            printf "%s\t%s\t%s\n" "$index" "$mode" "$test_file" >> "$jobs_file"
            labels+=("$(basename "$(dirname "$test_file")")/$(basename "$test_file" .clrs) [$mode]")
            index=$((index + 1))
        done
    done

    export CLORUS_TEST_RESULTS
    CLORUS_TEST_RESULTS=$(mktemp -d "/tmp/clorus-test-results.XXXXXX")
    tr '\n' '\0' < "$jobs_file" | xargs -0 -P "$CLORUS_TEST_JOBS" -n 1 "$BASH" -c 'run_job "$1"' _

    local i status result
    for i in "${!labels[@]}"; do
        printf "%-50s" "Testing ${labels[$i]}..."
        result="$CLORUS_TEST_RESULTS/$i"
        status=$(cat "$result" 2>/dev/null || echo FAIL)
        case "$status" in
            PASS)
                echo -e "${GREEN}✓ PASS${NC}"
                ((PASSED+=1))
                ;;
            SKIP)
                echo -e "${YELLOW}⚠ SKIP${NC}"
                ((SKIPPED+=1))
                [ -f "$result.details" ] && cat "$result.details" >> "$CLORUS_TEST_FAILURES"
                ;;
            *)
                echo -e "${RED}✗ FAIL${NC}"
                ((FAILED+=1))
                [ -f "$result.details" ] && cat "$result.details" >> "$CLORUS_TEST_FAILURES"
                ;;
        esac
    done
    rm -rf "$CLORUS_TEST_RESULTS" "$jobs_file"
}

run_repl_regressions() {
    echo -e "\n${BLUE}5. REPL TRANSCRIPT TESTS${NC}"

    # Each tests/repl/NAME.in is fed to `clorus repl` (from tests/repl, so its
    # src/ fixtures can be required); its output must be NAME.out exactly.
    local clorus_bin_abs
    clorus_bin_abs="$(cd "$(dirname "$CLORUS_BIN")" && pwd)/$(basename "$CLORUS_BIN")"
    local clorus_home_for_tests
    clorus_home_for_tests="$(cd "$(dirname "$clorus_bin_abs")/../.." && pwd)"
    local repl_dir input name expected actual
    repl_dir="$(cd "$TEST_DIR/repl" && pwd)"

    for input in "$repl_dir"/*.in; do
        name=$(basename "$input" .in)
        expected="${input%.in}.out"
        actual=$(mktemp "/tmp/clorus-repl-$name.XXXXXX")
        printf "%-50s" "Testing repl/$name..."
        (cd "$repl_dir" && CLORUS_HOME="$clorus_home_for_tests" CLORUS_REPL_NO_AUTO_LOAD=1 \
            $TIMEOUT_CMD "$clorus_bin_abs" repl < "$input" > "$actual" 2>&1)
        local code=$?
        if [ $code -eq 0 ] && diff -u "$expected" "$actual" > /dev/null; then
            echo -e "${GREEN}✓ PASS${NC}"
            ((PASSED+=1))
            rm -f "$actual"
        else
            echo -e "${RED}✗ FAIL${NC}"
            ((FAILED+=1))
            {
                echo "  File: repl/$name (exit $code)"
                diff -u "$expected" "$actual" | head -40
            } >> "$CLORUS_TEST_FAILURES"
        fi
    done
}

run_error_snapshots() {
    echo -e "\n${BLUE}6. ERROR SNAPSHOT TESTS${NC}"

    # Each tests/errors/NAME.clrs fails on purpose; what it writes to stderr,
    # on each engine, must be NAME.stderr exactly. With --bless-errors the
    # output is written there instead (see tests/errors/README.md).
    local errors_dir="$TEST_DIR/errors"
    local input name expected actual mode
    for input in "$errors_dir"/*.clrs; do
        name=$(basename "$input" .clrs)
        expected="${input%.clrs}.stderr"
        for mode in jit aot; do
            actual=$(mktemp "/tmp/clorus-error-$name.XXXXXX")
            printf "%-50s" "Testing errors/$name ($mode)..."
            (cd "$TEST_DIR" && invoke_clorus_stderr "$mode" "errors/$name.clrs" "$actual")
            if [ "$BLESS_ERRORS" = "1" ] && [ "$mode" = "jit" ]; then
                cp "$actual" "$expected"
            fi
            if [ -f "$expected" ] && diff -u "$expected" "$actual" > /dev/null; then
                echo -e "${GREEN}✓ PASS${NC}"
                ((PASSED+=1))
            else
                echo -e "${RED}✗ FAIL${NC}"
                ((FAILED+=1))
                {
                    echo "  File: errors/$name ($mode)"
                    [ -f "$expected" ] && diff -u "$expected" "$actual" | head -40
                } >> "$CLORUS_TEST_FAILURES"
            fi
            rm -f "$actual"
        done
    done
}

# Like invoke_clorus, but only stderr goes to $3: build progress, on
# stdout, is not part of an error.
invoke_clorus_stderr() {
    local run_flag=""
    [ "$1" = "aot" ] && run_flag="--aot"
    local target_dir
    target_dir=$(mktemp -d "/tmp/clorus-test-target.XXXXXX")
    CLORUS_ENTRY_FILE="$2" CLORUS_TARGET_DIR="$target_dir" \
        $TIMEOUT_CMD "$CLORUS_BIN_ABS" run -q $run_flag > /dev/null 2> "$3"
    rm -rf "$target_dir"
}

run_runtime_noise_regressions() {
    echo -e "\n${BLUE}7. RUNTIME NOISE REGRESSION TESTS${NC}"

    local mode
    local output_file
    local noise_pattern="Attempted to call non-function|Attempted to call null as function|Attempted to call unresolved var as function|Arity mismatch:|Attempted to deref invalid value pointer"
    local test_file="tests/stdlib/test-core-seq-builder-error-paths.clrs"

    for mode in $CLORUS_TEST_ENGINES; do
        printf "%-50s" "Testing runtime/no-call-noise [$mode]..."
        output_file=$(mktemp "/tmp/clorus-runtime-noise.XXXXXX")

        local code=0
        invoke_clorus "$mode" "$test_file" "$output_file" || code=$?
        if [ "$code" -eq 99 ]; then
            echo -e "${YELLOW}⚠ SKIP${NC}"
            ((SKIPPED+=1))
            rm -f "$output_file"
            continue
        fi

        if rg -q "$noise_pattern" "$output_file"; then
            echo -e "${RED}✗ FAIL${NC}"
            ((FAILED+=1))
            {
                echo "  File: runtime/no-call-noise (mode=$mode)"
                echo "  Output: $output_file"
            } >> "$CLORUS_TEST_FAILURES"
            return 1
        else
            echo -e "${GREEN}✓ PASS${NC}"
            ((PASSED+=1))
            rm -f "$output_file"
        fi
    done
}

run_project_tests() {
    echo -e "\n${BLUE}8. PROJECT TESTS${NC}"

    # Each tests/projects/NAME.sh runs `clorus` commands (as $CLORUS) in a
    # fresh copy of tests/projects/NAME/; its output, without timings, must
    # be NAME.out exactly. With --bless-projects it is written there instead.
    local projects_dir clorus_home script name expected actual work
    projects_dir="$(cd "$TEST_DIR/projects" && pwd)"
    clorus_home="$(cd "$(dirname "$CLORUS_BIN_ABS")/../.." && pwd)"
    for script in "$projects_dir"/*.sh; do
        name=$(basename "$script" .sh)
        # NAME.<os>.out, where there is one for this OS (`uname -s`,
        # lowercased: darwin, linux), is what the test gives there.
        expected="$projects_dir/$name.$(uname -s | tr '[:upper:]' '[:lower:]').out"
        [ -f "$expected" ] || expected="$projects_dir/$name.out"
        actual=$(mktemp "/tmp/clorus-project-$name.XXXXXX")
        work=$(mktemp -d "/tmp/clorus-project-$name.XXXXXX")
        printf "%-50s" "Testing projects/$name..."
        cp -R "$projects_dir/$name/." "$work/"
        (cd "$work" && CLORUS="env CLORUS_HOME=$clorus_home $PROJECT_TIMEOUT_CMD $CLORUS_BIN_ABS" bash "$script" 2>&1) \
            | sed -E 's/ in [0-9]+\.[0-9]+s$/ in Ns/' > "$actual"
        if [ "$BLESS_PROJECTS" = "1" ]; then
            cp "$actual" "$expected"
        fi
        if [ -f "$expected" ] && diff -u "$expected" "$actual" > /dev/null; then
            echo -e "${GREEN}✓ PASS${NC}"
            ((PASSED+=1))
        else
            echo -e "${RED}✗ FAIL${NC}"
            ((FAILED+=1))
            {
                echo "  File: projects/$name"
                [ -f "$expected" ] && diff -u "$expected" "$actual" | head -40
            } >> "$CLORUS_TEST_FAILURES"
        fi
        rm -rf "$actual" "$work"
    done
}

# Clear previous failure log
rm -f "$CLORUS_TEST_FAILURES"

# Run tests by category - Updated for new structure
echo -e "${BLUE}1. LANGUAGE FEATURE TESTS${NC}"
run_category "language"

echo -e "\n${BLUE}2. STANDARD LIBRARY TESTS${NC}"
run_category "stdlib"

echo -e "\n${BLUE}3. COMPILER TESTS${NC}"
run_category "compiler"

echo -e "\n${BLUE}4. INTEGRATION TESTS${NC}"
run_category "integration"

run_repl_regressions
run_error_snapshots
run_runtime_noise_regressions
run_project_tests

# Summary
echo ""
echo "================================================"
echo "  TEST SUMMARY"
echo "================================================"
echo -e "${GREEN}Passed: $PASSED${NC}"
echo -e "${RED}Failed: $FAILED${NC}"
echo -e "${YELLOW}Skipped: $SKIPPED${NC}"

if [ $FAILED -gt 0 ]; then
    echo ""
    echo -e "${RED}Failed tests logged to: $CLORUS_TEST_FAILURES${NC}"
    echo ""
    exit 1
else
    echo ""
    echo -e "${GREEN}All tests passed! ✓${NC}"
    echo ""
    exit 0
fi
