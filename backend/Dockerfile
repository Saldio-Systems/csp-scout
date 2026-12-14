# syntax=docker/dockerfile:1
FROM docker.io/library/rust:1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS build
# Embeds the crate list in the binary, so the image SBOM and scanners see every dependency.
RUN cargo install cargo-auditable@0.7.8 --locked
WORKDIR /src
# Dependencies first, so source edits don't rebuild them.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo auditable build --release --locked && rm -rf src
COPY build.rs ./
COPY migrations ./migrations
COPY src ./src
RUN touch src/main.rs && cargo auditable build --release --locked && mkdir /blobs

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=build /src/target/release/cspscout /usr/local/bin/cspscout
# Mount point of the blob volume; a new volume takes over this owner, so nonroot can write.
COPY --from=build --chown=65532:65532 /blobs /data/blobs
ENV BIND_ADDR=0.0.0.0:8080 LOG_FORMAT=json
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/cspscout"]
