# syntax=docker/dockerfile:1
FROM docker.io/library/node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS build
WORKDIR /src
COPY package.json package-lock.json ./
RUN npm ci
COPY . .
RUN npm run build && node scripts/csp.mjs .output/public > .output/csp.conf

# slim: no njs/xslt modules (and their libraries), which this config does not use.
FROM docker.io/nginxinc/nginx-unprivileged:1.31-alpine-slim@sha256:a8cb0f33d51fa107c96fd2bd3a71aaf564ec131e9d2bdf8700944f0ed8b170d7
# Upstream rebuilds this base rarely: take the Alpine security fixes released since.
USER root
RUN apk upgrade --no-cache
# shortcut: busybox from edge, because Alpine 3.24 aarch64 still lacks the fix for CVE-2026-38754/-124747 (r33);
# drop this line once busybox >= 1.37.0-r33 is in 3.24/main/aarch64.
RUN apk upgrade --no-cache --repository=https://dl-cdn.alpinelinux.org/alpine/edge/main busybox busybox-binsh ssl_client
USER 101
COPY nginx.conf /etc/nginx/conf.d/default.conf
COPY headers.conf /etc/nginx/snippets/headers.conf
COPY --from=build /src/.output/csp.conf /etc/nginx/snippets/csp.conf
COPY --from=build /src/.output/public /usr/share/nginx/html
EXPOSE 8080
