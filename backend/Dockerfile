# syntax=docker/dockerfile:1
FROM docker.io/library/rust:1-bookworm AS build
WORKDIR /src
# Dependencies first, so source edits don't rebuild them.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked && rm -rf src
COPY build.rs ./
COPY migrations ./migrations
COPY src ./src
RUN touch src/main.rs && cargo build --release --locked && mkdir /blobs

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/cspscout /usr/local/bin/cspscout
# Mount point of the blob volume; a new volume takes over this owner, so nonroot can write.
COPY --from=build --chown=65532:65532 /blobs /data/blobs
ENV BIND_ADDR=0.0.0.0:8080 LOG_FORMAT=json
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/cspscout"]
