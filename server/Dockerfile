# Builds the sync server inside Docker, so the machine it runs on needs no Rust.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
# The caches keep dependencies between builds; the program is copied out of them.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/r3dsync /r3dsync

FROM debian:bookworm-slim
COPY --from=build /r3dsync /usr/local/bin/r3dsync
ENV R3DSYNC_LISTEN=0.0.0.0:8787 R3DSYNC_DATA=/data
EXPOSE 8787
ENTRYPOINT ["r3dsync"]
