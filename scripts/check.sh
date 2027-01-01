#!/usr/bin/env bash
# 提交前的全部检查，任何一项失败即停止。
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/android-env.sh

cargo fmt --all --check
python3 scripts/check-dependencies.py
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --package app --target aarch64-linux-android -- -D warnings
cargo test --locked --workspace
