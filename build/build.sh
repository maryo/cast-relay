#!/bin/sh
# Build Cast Relay in Docker. Usage: build/build.sh [windows|linux|test] [extra cargo args]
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
    linux)   run cargo build --release "$@"
             echo "target/docker/release/cast-relay" ;;
    test)    run cargo test "$@" ;;
    *) echo "unknown target: $target" >&2; exit 2 ;;
esac
