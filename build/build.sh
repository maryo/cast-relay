#!/bin/sh
# Build Cast Relay in Docker. Usage: build/build.sh [windows|linux|android|apk|test] [extra cargo args]
set -eu
cd "$(dirname "$0")/.."
target="${1:-windows}"; [ $# -gt 0 ] && shift
docker build -q -t cast-relay-build build >/dev/null
run() {
    docker run --rm -v "$PWD:/work" \
        -v cast-relay-cargo:/usr/local/cargo/registry \
        -v episodist-xwin:/root/.cache/cargo-xwin \
        -e CARGO_TARGET_DIR=/work/target/docker \
        cast-relay-build "$@"
}
case "$target" in
    # WinSW (the service wrapper; .NET Framework 4.6.2, in Windows 10 and 11)
    # goes inside the program: pinned, checked, kept in build/.winsw
    windows) winsw=build/.winsw/WinSW-2.14.2.NET462.exe
             if [ ! -f "$winsw" ]; then
                 mkdir -p build/.winsw
                 curl -fsSL -o "$winsw.tmp" https://github.com/winsw/winsw/releases/download/v2.14.2/WinSW.NET462.exe
                 mv "$winsw.tmp" "$winsw"
             fi
             echo "362b15af2f8914e56f79b47f464b3ed3b51e11c7aba13a3d33cb536e7e0cdb69  $winsw" | sha256sum -c --quiet
             run env CAST_RELAY_WINSW="/work/$winsw" cargo xwin build --release --target x86_64-pc-windows-msvc "$@"
             echo "target/docker/x86_64-pc-windows-msvc/release/cast-relay.exe" ;;
    # Android (arm64, API 26+): the NDK (r29, Google's) downloaded once into
    # a cache volume
    android) ndk=/ndk/android-ndk-r29
             docker run --rm -v cast-relay-ndk:/ndk cast-relay-build sh -c "[ -d $ndk ] || (curl -fsSL -o /ndk/ndk.zip https://dl.google.com/android/repository/android-ndk-r29-linux.zip && unzip -q /ndk/ndk.zip -d /ndk && rm /ndk/ndk.zip)"
             bin=$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin
             docker run --rm -v "$PWD:/work" \
                 -v cast-relay-cargo:/usr/local/cargo/registry \
                 -v cast-relay-ndk:/ndk \
                 -e CARGO_TARGET_DIR=/work/target/docker \
                 -e CC_aarch64_linux_android=$bin/aarch64-linux-android26-clang \
                 -e AR_aarch64_linux_android=$bin/llvm-ar \
                 -e CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$bin/aarch64-linux-android26-clang \
                 cast-relay-build cargo build --release --target aarch64-linux-android "$@"
             echo "target/docker/aarch64-linux-android/release/cast-relay" ;;
    # the Android app (Kotlin, Compose; build/android's image): the core
    # built for Android goes in as its native library, run as a program
    apk)     "$0" android
             mkdir -p android/app/src/main/jniLibs/arm64-v8a
             cp target/docker/aarch64-linux-android/release/cast-relay android/app/src/main/jniLibs/arm64-v8a/libcastrelay.so
             docker build -q -t cast-relay-android build/android >/dev/null
             docker run --rm -v "$PWD/android:/work" -v cast-relay-gradle:/root/.gradle -v cast-relay-android-key:/root/.android \
                 cast-relay-android gradle --no-daemon -q assembleRelease assembleDebug "$@"
             # (the debug one, signed alike, for adb: its files readable)
             echo "android/app/build/outputs/apk/release/app-release.apk android/app/build/outputs/apk/debug/app-debug.apk" ;;
    linux)   run cargo build --release "$@"
             echo "target/docker/release/cast-relay" ;;
    test)    run cargo test "$@" ;;
    *) echo "unknown target: $target" >&2; exit 2 ;;
esac
