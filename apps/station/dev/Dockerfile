# Verso development environment: Rust and FFmpeg without a system-wide installation. Run it with apps/station/dev/run.sh
# The first stage is all that building the package takes: a release does not wait for the rest.
FROM rust:1.100-bookworm AS package
RUN apt-get update && apt-get install -y --no-install-recommends jq python3 && rm -rf /var/lib/apt/lists/*
WORKDIR /src

FROM package
RUN rustup component add rustfmt clippy \
 && apt-get update && apt-get install -y --no-install-recommends ffmpeg poppler-utils yt-dlp bubblewrap slirp4netns && rm -rf /var/lib/apt/lists/*
# checks the licenses of the dependencies against deny.toml: apps/station/dev/run.sh cargo deny --locked check
RUN set -e; case $(uname -m) in \
      x86_64) sum=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c ;; \
      aarch64) sum=7058ed596d0c395c793f8b9da2a5f9c1701bcf80988bead0e3774b30fc15b68d ;; esac; \
    name=cargo-deny-0.22.3-$(uname -m)-unknown-linux-musl; \
    curl -fsSL "https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.3/$name.tar.gz" -o /tmp/deny.tar.gz; \
    echo "$sum  /tmp/deny.tar.gz" | sha256sum -c --quiet; \
    tar -xzf /tmp/deny.tar.gz -C /usr/local/bin --strip-components 1 --no-same-owner "$name/cargo-deny"; rm /tmp/deny.tar.gz
