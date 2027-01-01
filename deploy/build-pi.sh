#!/usr/bin/env bash
# Cross-compiles for a 64-bit Raspberry Pi. Needs Rust and zig. Runs in Git Bash.
# zig compiles the few C files, and Rust's own linker does the rest.
set -euo pipefail
cd "$(dirname "$0")/.."

target=aarch64-unknown-linux-musl
tools=target/zig-tools
mkdir -p "$tools"
if [[ ${OS:-} == Windows_NT ]]; then
    tools=$(cygpath -m "$PWD/$tools")
    cc=$tools/cc.cmd ar=$tools/ar.cmd
    printf '@zig cc -target aarch64-linux-musl %%*\r\n' >"$cc"
    printf '@zig ar %%*\r\n' >"$ar"
else
    cc=$PWD/$tools/cc ar=$PWD/$tools/ar
    printf '#!/bin/sh\nexec zig cc -target aarch64-linux-musl "$@"\n' >"$cc"
    printf '#!/bin/sh\nexec zig ar "$@"\n' >"$ar"
    chmod +x "$cc" "$ar"
fi

export CRATE_CC_NO_DEFAULTS=1
export CC_aarch64_unknown_linux_musl=$cc AR_aarch64_unknown_linux_musl=$ar
export CFLAGS_aarch64_unknown_linux_musl="-O2 -ffunction-sections -fdata-sections"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld

rustup target add "$target"
cargo build --release --target "$target"
echo "Built target/$target/release/relay-control"
