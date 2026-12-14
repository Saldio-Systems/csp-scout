# syntax=docker/dockerfile:1
FROM docker.io/library/node:24-alpine@sha256:0b019592717d952c939500c73f855a8441f7b6d0b9ad4b4cdcaf086c7de477c4 AS build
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
USER 101
COPY nginx.conf /etc/nginx/conf.d/default.conf
COPY headers.conf /etc/nginx/snippets/headers.conf
COPY --from=build /src/.output/csp.conf /etc/nginx/snippets/csp.conf
COPY --from=build /src/.output/public /usr/share/nginx/html
EXPOSE 8080
