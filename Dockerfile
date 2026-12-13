# Lifeline (Rust). Two stages: build a release binary, then run it on a slim Debian with only what it shells out to.

FROM rust:1.100-slim-trixie AS build
# aws-lc-sys (TLS crypto) builds C code: cmake and a C toolchain.
RUN apt-get update && apt-get install -y --no-install-recommends cmake build-essential pkg-config && rm -rf /var/lib/apt/lists/*
WORKDIR /src
# Dependencies first, against placeholder sources, so this layer stays cached until Cargo.toml/Cargo.lock change.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src/bin && echo "fn main() {}" > src/main.rs && echo "fn main() {}" > src/bin/parity.rs && touch src/lib.rs \
 && cargo build --release --locked --bin lifeline && rm -rf src
COPY src ./src
# Make sure cargo rebuilds the crate itself, not the cached placeholder.
RUN touch src/main.rs src/lib.rs && cargo build --release --locked --bin lifeline && cp target/release/lifeline /lifeline

FROM debian:trixie-slim
# ffmpeg turns spoken replies into Telegram voice notes (OGG/Opus).
# DejaVu gives the incident-log PDF Cyrillic, Greek, Arabic and more beyond the cards' Latin fonts.
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg fonts-dejavu-core ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=build /lifeline /usr/local/bin/lifeline
COPY web ./web
COPY assets ./assets
COPY docs ./docs
# glibc otherwise grows a malloc arena per thread; two is plenty for a 2-worker tokio runtime and keeps RSS down.
ENV MALLOC_ARENA_MAX=2
# Fixed malloc thresholds. By default glibc raises both after the first large free, and from then on keeps freed
# card pictures, PDFs and parsed API responses in the heap; fixed at 128 KiB, anything that size is mapped on its own
# and handed back to the system as soon as it's freed (measured: 18-30% lower RSS through and after a burst of messages or cards).
ENV MALLOC_MMAP_THRESHOLD_=131072 MALLOC_TRIM_THRESHOLD_=131072
EXPOSE 3000
CMD ["lifeline"]
