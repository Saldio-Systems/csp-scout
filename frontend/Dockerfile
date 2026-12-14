# syntax=docker/dockerfile:1
FROM docker.io/library/node:24-alpine@sha256:0b019592717d952c939500c73f855a8441f7b6d0b9ad4b4cdcaf086c7de477c4 AS build
WORKDIR /src
COPY package.json package-lock.json ./
RUN npm ci
COPY . .
RUN npm run build && node scripts/csp.mjs .output/public > .output/csp.conf

FROM docker.io/nginxinc/nginx-unprivileged:1.31-alpine@sha256:b5047b9b76845eac124358373c6852377c52e4b05834a47647e955dd91cb8f1e
COPY nginx.conf /etc/nginx/conf.d/default.conf
COPY headers.conf /etc/nginx/snippets/headers.conf
COPY --from=build /src/.output/csp.conf /etc/nginx/snippets/csp.conf
COPY --from=build /src/.output/public /usr/share/nginx/html
EXPOSE 8080
