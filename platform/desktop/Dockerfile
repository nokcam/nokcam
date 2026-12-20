# Headless nokcam server node: builds the core and runs in minimal Debian (spec, section 4.4).
FROM rust:1-slim-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY core ./core
COPY platform/desktop ./platform/desktop
# Lower memory footprint for source builds on small VPS hosts (CI overrides JOBS=4).
ARG CARGO_BUILD_JOBS=4
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS} \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=4 \
    CARGO_PROFILE_RELEASE_LTO=false
RUN cargo build --release -p nokcam-desktop

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /srv/nokcam
COPY --from=builder /app/target/release/nokcam-desktop /usr/local/bin/nokcam-server
COPY ui ./ui
EXPOSE 8080 47833
VOLUME ["/var/lib/nokcam"]
ENTRYPOINT ["nokcam-server", "--port", "8080", "--data-dir", "/var/lib/nokcam", "--ui-dir", "/srv/nokcam/ui"]
