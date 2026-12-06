# QA image for the repeated self-check on Debian 12: runtime packages from packaging/linux/runtime-packages.txt,
# plus PowerShell (the self-check fixture script) and procps. No display server: --selfcheck is headless.
FROM debian:12
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
      git libicu72 libssl3 libfontconfig1 libx11-6 libice6 libsm6 libxext6 libxi6 libxrandr2 libxcursor1 procps ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY powershell-7.7.0-linux-x64.tar.gz /tmp/pwsh.tgz
RUN mkdir -p /opt/pwsh && tar -xzf /tmp/pwsh.tgz -C /opt/pwsh && chmod 0755 /opt/pwsh/pwsh \
    && ln -sf /opt/pwsh/pwsh /usr/local/bin/pwsh && rm /tmp/pwsh.tgz
