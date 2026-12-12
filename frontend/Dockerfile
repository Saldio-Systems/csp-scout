# syntax=docker/dockerfile:1
FROM docker.io/library/node:24-alpine AS build
WORKDIR /src
COPY package.json package-lock.json ./
RUN npm ci
COPY . .
RUN npm run build && node scripts/csp.mjs .output/public > .output/csp.conf

FROM docker.io/nginxinc/nginx-unprivileged:alpine
COPY nginx.conf /etc/nginx/conf.d/default.conf
COPY headers.conf /etc/nginx/snippets/headers.conf
COPY --from=build /src/.output/csp.conf /etc/nginx/snippets/csp.conf
COPY --from=build /src/.output/public /usr/share/nginx/html
EXPOSE 8080
