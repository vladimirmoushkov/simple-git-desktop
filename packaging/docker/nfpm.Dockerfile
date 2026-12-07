# Builds and inspects the Linux installer packages (.deb, .rpm, Arch .pkg.tar.zst) with nFPM.
#   docker build -t simplegit-nfpm:1 -f packaging/docker/nfpm.Dockerfile packaging/docker
# Used by packaging/installers/linux.ps1 (which builds the image on first use). nFPM (https://nfpm.goreleaser.com)
# writes all three formats from one configuration; dpkg-deb, rpm/rpm2cpio/cpio and tar+zstd only read the packages
# back to check and list what they contain.
FROM debian:12
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl tar gzip zstd xz-utils cpio rpm2cpio rpm file binutils \
 && rm -rf /var/lib/apt/lists/*
ARG NFPM_VERSION=2.49.0
# From the release's checksums.txt (https://github.com/goreleaser/nfpm/releases/download/v2.49.0/checksums.txt).
ARG NFPM_SHA256=2afaa5ffb5e3493402e31e7c67a5a1fb42133e3f66fc315ca0051934125561c7
RUN set -eu; \
    name="nfpm_${NFPM_VERSION}_Linux_x86_64.tar.gz"; \
    curl -fsSL -o "/tmp/${name}" "https://github.com/goreleaser/nfpm/releases/download/v${NFPM_VERSION}/${name}"; \
    echo "${NFPM_SHA256}  /tmp/${name}" | sha256sum -c -; \
    mkdir /tmp/nfpm; tar -xzf "/tmp/${name}" -C /tmp/nfpm; \
    install -m 0755 /tmp/nfpm/nfpm /usr/local/bin/nfpm; \
    rm -rf /tmp/nfpm "/tmp/${name}"; \
    nfpm --version
