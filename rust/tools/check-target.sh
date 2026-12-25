#!/bin/sh
# `cargo check` for another system, without its C compiler: check-target.sh <target> <cargo check arguments>
#
#   rust/tools/check-target.sh x86_64-pc-windows-gnu -p orrery-fetch
#   rust/tools/check-target.sh aarch64-apple-darwin -p orrery-fetch
#
# Some crates (ring, SQLite) compile C in their build script. `cargo check` never links, so an
# empty object file stands in for each of theirs. For type checking only: never build with this.
# With CARGO_CHECK=clippy it runs Clippy.
set -eu
target=$1
shift
if [ "$target" = --cc ]; then
  # cc-rs preprocesses a file of its own to learn which compiler it has.
  case " $* " in *" -E "*) exec cc "$@" ;; esac
  while [ $# -gt 0 ]; do
    if [ "$1" = -o ]; then
      : >"$2"
      exit
    fi
    shift
  done
  exit
fi
here=$(cd "$(dirname "$0")" && pwd)
stub=$here/../target/check-cc
mkdir -p "$stub"
printf '#!/bin/sh\nexec "%s/check-target.sh" --cc "$@"\n' "$here" >"$stub/cc"
chmod +x "$stub/cc"
name=$(printf %s "$target" | tr - _)
rustup target add "$target" >/dev/null 2>&1 || true
cd "$here/.."
exec env "CC_$name=$stub/cc" "CXX_$name=$stub/cc" "AR_$name=ar" cargo "${CARGO_CHECK:-check}" --target "$target" "$@"
