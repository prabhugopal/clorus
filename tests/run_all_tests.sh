#!/bin/bash
# Clorus Comprehensive Test Suite Runner
# Run this before any build to ensure all features work
# Updated for reorganized test structure:
#   - tests/language/ - Language feature tests (conditionals, loops, functions)
#   - tests/stdlib/ - Standard library tests
#   - tests/compiler/ - Compiler-specific tests
#   - tests/integration/ - Integration and system tests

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
# Engines for semantics parity checks. Values: "jit", "legacy"
CLORUS_TEST_ENGINES="${CLORUS_TEST_ENGINES:-jit legacy}"
CLORUS_TEST_TIMEOUT_SECONDS="${CLORUS_TEST_TIMEOUT_SECONDS:-60}"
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

# Check if clorus binary exists
if [ ! -f "$CLORUS_BIN" ]; then
    echo -e "${RED}Error: Clorus binary not found at $CLORUS_BIN${NC}"
    echo "Please run: cargo build --release"
    exit 1
fi

# Detect timeout command (timeout on Linux, gtimeout on macOS with coreutils)
TIMEOUT_CMD=""
if command -v timeout &> /dev/null; then
    TIMEOUT_CMD="timeout ${CLORUS_TEST_TIMEOUT_SECONDS}s"
elif command -v gtimeout &> /dev/null; then
    TIMEOUT_CMD="gtimeout ${CLORUS_TEST_TIMEOUT_SECONDS}s"
else
    # No timeout available - tests will run without timeout
    TIMEOUT_CMD=""
fi

echo "================================================"
echo "  CLORUS COMPREHENSIVE TEST SUITE"
echo "================================================"
echo "  Engines: $CLORUS_TEST_ENGINES"
echo "  Parallel jobs: $CLORUS_TEST_JOBS"
echo "  Isolated artifacts: $CLORUS_TEST_ISOLATE"
if [ -n "$TIMEOUT_CMD" ]; then
    echo "  Timeout: ${CLORUS_TEST_TIMEOUT_SECONDS}s per test"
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
        legacy) run_flag="--legacy-run" ;;
        jit) ;;
        *) return 99 ;;
    esac

    local target_dir
    target_dir=$(mktemp -d "/tmp/clorus-test-target.XXXXXX")
    local env_vars=(CLORUS_ENTRY_FILE="$test_file" CLORUS_TARGET_DIR="$target_dir")
    if [ "$CLORUS_TEST_ISOLATE" = "1" ]; then
        local root="${CLORUS_TEST_ISOLATION_ROOT}/${mode}"
        mkdir -p "$root/cargo-target" "$root/tmp"
        env_vars+=(CARGO_TARGET_DIR="$root/cargo-target" TMPDIR="$root/tmp")
    fi

    local code=0
    env "${env_vars[@]}" $TIMEOUT_CMD "$CLORUS_BIN" run $run_flag >"$output" 2>&1 || code=$?
    rm -rf "$target_dir"
    return $code
}

run_one() {
    invoke_clorus "$1" "$2" /dev/null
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
        if run_one "$mode" "$test_file"; then
            echo "PASS" > "$result_file"
        else
            local code=$?
            if [ "$code" -eq 99 ]; then
                echo "SKIP" > "$result_file"
                echo "  File: $test_file (mode=$mode, reason=unknown-engine)" > "${result_file}.details"
            else
                echo "FAIL" > "$result_file"
                echo "  File: $test_file (mode=$mode)" > "${result_file}.details"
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
export CLORUS_BIN TIMEOUT_CMD CLORUS_TEST_ISOLATE CLORUS_TEST_ISOLATION_ROOT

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
    done < <(find "$category_path" \( -name "*.clr" -o -name "*.clrs" \) -print0 | sort -z)

    local labels=()
    local jobs_file
    jobs_file=$(mktemp "/tmp/clorus-test-jobs.XXXXXX")
    local index=0 test_file mode
    for test_file in "${test_files[@]}"; do
        for mode in $CLORUS_TEST_ENGINES; do
            printf "%s\t%s\t%s\n" "$index" "$mode" "$test_file" >> "$jobs_file"
            labels+=("$(basename "$(dirname "$test_file")")/$(basename "$test_file" .clr) [$mode]")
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
                [ -f "$result.details" ] && cat "$result.details" >> test_failures.log
                ;;
            *)
                echo -e "${RED}✗ FAIL${NC}"
                ((FAILED+=1))
                [ -f "$result.details" ] && cat "$result.details" >> test_failures.log
                ;;
        esac
    done
    rm -rf "$CLORUS_TEST_RESULTS" "$jobs_file"
}

