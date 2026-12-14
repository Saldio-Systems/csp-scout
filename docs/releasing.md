# Releasing CSP Scout

Every push to the `release` branch runs `.github/workflows/release.yml`. It builds every artifact and creates or updates a **draft** GitHub Release named `CSP Scout v<version>`. Nobody sees a draft until a maintainer publishes it. Why it works this way: [ADR 0019](adr/0019-release-pipeline-and-supply-chain.md).

## Cutting a release

1. **Bump the version** on `main`. It lives only in `backend/Cargo.toml`:

   ```sh
   cd backend
   sed -i.bak 's/^version = ".*"/version = "0.2.0"/' Cargo.toml && rm Cargo.toml.bak   # or 0.2.0-rc.1
   cargo update --workspace   # writes the new version into Cargo.lock
   ```

   Open a PR titled `Release: CSP Scout v0.2.0` and merge it as usual.
2. **Move `release` to `main`** and push: `git push origin main:release`. The workflow starts by itself.
3. **Wait for the draft** (about 15 minutes). The Releases page then has a draft `CSP Scout v0.2.0` targeting the pushed commit, with every file below, `SHA256SUMS`, and notes generated from the PRs merged since the last release. The images are already on GHCR, scanned and attested, but only under `sha-<commit>`.
4. **Write the release notes** in the draft (see below).
5. **Publish** the draft in the GitHub UI, as yourself. Publishing creates the `v0.2.0` tag and starts the `publish-images` job, which gives the images their version tags. A version with a suffix (`-rc.1`) is marked as a pre-release and does not move `latest`.

Pushing to `release` again before you publish rebuilds the same draft and replaces its files. The notes you wrote stay. Once the draft is published, the workflow refuses that version, so bump it first.

**Dry run:** *Actions ▸ release ▸ Run workflow* on any branch other than `release` builds the binaries, the UI and both images for both architectures, but pushes and publishes nothing (`gh workflow run release.yml --ref <branch>`). Run it before a release that changes the Dockerfiles or the build.

If a job fails because Trivy found a fixable CRITICAL or HIGH vulnerability, update the base image (Dependabot usually has a PR for it), merge, and push to `release` again.

## Release notes

GitHub generates a list of the merged PRs. Rewrite it for people who run CSP Scout, not for the people who wrote it:

- Start with one sentence that says what this release brings.
- Group the changes by area in `###` sections, for example *Reports and issues*, *Sentry ingest*, *Alerts*, *Deployment*.
- Each bullet says what a user notices or must do, not what the code does, and ends with a link to the PR or issue.
- Put breaking changes and required steps (new environment variables, a migration that takes long) first, under `### Before you upgrade`.
- Thank outside contributors by name.
- Keep the `Full Changelog` compare link at the end.

The published GitHub Releases are the changelog. There is no `CHANGELOG.md`.

## What gets built

| File | Contents |
|---|---|
| `cspscout-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz`, `…-aarch64-…` | the static backend binary (no dependencies), LICENSE, NOTICE |
| `cspscout-frontend-vX.Y.Z.tar.gz` | the built UI (`public/`), its `csp.conf`, `nginx.conf` and `headers.conf` |
| `*.spdx.json` | an SPDX SBOM for each file above and for each image and architecture |
| `SHA256SUMS` | checksums of all files |

Every file has a Sigstore build provenance attestation (`gh attestation verify <file> -R Saldio-Systems/csp-scout`).

Images: `ghcr.io/saldio-systems/csp-scout-backend` and `-frontend`, for `linux/amd64` and `linux/arm64`, each built on a runner of its own architecture. Tags: `sha-<commit>` from the draft, then `X.Y.Z`, `X.Y`, `X` (from 1.0 on) and `latest` (stable only) on publish. Each image carries its SBOM and provenance from BuildKit, plus a signed attestation.

The binaries are built with `cargo auditable`, so the crate list is inside the binary, and scanners and the image SBOM see every dependency. The musl binaries use mimalloc, because musl's allocator serializes threads.

## One-time setup

- Make both GHCR packages public after the first draft run: *Packages ▸ csp-scout-backend ▸ Package settings ▸ Change visibility*, and the same for the frontend. A workflow cannot do this.
- Publish as a person. A release published with the workflow's `GITHUB_TOKEN` fires no `release` event, so the images would keep only their `sha-` tag.
