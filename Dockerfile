# syntax=docker/dockerfile:1.7
#
# Static musl builds for broadband CPE architectures, cross-compiled on the
# build host with cargo-zigbuild and packaged into a scratch image:
#
#   docker buildx build --platform linux/arm64,linux/arm/v7,linux/amd64,linux/mips,linux/mipsle -t dot1os-ui .
#   docker build --platform linux/amd64 -t dot1os-ui:local .
FROM --platform=$BUILDPLATFORM rust:1.94-slim-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git python3-pip xz-utils \
    && pip3 install --break-system-packages --no-cache-dir ziglang==0.13.0 \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY rust-toolchain.toml ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install --locked cargo-zigbuild@0.19.8 \
    && rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf

ARG TARGETARCH
ARG TARGETVARIANT
ARG MIPS_NIGHTLY=nightly-2026-10-15
COPY Cargo.toml Cargo.lock build.rs ./
COPY src src
COPY web web
COPY third_party third_party

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    set -e; \
    case "${TARGETARCH}${TARGETVARIANT}" in \
      amd64) \
        t=x86_64-unknown-linux-musl; \
        cargo zigbuild --locked --release --target "$t"; \
        cp "target/$t/release/dot1os-ui" /dot1os-ui ;; \
      arm64) \
        t=aarch64-unknown-linux-musl; \
        cargo zigbuild --locked --release --target "$t"; \
        cp "target/$t/release/dot1os-ui" /dot1os-ui ;; \
      armv7) \
        t=armv7-unknown-linux-musleabihf; \
        cargo zigbuild --locked --release --target "$t"; \
        cp "target/$t/release/dot1os-ui" /dot1os-ui ;; \
      mips) \
        rustup toolchain install "$MIPS_NIGHTLY" --profile minimal --component rust-src; \
        printf '#!/bin/sh\nexec python3 -m ziglang cc -target mips-linux-musl -msoft-float "$@"\n' >/usr/local/bin/zcc-mips; \
        chmod +x /usr/local/bin/zcc-mips; \
        CARGO_TARGET_MIPS_UNKNOWN_LINUX_MUSL_LINKER=zcc-mips \
        CARGO_TARGET_MIPS_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static -C link-self-contained=no" \
        cargo "+$MIPS_NIGHTLY" build --locked --release --target mips-unknown-linux-musl -Zbuild-std=std,panic_abort; \
        cp target/mips-unknown-linux-musl/release/dot1os-ui /dot1os-ui ;; \
      mipsle) \
        rustup toolchain install "$MIPS_NIGHTLY" --profile minimal --component rust-src; \
        printf '#!/bin/sh\nexec python3 -m ziglang cc -target mipsel-linux-musl -msoft-float "$@"\n' >/usr/local/bin/zcc-mipsle; \
        chmod +x /usr/local/bin/zcc-mipsle; \
        CARGO_TARGET_MIPSEL_UNKNOWN_LINUX_MUSL_LINKER=zcc-mipsle \
        CARGO_TARGET_MIPSEL_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static -C link-self-contained=no" \
        cargo "+$MIPS_NIGHTLY" build --locked --release --target mipsel-unknown-linux-musl -Zbuild-std=std,panic_abort; \
        cp target/mipsel-unknown-linux-musl/release/dot1os-ui /dot1os-ui ;; \
      *) echo "unsupported platform: ${TARGETARCH}${TARGETVARIANT}" >&2; exit 1 ;; \
    esac

FROM scratch AS binary
COPY --from=build /dot1os-ui /dot1os-ui

FROM scratch
COPY --from=build /dot1os-ui /usr/bin/dot1os-ui
ENTRYPOINT ["/usr/bin/dot1os-ui"]