run_repl_regressions() {
    echo -e "\n${BLUE}5. REPL REGRESSION TESTS${NC}"

    local repl_output_file="/tmp/clorus_repl_regression.log"
    local clorus_bin_abs
    clorus_bin_abs="$(cd "$(dirname "$CLORUS_BIN")" && pwd)/$(basename "$CLORUS_BIN")"
    local clorus_home_for_tests
    clorus_home_for_tests="$(cd "$(dirname "$clorus_bin_abs")/../.." && pwd)"
    local mode

    for mode in $CLORUS_TEST_ENGINES; do
        printf "%-50s" "Testing repl/core-map-defmacro [$mode]..."

        if [ "$mode" = "legacy" ]; then
            # REPL exercises JIT path; legacy mode is not applicable here.
            echo -e "${YELLOW}⚠ SKIP${NC}"
            ((SKIPPED+=1))
            continue
        fi

        # Formerly skipped here on Linux: this exact script used to segfault
        # in JIT mode on Linux only (never macOS), when the clorus-core
        # dylib isn't pre-installed. Root-caused via live interactive gdb:
        # MCJIT-emitted calls to `clorus-runtime`'s statically-linked
        # `extern "C" clorus_*` functions were resolved via dlsym-style
        # process symbol lookup, which on ELF/Linux only searches the
        # dynamic symbol table (.dynsym) -- and by default a normal
        # (non-cdylib) executable's own global symbols are never added
        # there. Every runtime call therefore resolved to a NULL address,
        # which LLVM silently baked in as a literal `movabs $0x0, %rax;
        # call *%rax` -- a guaranteed segfault on the very first such call.
        # Fixed by linking the `clorus`/`repl-dev`/`replx` binaries with
        # `-rdynamic` (see crates/clorus-cli/build.rs et al.), which exports
        # their own global symbols into .dynsym so JIT-time symbol
        # resolution can actually find them. macOS's Mach-O/dyld already
        # exposes a PIE executable's symbols this way, which is why this
        # never reproduced there. This test now runs unconditionally.

        # Pipe scripted input to REPL and validate key behaviors:
        # - defmacro returns var-ish symbol name
        # - macro expansion has usable env form
        # - core map is callable
        if (
            cd /tmp && cat <<'EOF' | CLORUS_HOME="$clorus_home_for_tests" CLORUS_REPL_NO_AUTO_LOAD=1 CLORUS_REPL_LOAD_STDLIB=1 "$clorus_bin_abs" repl > "$repl_output_file" 2>&1
(defmacro show-env [] &env)
(show-env)
(map #(* % 2) [1 2 3 4])
(map (constantly 9) [1 2 3])
(filter odd? [1 2 3 4 5])
(take 3 [10 20 30 40])
(drop 2 [10 20 30 40])
(set [1 2 3 1])
(vec '(1 2 3))
(some (fn [x] (if (= x 2) :found nil)) [1 2 3])
(find {:a nil} :a)
(seq [1 2 3])
(map-indexed (fn [i x] (+ i x)) [10 10 10])
(keep-indexed (fn [i x] (if (even? i) x nil)) [10 20 30 40])
(into [] (map inc [1 2 3]))
(transduce (take 2) conj [] [1 2 3])
(let [take-nth-fn take-nth] (take-nth-fn 2 [0 1 2 3]))
(let [transduce-fn transduce] (transduce-fn (map identity) conj [] [1 2]))
:q
EOF
        )
        then
            :
        else
            echo -e "${RED}✗ FAIL${NC}"
            ((FAILED+=1))
            echo "  File: repl/core-map-defmacro (mode=$mode, reason=repl-exit-nonzero)" >> test_failures.log
            continue
        fi

        if grep -qE "#'.+/show-env" "$repl_output_file" \
            && grep -Fq "(2 4 6 8)" "$repl_output_file" \
            && grep -Fq "(9 9 9)" "$repl_output_file" \
            && grep -Fq "(1 3 5)" "$repl_output_file" \
            && grep -Fq "(10 20 30)" "$repl_output_file" \
            && grep -Fq "(30 40)" "$repl_output_file" \
            && grep -Fq "#{1 2 3}" "$repl_output_file" \
            && grep -Fq "[2 3 4]" "$repl_output_file" \
            && grep -Fq "[1 2]" "$repl_output_file" \
            && grep -Fq ":found" "$repl_output_file" \
            && grep -Fq ":a" "$repl_output_file" \
            && grep -Fq "(1 2 3)" "$repl_output_file" \
            && grep -Fq "(10 11 12)" "$repl_output_file" \
            && grep -Fq "(10 30)" "$repl_output_file" \
            && grep -Fq "(0 2)" "$repl_output_file" \
            && grep -Fq "[1 2]" "$repl_output_file" \
            && ! grep -qE "(Undefined function: (map|set|vec|some|find|seq|map-indexed|keep-indexed|into|transduce|take-nth)|Attempted to call null as function)" "$repl_output_file"; then
            echo -e "${GREEN}✓ PASS${NC}"
            ((PASSED+=1))
        else
            echo -e "${RED}✗ FAIL${NC}"
            ((FAILED+=1))
            echo "  File: repl/core-map-defmacro (mode=$mode)" >> test_failures.log
            echo "  Output: $repl_output_file" >> test_failures.log
        fi
    done
}

run_runtime_noise_regressions() {
    echo -e "\n${BLUE}6. RUNTIME NOISE REGRESSION TESTS${NC}"

    local mode
    local output_file
    local noise_pattern="Attempted to call non-function|Attempted to call null as function|Attempted to call unresolved var as function|Arity mismatch:|Attempted to deref invalid value pointer"
    local test_file="tests/stdlib/test-core-seq-builder-error-paths.clr"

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
            } >> test_failures.log
            return 1
        else
            echo -e "${GREEN}✓ PASS${NC}"
            ((PASSED+=1))
            rm -f "$output_file"
        fi
    done
}

# Clear previous failure log
rm -f test_failures.log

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
run_runtime_noise_regressions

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
    echo -e "${RED}Failed tests logged to: test_failures.log${NC}"
    echo ""
    exit 1
else
    echo ""
    echo -e "${GREEN}All tests passed! ✓${NC}"
    echo ""
    exit 0
fi
