# Build image for Cast Relay: Linux host, Windows (MSVC) target via cargo-xwin,
# Android (arm64) with Google's NDK, downloaded at build time into a cache volume.
# The MSVC CRT and Windows SDK are downloaded by cargo-xwin at build time into a cache
# volume; they are not part of this image (Microsoft's license does not allow redistributing them).
FROM rust:1-bookworm

RUN apt-get update \
 && apt-get install -y --no-install-recommends clang lld llvm unzip \
 && rm -rf /var/lib/apt/lists/*

RUN rustup target add x86_64-pc-windows-msvc aarch64-linux-android \
 && cargo install --locked cargo-xwin

ENV XWIN_ACCEPT_LICENSE=1
WORKDIR /work
