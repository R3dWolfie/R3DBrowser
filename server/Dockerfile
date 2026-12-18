# Builds the sync server inside Docker, so the machine it runs on needs no Rust.
# Both images are named by digest, so a build is the same build until someone changes these lines.
FROM rust:1.98-bookworm@sha256:93ce27a88655056a51dbdd8f5f2d7ddc071c7b0070fb288a37b5a285fc83971e AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
# The caches keep dependencies between builds; the program is copied out of them.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/r3dsync /r3dsync

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
COPY --from=build /r3dsync /usr/local/bin/r3dsync
# Not root, unless compose.yml says otherwise for a rootless Docker.
USER 1000:1000
# The file system is read-only but for /data: SQLite's temporary files go there, on disk, not
# into memory that counts against the container's limit.
ENV R3DSYNC_LISTEN=0.0.0.0:8787 R3DSYNC_DATA=/data SQLITE_TMPDIR=/data/tmp
EXPOSE 8787
ENTRYPOINT ["r3dsync"]
