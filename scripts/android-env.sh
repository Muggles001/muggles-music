# 供其他脚本引入：为 Rust 和 C 代码设置 NDK 编译器。
# NDK 版本与旧版工程无关，升级时只改这里。
ndk_version=28.2.13676358
min_sdk=26

sdk="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
tools=$(echo "$sdk/ndk/$ndk_version/toolchains/llvm/prebuilt/"*/bin)
if [ ! -d "$tools" ]; then
    echo "没有找到 NDK $ndk_version，请先安装，或设置 ANDROID_HOME。" >&2
    exit 1
fi

set_target() { # Rust 目标名 clang 目标名
    local name=${1//-/_}
    local upper
    upper=$(echo "$name" | tr '[:lower:]' '[:upper:]')
    export "CARGO_TARGET_${upper}_LINKER=$tools/$2$min_sdk-clang"
    export "CC_$name=$tools/$2$min_sdk-clang"
    export "AR_$name=$tools/llvm-ar"
    export "BINDGEN_EXTRA_CLANG_ARGS_$name=--sysroot=$tools/../sysroot --target=$2$min_sdk"
}
# 脚本引擎在编译时生成安卓绑定，需要 NDK 自带的 libclang
export LIBCLANG_PATH="$tools/../lib"
set_target aarch64-linux-android aarch64-linux-android
set_target armv7-linux-androideabi armv7a-linux-androideabi
set_target x86_64-linux-android x86_64-linux-android

export PATH="$HOME/.cargo/bin:$PATH"
