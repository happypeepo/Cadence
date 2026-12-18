# x86-64 Ubuntu desktop (X11) without a monitor, for trying Cadence on Linux from any computer.
#   docker build --platform linux/amd64 -t cadence-linux-test tools/linux-test
#   docker run --rm -it --init --platform linux/amd64 -v "$PWD":/src:ro -v cadence-linux-target:/target \
#     -v cadence-linux-cargo:/home/tester/.cargo/registry cadence-linux-test bash
# Inside: `cargo test --locked -p cadence-desktop --lib`, or start an app and use xdotool, `shot` and `say`.
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential ca-certificates clang cmake curl git pkg-config python3 \
    libxdo-dev libasound2-dev libx11-dev libxkbcommon-dev libssl-dev \
    xvfb openbox xdotool xclip imagemagick fonts-dejavu-core x11-utils libgl1-mesa-dri \
    dbus dbus-x11 libglib2.0-bin at-spi2-core python3-gi gir1.2-gtk-3.0 gir1.2-atspi-2.0 mousepad \
    pulseaudio pulseaudio-utils libasound2-plugins \
  && rm -rf /var/lib/apt/lists/* \
  && useradd -m tester && mkdir /target && chown tester /target
# Cadence loads these at start, so a missing one is a crash and not an install error.
RUN apt-get update && apt-get install -y --no-install-recommends libxkbcommon-x11-0 libxcursor1 libxi6 libxrandr2 \
  && rm -rf /var/lib/apt/lists/*
COPY session.sh /usr/local/bin/session
RUN printf '#!/bin/sh\nexec import -window root "${1:-/tmp/shot.png}"\n' > /usr/local/bin/shot \
  && printf '#!/bin/sh\nexec paplay --device=mic "$1"\n' > /usr/local/bin/say \
  && chmod +x /usr/local/bin/session /usr/local/bin/shot /usr/local/bin/say
USER tester
ENV CARGO_TARGET_DIR=/target DISPLAY=:99 PATH=/home/tester/.cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.95.0 \
  && mkdir -p /home/tester/.cargo/registry
WORKDIR /src
ENTRYPOINT ["session"]
