# 0019. Draft releases from a release branch, static binaries and attested images on GHCR

- Status: Proposed
- Date: 2026-12-14

## Context

Until now `release.yml` built both images under QEMU on a `v*` tag and pushed `:<tag>` and `:latest`. There was no changelog, no binary, no SBOM and no provenance. The image name came from `github.repository` (`Saldio-Systems/csp-scout`), which GHCR rejects because of the capitals. No release has been published yet. PR titles are free-form ("Add …").

What we ship: one Rust binary with embedded migrations ([0003](0003-rust-axum-backend-with-batched-ingest.md), [0007](0007-forward-only-embedded-sql-migrations.md)) and a static SPA behind nginx ([0004](0004-static-spa-behind-envoy-and-nginx.md)). TLS uses rustls/ring only, with no OpenSSL. Issue #37 asks for clean release notes, every artifact built at release time, binaries where possible, and public SemVer-tagged images with a mandatory SBOM, as small and secure as possible. The release flow follows the one in storytold/pdfcraft (its `docs/releasing.md`).

## Decision

We will build every release from a `release` branch into a draft GitHub Release. A maintainer writes the notes in the draft and publishes it by hand. Publishing creates the tag and gives the images their version tags. The steps are in [docs/releasing.md](../releasing.md).

- **Version:** one SemVer version for the whole repository, kept in `backend/Cargo.toml` and bumped in a normal PR. The workflow refuses a version that is already published.
- **Notes:** the draft starts with GitHub's generated list of merged PRs, which the maintainer rewrites for operators. The published Releases are the changelog. There is no `CHANGELOG.md` and no commit-message convention.
- **Release assets:** static musl binaries for x86_64 and aarch64 (with mimalloc, because musl's allocator serializes threads), the frontend as a tarball, one SPDX SBOM per artifact and image, `SHA256SUMS`, and Sigstore build provenance for every file.
- **Images:** `ghcr.io/saldio-systems/csp-scout-{backend,frontend}` for amd64 and arm64, each built natively on its own runner and merged by digest. The draft run pushes them under `sha-<commit>` only, after Trivy found no fixable CRITICAL or HIGH vulnerability. Publishing adds `X.Y.Z`, `X.Y`, `X` (from 1.0 on) and, for stable versions, `latest` to the same digest. BuildKit attaches the SBOM and `mode=max` provenance, and `attest-build-provenance` adds a signed attestation.
- **Hardening:** the backend image holds the same static musl binary on distroless `static` nonroot, with no libc or OpenSSL in the image. The frontend runs on nginx-unprivileged `alpine-slim` with `apk upgrade` applied. Base images are pinned by digest and actions by commit SHA, and Dependabot keeps them current. Every job gets least-privilege `permissions`. Binaries are built with `cargo auditable`, so the SBOM and scanners see every crate, including inside the image.

## Consequences

- Positive: nothing is public with a version until a person has checked the draft and written the notes, so release notes read like a product update rather than a commit log. A failed scan or build leaves no half-finished release. Every artifact can be checked (`sha256sum -c`, `gh attestation verify`) and carries an SBOM. arm64 no longer builds under emulation.
- Negative: a release takes manual steps (version PR, push to `release`, writing the notes, publishing). Notes depend on the maintainer's care. The images are on GHCR under `sha-<commit>` before the release is published. Dependabot opens more PRs. The frontend SBOM comes from `package-lock.json`, so it also lists build-time packages.
- Follow-ups: after the first draft run, set both GHCR packages to public (one-time and manual). No load test has compared the musl binary with the image yet.

## Alternatives considered

- **release-please with Conventional Commits** – fully automatic version and `CHANGELOG.md`, but the notes are a commit list, every PR title needs a type prefix, and a release goes public before anyone reads it.
- **Tag push as the trigger** – simpler, but the tag and images exist before the notes are written, and a failed build leaves a tag behind.
- **QEMU multi-arch builds on one runner** – simple, but a Rust release build under emulation is many times slower. Native arm64 runners are free for public repositories.
- **glibc binaries** – faster allocator, but they need a glibc at least as new as the build runner's. A static musl binary with mimalloc runs on any Linux.
- **glibc binary on distroless `cc`** for the image – the first release run failed its Trivy gate on fixable HIGH vulnerabilities in the base image's libc6 and libssl3, which the binary does not need (rustls). On distroless `static` those packages are gone, and the image shrinks from 46 to 17 MB.
- **Docker Hub, macOS/Windows binaries, crates.io/npm** – not needed now (out of scope in #37).
