#!/usr/bin/env bash
# Build Clorus and install it, by default into ~/.clorus:
#
#   bin/clorus                 the compiler, build tool and REPL
#   lib/libclorus_runtime.a    the runtime programs built ahead of time link
#   stdlib/                    the standard library's sources
#   interop/clorus-interop/    the crate Rust dependencies' bridge builds against
#
# The installed binary finds lib/, stdlib/ and interop/ beside itself, so
# all of them must come from one build: this script always builds first (a
# no-op when the build is current), replaces them together, and keeps the
# previous ones in .previous/ until the next install. It replaces only
# these: other files in bin/, lib/ and the install directory are left
# alone. It then builds and runs a small
# program with the installed toolchain, both run by the JIT and built ahead
# of time, and fails if either does not work.
#
#   scripts/install/install.sh [INSTALL_DIR]

set -euo pipefail

repo="$(cd "$(dirname "$0")/../.." && pwd)"
install_dir="${1:-$HOME/.clorus}"
mkdir -p "$install_dir"
install_dir="$(cd "$install_dir" && pwd)"

"$repo/scripts/build/build.sh"

# Stage the new toolchain beside the old one, then swap.
staging="$install_dir/.staging"
rm -rf "$staging"
mkdir -p "$staging/bin" "$staging/lib"
cp "$repo/target/release/clorus" "$staging/bin/clorus"
cp "$repo/target/release/libclorus_runtime.a" "$staging/lib/libclorus_runtime.a"
cp -R "$repo/stdlib" "$staging/stdlib"
mkdir -p "$staging/interop/clorus-interop"
cp -R "$repo/crates/clorus-interop/Cargo.toml" "$repo/crates/clorus-interop/src" "$staging/interop/clorus-interop/"

previous="$install_dir/.previous"
rm -rf "$previous"
mkdir -p "$previous/bin" "$previous/lib" "$previous/interop" "$install_dir/bin" "$install_dir/lib" "$install_dir/interop"
for part in bin/clorus lib/libclorus_runtime.a stdlib interop/clorus-interop; do
  if [[ -e "$install_dir/$part" ]]; then
    mv "$install_dir/$part" "$previous/$part"
  fi
  mv "$staging/$part" "$install_dir/$part"
done
rm -rf "$staging"
echo "Installed Clorus $("$install_dir/bin/clorus" version | awk '{print $2}') into $install_dir (the previous install is in $previous)"

# Check the installed toolchain on its own: no CLORUS_HOME pointing
# elsewhere, run from outside the repository.
check="$(mktemp -d)"
trap 'rm -rf "$check"' EXIT
(
  unset CLORUS_HOME CLORUS_STDLIB CLORUS_RUNTIME_LIB
  cd "$check"
  "$install_dir/bin/clorus" new hello > /dev/null
  cd hello
  cat > src/hello/core.clrs <<'EOF'
(ns hello.core
  (:require [clojure.string :as str]))

(defn -main [& args]
  (println (str/join " " (map inc [1 2 3])) (count args)))
EOF
  jit="$("$install_dir/bin/clorus" run -q 2>&1 || true)"
  if [[ "$jit" != "2 3 4 0" ]]; then
    echo "error: the installed clorus did not run a program: $jit" >&2
    exit 1
  fi
  "$install_dir/bin/clorus" build > build.log 2>&1 || { cat build.log >&2; echo "error: the installed clorus did not build a program" >&2; exit 1; }
  aot="$(./target/hello a b)"
  if [[ "$aot" != "2 3 4 2" ]]; then
    echo "error: a program built by the installed clorus printed: $aot" >&2
    exit 1
  fi
)
echo "Checked: the installed clorus runs a program and builds one ahead of time."

case ":$PATH:" in
  *":$install_dir/bin:"*) ;;
  *)
    echo
    echo "Add Clorus to your PATH in ~/.zshrc or ~/.bashrc:"
    echo "    export PATH=\"$install_dir/bin:\$PATH\""
    ;;
esac
if [[ -n "${CLORUS_HOME:-}" && "$CLORUS_HOME" != "$install_dir" ]]; then
  echo
  echo "warning: CLORUS_HOME is $CLORUS_HOME; the installed clorus does not need it, and"
  echo "         it adds that directory's lib/ and stdlib/ to what clorus searches."
fi
