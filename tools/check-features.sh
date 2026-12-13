#!/usr/bin/env bash
# Shared by CI and tools/check.sh. Checking all targets catches integration
# tests without a feature guard as well as missing dependencies in the CLI.
set -euo pipefail
cd "$(dirname "$0")/.."

# Only the CLI uses icestorm's archive decoder. Check that pair without
# apicula, which also enables the same compression dependency.
features=(
    "" verilog vhdl sim synth formal fpga asic timing ip lsp cache viewer
    ffi wasm cli program apicula icestorm cli,icestorm
)
for feature in "${features[@]}"; do
    if [[ -n "${GITHUB_ACTIONS:-}" ]]; then
        echo "::group::features=${feature:-none}"
    else
        echo "  features=${feature:-none}"
    fi
    flags=(--no-default-features)
    if [[ -n "$feature" ]]; then
        flags+=(--features "$feature")
    fi
    cargo clippy "${flags[@]}" --all-targets -- -D warnings
    if [[ -n "${GITHUB_ACTIONS:-}" ]]; then
        echo "::endgroup::"
    fi
done
