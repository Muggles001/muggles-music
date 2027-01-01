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
    export "CXX_$name=$tools/$2$min_sdk-clang++"
    export "AR_$name=$tools/llvm-ar"
    export "BINDGEN_EXTRA_CLANG_ARGS_$name=--sysroot=$tools/../sysroot --target=$2$min_sdk"
}
# 脚本引擎在编译时生成安卓绑定，需要 NDK 自带的 libclang
export LIBCLANG_PATH="$tools/../lib"
set_target aarch64-linux-android aarch64-linux-android
set_target armv7-linux-androideabi armv7a-linux-androideabi
set_target x86_64-linux-android x86_64-linux-android

# 界面库用 Skia 绘制。官方没有提供安卓的预编译版本，需要 ninja 从源码编译
ninja=${SKIA_NINJA_COMMAND:-$(command -v ninja || ls "$sdk"/cmake/*/bin/ninja 2>/dev/null | tail -1)}
if [ -z "$ninja" ]; then
    echo "没有找到 ninja，请安装 ninja 或 SDK 中的 CMake，也可以设置 SKIA_NINJA_COMMAND。" >&2
    exit 1
fi
export SKIA_NINJA_COMMAND=$ninja FORCE_SKIA_BUILD=1
export ANDROID_NDK="$sdk/ndk/$ndk_version" ANDROID_JAR="$sdk/platforms/android-36/android.jar"
export ANDROID_NDK_HOME=$ANDROID_NDK ANDROID_NDK_ROOT=$ANDROID_NDK

export PATH="$HOME/.cargo/bin:$PATH"
