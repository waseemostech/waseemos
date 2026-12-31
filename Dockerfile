# syntax=docker/dockerfile:1
FROM rust:1.99.1-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c AS build
ENV RUSTUP_TOOLCHAIN=1.99.1
RUN apt-get update \
    && apt-get install -y --no-install-recommends musl-tools \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add x86_64-unknown-linux-musl
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc \
    CC_x86_64_unknown_linux_musl=musl-gcc
ARG SOURCE_DATE_EPOCH=0
ENV SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH}
WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY LICENSE ./
COPY .cargo .cargo
COPY crates crates
COPY plugins plugins
COPY vendor vendor
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=static" cargo build --release --locked --target x86_64-unknown-linux-musl --package waseemos-cli --bin waseemos \
    && cp /build/target/x86_64-unknown-linux-musl/release/waseemos /usr/local/bin/waseemos
RUN readelf -l /usr/local/bin/waseemos > /tmp/waseemos-program-headers \
    && if grep -q 'Requesting program interpreter' /tmp/waseemos-program-headers; then cat /tmp/waseemos-program-headers; exit 1; fi \
    && readelf -d /usr/local/bin/waseemos > /tmp/waseemos-dynamic-section \
    && if grep -q 'NEEDED' /tmp/waseemos-dynamic-section; then cat /tmp/waseemos-dynamic-section; exit 1; fi \
    && rm /tmp/waseemos-program-headers /tmp/waseemos-dynamic-section

COPY configs/container.json configs/container.json

RUN install -D -m 0755 /usr/local/bin/waseemos /runtime/usr/local/bin/waseemos \
    && install -d -m 0700 /runtime/home/waseem/.waseemos \
    && install -m 0644 /build/configs/container.json /runtime/home/waseem/.waseemos/waseemos.json \
    && install -d -m 0750 /runtime/workspace \
    && chown -R 65532:65532 /runtime/home/waseem /runtime/workspace

FROM gcr.io/distroless/static-debian13:debug-nonroot@sha256:3e7f48d714a3298b4df1a69fbc8809dd6fadd16c306838862fffc2895b168158 AS runtime
COPY --from=build --chown=65532:65532 /runtime/usr/local/bin/waseemos /usr/local/bin/waseemos
COPY --from=build --chown=65532:65532 /runtime/home/waseem /home/waseem
COPY --from=build --chown=65532:65532 /runtime/workspace /workspace
ENV WASEEMOS_HOME=/home/waseem/.waseemos \
    WASEEMOS_LOG_FORMAT=json \
    RUST_LOG=info \
    RUST_BACKTRACE=1 \
    PATH=/busybox:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
USER 65532:65532
WORKDIR /workspace
EXPOSE 18789
STOPSIGNAL SIGINT
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD ["/usr/local/bin/waseemos", "healthcheck", "--port", "18789"]
ENTRYPOINT ["/usr/local/bin/waseemos"]
CMD ["gateway", "--bind", "0.0.0.0", "--port", "18789"]
