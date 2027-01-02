# syntax=docker/dockerfile:1
# Everything the server runs, in one image: the vault, the panel, Caddy, and the programs that machines download.

FROM node:24-alpine AS pages
WORKDIR /src
COPY panel/package.json panel/package-lock.json ./
RUN npm ci
COPY panel .
RUN npm run build

FROM rust:1-alpine AS programs
RUN apk add --no-cache musl-dev curl openssl
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    --mount=type=secret,id=release_key \
    scripts/get-restic.sh && scripts/build-server.sh

FROM caddy:2-alpine AS caddy

FROM alpine:3.23
RUN apk add --no-cache ca-certificates curl openssh-client-default openssh-keygen tzdata \
    && adduser -D -H -u 10001 respaldo \
    && install -d -m 700 -o respaldo -g respaldo /data /settings /panel /panel-copy /run/respaldo /certificates
# Without the right to open low ports that the official file has, because Docker allows them to everybody.
COPY --from=caddy /usr/bin/caddy /tmp/caddy
RUN cat /tmp/caddy >/usr/local/bin/caddy && chmod 755 /usr/local/bin/caddy && rm /tmp/caddy
COPY --from=programs /out/bin/ /usr/local/bin/
COPY --from=programs /out/download/ /srv/download/
COPY --from=programs /out/install /srv/install
COPY --from=pages /src/public /app/public
COPY deploy/Caddyfile /etc/caddy/Caddyfile
COPY deploy/owner.sh /usr/local/bin/owner
WORKDIR /app
# What is the same for the panel in every installation. compose.yaml has the rest.
ENV APP_NAME=Respaldo APP_ENV=production APP_DEBUG=false LOG_CHANNEL=stderr LOG_LEVEL=info \
    DB_CONNECTION=sqlite \
    DATABASE_URL="sqlite:///panel/panel.sqlite?mode=rwc&journal_mode=wal&synchronous=full&busy_timeout=15000" \
    SESSION_DRIVER=database SESSION_ENCRYPT=true SESSION_LIFETIME=120 CACHE_STORE=database
USER respaldo
