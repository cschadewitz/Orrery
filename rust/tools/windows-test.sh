#!/bin/sh
# `cargo test` for Windows on this machine, with Wine in Windows' place: windows-test.sh <cargo test arguments>
#
#   apt-get install -y --no-install-recommends wine64 gcc-mingw-w64-x86-64
#   rust/tools/windows-test.sh -p orrery-sys --lib windows::job
#
# Tests that start `node` need a folder with Node's own node.exe for Windows in ORRERY_WINDOWS_NODE, and those
# that start Claude Code the folder of its npm install for Windows in ORRERY_CLAUDE_SDK_NPM_PREFIX and the bundled
# claude-sdk-adapter.mjs in ORRERY_CLAUDE_SDK_ADAPTER: Node under Wine does not follow pnpm's links.
# Claude Code there also needs a Git for Windows on that path (`Z:` folders after a semicolon in ORRERY_WINDOWS_NODE),
# with a bin/bash.exe that stays in its folder when it gets `-l`; BusyBox's goes to its home.
# Wine is not Windows. What fails here may pass there, links and junctions above all, and what passes here
# is not proof. It does find what only runs on Windows and was never run.
set -eu
if [ "${1-}" = --run ]; then
  shift
  # Nothing of this shell's environment but what cargo tells a test: some of it stops Wine from starting.
  # Without UTF-8 Wine has no way to write most names of files.
  exec env -i PATH="$PATH" HOME="$HOME" WINEDEBUG=-all \
    LC_ALL=C.UTF-8 WINEPREFIX="$ORRERY_WINE" WINEPATH="Z:${ORRERY_WINDOWS_NODE:-/none}" \
    RUST_MIN_STACK="${RUST_MIN_STACK-}" \
    CARGO_PKG_NAME="$CARGO_PKG_NAME" CARGO_MANIFEST_DIR="Z:$CARGO_MANIFEST_DIR" \
    ${ORRERY_CLAUDE_SDK_NPM_PREFIX:+"ORRERY_CLAUDE_SDK_NPM_PREFIX=Z:$ORRERY_CLAUDE_SDK_NPM_PREFIX"} \
    ${ORRERY_CLAUDE_SDK_ADAPTER:+"ORRERY_CLAUDE_SDK_ADAPTER=Z:$ORRERY_CLAUDE_SDK_ADAPTER"} \
    "$(command -v wine64 || echo /usr/lib/wine/wine64)" "$@"
fi
here=$(cd "$(dirname "$0")" && pwd)
rustup target add x86_64-pc-windows-gnu >/dev/null 2>&1 || true
cd "$here/.."
mkdir -p target
x86_64-w64-mingw32-gcc -O1 -fno-tree-loop-distribute-patterns -c tools/wine-shim.c -o target/wine-shim.o
# Before the rest, so that the linker takes these and not what is imported.
link=$PWD/target/wine-link
printf '#!/bin/sh\nexec x86_64-w64-mingw32-gcc -s "%s" "$@"\n' "$PWD/target/wine-shim.o" >"$link"
chmod +x "$link"
# A folder of its own: check-target.sh leaves empty objects in the other in place of what C compilers make.
exec env ORRERY_WINE="$PWD/target/wine" CARGO_TARGET_DIR="${CARGO_TARGET_DIR-target/windows}" \
  CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$link" \
  CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER="$here/windows-test.sh --run" \
  cargo test --target x86_64-pc-windows-gnu "$@"
