#!/bin/sh
# Builds the Rust edition's Linux executable inside a Debian 12 container, so that it links glibc 2.36 and runs on
# every distribution of the supported range (a build on the CI runner's Ubuntu 24.04 would need glibc 2.39).
# CI runs it from .github/workflows/rust-packages.yml:
#   docker run --rm -v "$PWD:/src" -v "$HOME/.cargo-debian:/root/.cargo" -w /src -e SGD_COMMIT=<commit> debian:12 \
#       sh packaging/rust/linux-build.sh
# It writes target/dist/simple-git-desktop in the mounted checkout; packaging/build.ps1 -Edition rust -Binary packs it.
# The build dependencies are GPUI's own list (.github/actions/linux-deps in zed-industries/gpui).
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  build-essential ca-certificates curl git libfontconfig-dev libwayland-dev libx11-xcb-dev libxcb-randr0-dev \
  libxcb-xfixes0-dev libxkbcommon-dev libxkbcommon-x11-dev libssl-dev pkg-config >/dev/null
if ! command -v rustup >/dev/null 2>&1; then
  [ -x /root/.cargo/bin/rustup ] || curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none >/dev/null
fi
export PATH="/root/.cargo/bin:$PATH"
# rust-toolchain.toml in the checkout names the toolchain; rustup installs it on the first cargo call.
rustup show active-toolchain >/dev/null 2>&1 || rustup toolchain install >/dev/null
rustc --version
ldd --version | head -n 1
# Paths in the executable (panic messages) must not name the build machine.
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=/src=/_$(printf '\037')--remap-path-prefix=/root/.cargo=/cargo"
export CARGO_ENCODED_RUSTFLAGS
# The same for the C code of the -sys crates (libgit2, tree-sitter), which the cc crate compiles with CFLAGS.
export CFLAGS="-ffile-prefix-map=/src=/_ -ffile-prefix-map=/root/.cargo=/cargo"
# The shipped build has no test code (sgd_core's pattern-probe feature is for tests only).
bash tools/nogit/check-test-features-off.sh
cargo build --profile dist --locked -p sgd_app
ls -l target/dist/simple-git-desktop
