# QA image for the Linux package (Ubuntu 24.04). Runtime packages exactly as in packaging/linux/runtime-packages.txt,
# plus test-only tools: Xvfb, openbox (a real window manager), weston + Xwayland, xdotool, ImageMagick (import),
# xclip, x11-utils (xprop, xwininfo), desktop-file-utils, openssh server/client, Python 3 (simulated HTTP server),
# dbus + at-spi2 + pyatspi (accessibility tree), PowerShell (the self-check fixture script).
# No CJK or emoji fonts here: the "fonts" stage adds them, so both cases can be tested.
FROM ubuntu:24.04 AS base
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
      git libicu74 libssl3t64 libfontconfig1 libx11-6 libice6 libsm6 libxext6 libxi6 libxrandr2 libxcursor1 \
    && apt-get install -y -qq --no-install-recommends \
      xvfb xauth openbox xdotool imagemagick xclip x11-utils x11-xserver-utils procps file libxtst6 desktop-file-utils \
      weston xwayland ca-certificates openssh-server openssh-client python3 dbus dbus-x11 at-spi2-core \
      python3-pyatspi gir1.2-atspi-2.0 python3-gi sudo less jq \
    && rm -rf /var/lib/apt/lists/*
COPY powershell-7.7.0-linux-x64.tar.gz /tmp/pwsh.tgz
RUN mkdir -p /opt/pwsh && tar -xzf /tmp/pwsh.tgz -C /opt/pwsh && chmod 0755 /opt/pwsh/pwsh \
    && ln -sf /opt/pwsh/pwsh /usr/local/bin/pwsh && rm /tmp/pwsh.tgz
RUN useradd -m -s /bin/bash qa && echo 'qa ALL=(ALL) NOPASSWD:ALL' >/etc/sudoers.d/qa

FROM base AS fonts
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
      fonts-noto-cjk fonts-noto-color-emoji fonts-dejavu-core xterm xdg-utils pcmanfm \
    && rm -rf /var/lib/apt/lists/*
