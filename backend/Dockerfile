# syntax=docker/dockerfile:1
FROM docker.io/library/rust:1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS build
# A static musl binary, the same as the release binaries: the runtime image needs no libc.
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools && rm -rf /var/lib/apt/lists/* \
    && rustup target add "$(uname -m)-unknown-linux-musl"
# Embeds the crate list in the binary, so the image SBOM and scanners see every dependency.
RUN cargo install cargo-auditable@0.7.8 --locked
WORKDIR /src
# Dependencies first, so source edits don't rebuild them.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo auditable build --release --locked --target "$(uname -m)-unknown-linux-musl" && rm -rf src
COPY build.rs ./
COPY migrations ./migrations
COPY src ./src
RUN touch src/main.rs && cargo auditable build --release --locked --target "$(uname -m)-unknown-linux-musl" \
    && cp "target/$(uname -m)-unknown-linux-musl/release/cspscout" /cspscout && mkdir /blobs

FROM gcr.io/distroless/static-debian12:nonroot@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab
COPY --from=build /cspscout /usr/local/bin/cspscout
# Mount point of the blob volume; a new volume takes over this owner, so nonroot can write.
COPY --from=build --chown=65532:65532 /blobs /data/blobs
ENV BIND_ADDR=0.0.0.0:8080 LOG_FORMAT=json
EXPOSE 8080
# Numeric (= nonroot), so Kubernetes can verify runAsNonRoot.
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/cspscout"]
