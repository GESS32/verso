# Where dev/check.sh opens the window: Ubuntu 26.04, a GNOME compositor without a screen, and what the package depends on
FROM ubuntu:26.04
RUN apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \
    python3 python3-gi gir1.2-gtk-4.0 gir1.2-adw-1 gir1.2-graphene-1.0 mutter dbus fonts-noto-core fonts-noto-cjk adwaita-icon-theme \
    librsvg2-common ffmpeg git gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-libav \
    && rm -rf /var/lib/apt/lists/*
