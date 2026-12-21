#!/usr/bin/env bash
# Build the Clorus toolchain: the `clorus` binary and the runtime archive
# (libclorus_runtime.a) that programs built ahead of time link against.
# Both come from one workspace build, so they always match.
#
#   scripts/build/build.sh            release build (target/release)
#   scripts/build/build.sh --debug    debug build (target/debug)

set -euo pipefail

cd "$(dirname "$0")/../.."

profile=release
if [[ "${1:-}" == "--debug" ]]; then
  profile=debug
fi

echo "Building Clorus ($profile)..."
if [[ "$profile" == release ]]; then
  cargo build --release --workspace
else
  cargo build --workspace
fi

for artifact in clorus libclorus_runtime.a; do
  if [[ ! -f "target/$profile/$artifact" ]]; then
    echo "error: the build did not produce target/$profile/$artifact" >&2
    exit 1
  fi
done
echo "Built target/$profile/clorus and target/$profile/libclorus_runtime.a"
