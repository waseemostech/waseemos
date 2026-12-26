# syntax=docker/dockerfile:1
FROM rust:1.99.1-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c AS build
ENV RUSTUP_TOOLCHAIN=1.99.1
ARG SOURCE_DATE_EPOCH=0
ENV SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH}
WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo .cargo
COPY crates crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    cargo build --release --locked --package waseemos-cli --bin waseemos \
    && cp /build/target/release/waseemos /usr/local/bin/waseemos

COPY configs/container.json configs/container.json

RUN install -D -m 0755 /usr/local/bin/waseemos /runtime/usr/local/bin/waseemos \
    && install -d -m 0700 /runtime/home/waseem/.waseemos \
    && install -m 0644 /build/configs/container.json /runtime/home/waseem/.waseemos/waseemos.json \
    && install -d -m 0750 /runtime/workspace \
    && chown -R 65532:65532 /runtime/home/waseem /runtime/workspace

FROM gcr.io/distroless/cc-debian13:debug-nonroot@sha256:c366020d90478ea2a9deee4bc99aac7517a43728d717cf3b5e1c9b61a996b68f AS runtime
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
    CMD ["waseemos", "healthcheck", "--port", "18789"]
ENTRYPOINT ["waseemos"]
CMD ["gateway", "--bind", "0.0.0.0", "--port", "18789"]
