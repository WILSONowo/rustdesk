# Disposable Linux test desktops and private NAT namespaces only.
# docker build -t rustdeskrev/qa:local - < tools/multipath/qa.Dockerfile
FROM rust:1-bookworm@sha256:9181b56c2a21ab1d5e73cffe04fc762426d30aa7fac3c91141dd033f49a7fc8b
RUN sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources \
    && apt-get -o Acquire::Retries=4 update \
    && DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=5 install -y --no-install-recommends xvfb xauth dbus-x11 xdotool x11-utils x11-apps xterm \
        fluxbox imagemagick libgtk-3-0 libgl1-mesa-dri libegl1 libgl1 libxdo3 libxfixes3 libxrandr2 libxinerama1 libxcb-randr0 libxcb-shm0 libxcb-xfixes0 libxcb-shape0 libxkbcommon0 libxkbcommon-x11-0 libasound2 libpulse0 \
        pulseaudio libpam0g libva2 libvdpau1 libsecret-1-0 libayatana-appindicator3-1 libgstreamer1.0-0 libgstreamer-plugins-base1.0-0 libyuv0 libgbm1 libdrm2 libusb-1.0-0 \
        libxtst6 libnotify4 libfuse2 libxss1 libnss3 libssl3 fonts-dejavu-core fonts-noto-cjk xclip procps iproute2 python3 python3-pil ca-certificates libcap2-bin iptables \
    && useradd --create-home --uid 1200 qa
USER qa
WORKDIR /home/qa
