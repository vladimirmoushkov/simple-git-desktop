# Runs the self-contained linux-x64 prototype under Xvfb for the in-app bench scenarios.
# Build context: the linux-x64 publish folder (artifacts/prototype/linux-x64).
#   docker build -t gwc-proto-linux -f src/GitWorktreeClient.Desktop/Bench/linux/Dockerfile artifacts/prototype/linux-x64
FROM mcr.microsoft.com/dotnet/runtime-deps:10.0
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      xvfb xauth libx11-6 libxtst6 libxi6 libxrandr2 libxcursor1 libice6 libsm6 libfontconfig1 libgl1 libegl1 \
      git ca-certificates procps \
 && rm -rf /var/lib/apt/lists/*
COPY . /app/
COPY run-xvfb.sh /usr/local/bin/run-xvfb.sh
RUN chmod +x /app/GitWorktreeClient.Desktop /usr/local/bin/run-xvfb.sh \
 && git config --system safe.directory '*'
ENTRYPOINT ["/usr/local/bin/run-xvfb.sh"]
