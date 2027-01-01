#!/usr/bin/env bash
# 编译各架构的动态库并放入 Gradle 的输出目录。用法：build-android-lib.sh <debug|release> <输出目录> <ABI>...
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/android-env.sh

profile=$1
output=$2
shift 2

for abi in "$@"; do
    case $abi in
        arm64-v8a) target=aarch64-linux-android ;;
        armeabi-v7a) target=armv7-linux-androideabi ;;
        x86_64) target=x86_64-linux-android ;;
        *) echo "不支持的架构：$abi" >&2; exit 1 ;;
    esac
    if [ "$profile" = release ]; then
        cargo build --locked --package app --target "$target" --release
    else
        cargo build --locked --package app --target "$target"
    fi
    mkdir -p "$output/$abi"
    cp "target/$target/$profile/libmuggles.so" "$output/$abi/"
done
