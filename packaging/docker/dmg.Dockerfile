# Tools for the macOS disk image (packaging/installers/macos.ps1): writes a compressed UDIF image (UDZO) on Linux
# without mounting anything, and reads it back with tools that did not write it.
#   docker build -t simplegit-dmg:1 -f packaging/docker/dmg.Dockerfile packaging/docker
#
# Writers
#   mkfs.hfsplus  hfsprogs (Ubuntu), the Linux port of Apple's newfs_hfs: the empty HFS+ volume.
#   hfsplus, dmg  Mozilla's libdmg-hfsplus (https://github.com/mozilla/libdmg-hfsplus), the tools Firefox's
#                 Linux-built DMGs come from: fill the volume file by file, then compress it into UDIF.
#   faketime      libfaketime: freezes the clock at the commit time while the volume is written.
#   ds_store      the .DS_Store writer of dmgbuild (https://github.com/dmgbuild/ds_store), pure Python.
# Readers (checks only)
#   7-Zip, dmg2img, fsck.hfsplus (hfsprogs), packaging/macos/read-dmg.py, rcodesign (same pin as packager.Dockerfile).
#
# Sources are pinned: the base image by digest, libdmg-hfsplus by commit and the SHA-256 of its GitHub archive, the
# Python wheels and rcodesign by SHA-256. If GitHub ever serves a different archive for the commit, the build stops.
ARG BASE=ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391

FROM ${BASE} AS libdmg
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl g++ make cmake \
      zlib1g-dev libbz2-dev liblzma-dev liblzfse-dev \
 && rm -rf /var/lib/apt/lists/*
# The revision Firefox's build fetches (taskcluster/kinds/fetch/toolchains.yml, "libdmg-hfsplus"), 2026-10-14; the
# default branch is only ahead of it by a CI workflow change.
ARG LIBDMG_COMMIT=e18579b391950589b9ed16ee630c54ce4319bb29
ARG LIBDMG_SHA256=f86ff29e206b1ebe68cd30bb88c2e32aeabd28eb2c0cd18aa09045c5ae3d879c
RUN set -eu; \
    curl -fsSL -o /tmp/libdmg.tar.gz "https://github.com/mozilla/libdmg-hfsplus/archive/${LIBDMG_COMMIT}.tar.gz"; \
    echo "${LIBDMG_SHA256}  /tmp/libdmg.tar.gz" | sha256sum -c -; \
    mkdir /src; tar -xzf /tmp/libdmg.tar.gz -C /src --strip-components=1; \
    cmake -S /src -B /build -DCMAKE_BUILD_TYPE=Release >/dev/null; \
    make -C /build -j"$(nproc)" dmg-bin hfsplus >/dev/null; \
    install -m 0755 /build/dmg/dmg /build/hfs/hfsplus /usr/local/bin/; \
    printf '%s\n' "${LIBDMG_COMMIT}" >/usr/local/share/libdmg-hfsplus.commit

FROM ${BASE}
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl unzip file python3 \
      hfsprogs faketime libfaketime 7zip dmg2img zlib1g libbz2-1.0 liblzma5 liblzfse1 \
 && rm -rf /var/lib/apt/lists/*
COPY --from=libdmg /usr/local/bin/dmg /usr/local/bin/hfsplus /usr/local/bin/
COPY --from=libdmg /usr/local/share/libdmg-hfsplus.commit /usr/local/share/
# ds_store 1.3.4 and its dependency mac_alias 2.2.4 (pure-Python wheels, unpacked; no pip).
ARG DS_STORE_URL=https://files.pythonhosted.org/packages/48/9d/ced6d5b2d74d6b30e8afbb384fe7425e521ce963053a72984865aa6a326c/ds_store-1.3.4-py3-none-any.whl
ARG DS_STORE_SHA256=6d8ae662921846c96b03c244a92aab19a5b4fb3d9cada118fc83cace9250f049
ARG MAC_ALIAS_URL=https://files.pythonhosted.org/packages/ef/5f/27dfff0e5ae012b4ddcf9db0357f64d51213b881dcef7d9acdedbf5ba42b/mac_alias-2.2.4-py3-none-any.whl
ARG MAC_ALIAS_SHA256=c20f95f75d7f966dd8ea2f84c317d4ff4abee0db9cc8a13b454891c15aa04226
RUN set -eu; \
    mkdir -p /opt/python; \
    for pair in "${DS_STORE_URL} ${DS_STORE_SHA256}" "${MAC_ALIAS_URL} ${MAC_ALIAS_SHA256}"; do \
      url=${pair% *}; sha=${pair#* }; \
      curl -fsSL -o /tmp/wheel.zip "${url}"; \
      echo "${sha}  /tmp/wheel.zip" | sha256sum -c -; \
      unzip -q -o /tmp/wheel.zip -d /opt/python; rm /tmp/wheel.zip; \
    done; \
    PYTHONPATH=/opt/python python3 -c 'import ds_store, mac_alias'
ENV PYTHONPATH=/opt/python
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
    for tool in mkfs.hfsplus fsck.hfsplus hfsplus dmg faketime 7z dmg2img unzip python3; do command -v "$tool"; done
