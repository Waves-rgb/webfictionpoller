# webfictionpoller: the server image.
#
# The TypeScript islands are built into crates/wf-ui/assets and committed, so
# this needs no Node: the Rust build is the whole build. CI rebuilds the
# assets from their sources and fails when what is committed is not what they
# produce, so the image cannot carry stale ones.
#
#   docker build --network=host \
#     --build-arg WFP_BUILD_COMMIT=$(git rev-parse --short HEAD) \
#     -t webfictionpoller .

# The pinned toolchain on a glibc base. The browser-profile HTTP client
# builds its own TLS library, which wants cmake, a C compiler and libclang.
FROM rust:1.98.1-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake clang libclang-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src

# The commit the binary reports in /api/v1/meta and in its log.
ARG WFP_BUILD_COMMIT=dev
ENV WFP_BUILD_COMMIT=$WFP_BUILD_COMMIT

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates crates
COPY migrations migrations
COPY docs/provider.example.toml docs/provider.example.toml

# One layer, built whole: this Dockerfile stays within what a Docker
# without BuildKit can build, so it uses no cache mounts.
RUN cargo build -p wf-app --release --locked --bin webfictionpoller \
    && cp target/release/webfictionpoller /usr/local/bin/webfictionpoller

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --user-group --no-create-home --home-dir /app --shell /usr/sbin/nologin wfp \
    && mkdir -p /data && chown wfp:wfp /data

WORKDIR /app
COPY --from=builder /usr/local/bin/webfictionpoller /usr/local/bin/webfictionpoller

# The binary is all the container runs: `docker run IMAGE serve` (the
# default), `import`, `check`, `user`, `provider`.
ENTRYPOINT ["/usr/local/bin/webfictionpoller"]
CMD ["serve"]

# Everything an instance owns lives under /data — the database when it is
# SQLite, the blobs, the HTTP cache and, above all, the key file: put it on a
# volume. The names the legacy deployment sets still win over these.
ENV ADDR=:8080 \
    WFP_PATHS__DATA_DIR=/data \
    WFP_PATHS__BLOBS=/data/blobs \
    WFP_PATHS__HTTP_CACHE=/data/http-cache \
    WFP_PATHS__SECRET_KEY=/data/secret.key
VOLUME /data

USER wfp
EXPOSE 8080

# The port the health check knocks on: the one the server answers on. Change
# it together with ADDR.
ARG HEALTH_PORT=8080
ENV WFP_HEALTH_PORT=$HEALTH_PORT
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/"$WFP_HEALTH_PORT" && printf "GET /healthz HTTP/1.0\r\n\r\n" >&3 && head -n 1 <&3 | grep -q " 200 "'
