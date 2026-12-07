# Tools for the macOS bundle (thin, ad-hoc sign, zip) and for static checks of all packages.
#   docker build -t simplegit-packager:1 -f packaging/docker/packager.Dockerfile packaging/docker
# rcodesign (Apple Codesign, https://github.com/indygreg/apple-platform-rs) signs and verifies Mach-O code on Linux.
FROM debian:12
RUN apt-get update \
 && apt-get install -y --no-install-recommends zip unzip file llvm python3 ca-certificates curl tar gzip \
 && rm -rf /var/lib/apt/lists/*
ARG RCODESIGN_VERSION=0.29.0
ARG RCODESIGN_SHA256=dbe85cedd8ee4217b64e9a0e4c2aef92ab8bcaaa41f20bde99781ff02e600002
RUN set -eu; \
    name="apple-codesign-${RCODESIGN_VERSION}-x86_64-unknown-linux-musl"; \
    curl -fsSL -o /tmp/rcodesign.tar.gz \
      "https://github.com/indygreg/apple-platform-rs/releases/download/apple-codesign%2F${RCODESIGN_VERSION}/${name}.tar.gz"; \
    echo "${RCODESIGN_SHA256}  /tmp/rcodesign.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/rcodesign.tar.gz -C /tmp; \
    install -m 0755 "/tmp/${name}/rcodesign" /usr/local/bin/rcodesign; \
    rm -rf /tmp/rcodesign.tar.gz "/tmp/${name}"; \
    rcodesign --version; \
    for tool in lipo otool objdump; do \
      path=$(ls /usr/bin/llvm-${tool}* 2>/dev/null | head -n1); \
      [ -n "$path" ] && ln -sf "$path" "/usr/local/bin/llvm-${tool}" || true; \
    done; \
    llvm-lipo --version | head -n1
