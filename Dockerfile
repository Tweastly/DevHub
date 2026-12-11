# Where the build stage starts: `deps` (dependencies compiled in their own layer), or, on
# GitHub, `restored` (the previous build's target directory, see below).
ARG BUILD_FROM=deps

# Caddy, DevHub's HTTPS front, with the Cloudflare DNS module (wildcard certificate,
# DEVHUB_TLS=wildcard). It runs inside DevHub's container, started by DevHub.
FROM caddy:2-builder@sha256:cda07fe9d82728c7ac44d844306d435e98131423dc7b114f05a8a8ecfff94707 AS caddy-build
RUN xcaddy build --with github.com/caddy-dns/cloudflare@v0.2.4
# Caddy's binary alone: the final image copies it from this small layer, so a cached build
# doesn't download the whole Go toolchain of caddy-build just to copy one file.
FROM scratch AS caddy
COPY --from=caddy-build /usr/bin/caddy /caddy

# The door for refused Minecraft Bedrock players (bedrock-gate/, src/portguard/gate.rs),
# built with the same Go toolchain image as Caddy; DevHub starts it when needed.
FROM caddy:2-builder@sha256:cda07fe9d82728c7ac44d844306d435e98131423dc7b114f05a8a8ecfff94707 AS gate-build
WORKDIR /src
COPY bedrock-gate/go.mod bedrock-gate/go.sum ./
COPY bedrock-gate/third_party ./third_party
RUN go mod download
COPY bedrock-gate/*.go ./
COPY bedrock-gate/pack ./pack
COPY bedrock-gate/fonts ./fonts
RUN go vet ./... && go test ./... && CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o /devhub-bedrock-gate .
FROM scratch AS gate
COPY --from=gate-build /devhub-bedrock-gate /devhub-bedrock-gate

FROM rust:1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS deps
WORKDIR /src
# Dependencies first, in their own layer: it is reused (locally, and from the registry
# cache on GitHub) as long as Cargo.toml and Cargo.lock don't change, so only DevHub
# itself is recompiled.
COPY Cargo.toml Cargo.lock ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release && rm -rf src

# The target directory of the previous build, passed by GitHub Actions
# (--build-context prev-target=docker-image://…:target-cache, BUILD_FROM=restored): the
# release profile is incremental (Cargo.toml), so rustc only recompiles what changed.
FROM scratch AS prev-target
FROM rust:1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS restored
WORKDIR /src
COPY --from=prev-target / /src/target/

FROM ${BUILD_FROM} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY templates ./templates
COPY assets ./assets
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    touch src/main.rs && cargo build --release --locked && cp target/release/devhub /devhub

# The target directory, kept by GitHub Actions for the next build (…:target-cache).
FROM scratch AS target
COPY --from=build /src/target /

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 && rm -rf /var/lib/apt/lists/*
# What changes least first: Caddy and its files stay cached layers, only DevHub's binary
# (the last layer) is new on each commit.
COPY --from=caddy /caddy /usr/local/bin/caddy
COPY --from=gate /devhub-bedrock-gate /usr/local/bin/devhub-bedrock-gate
COPY caddy/Caddyfile caddy/Caddyfile.ip caddy/projects-ondemand.caddy caddy/projects-wildcard.caddy caddy/restarting.html /etc/caddy/
# Caddy keeps its certificates in /caddy (the caddy_data volume of docker-compose.yml).
ENV DEVHUB_DATA=/data DEVHUB_LISTEN=0.0.0.0:8080 XDG_DATA_HOME=/caddy XDG_CONFIG_HOME=/caddy/config
VOLUME /data
# `devhub` runs the panel once installed; run bare with the Docker socket, it installs
# itself (`devhub install`, see src/install.rs); `devhub deploy` replaces its container.
ENTRYPOINT ["devhub"]
COPY --from=build /devhub /usr/local/bin/devhub
# The commit this image was built from and its GitHub repository (passed by GitHub Actions):
# DevHub compares it with GitHub to offer updates, and pulls ghcr.io/<repository>:<commit>.
ARG REVISION=""
ARG REPOSITORY="Tweastly/DevHub"
ENV DEVHUB_REVISION=$REVISION DEVHUB_GITHUB_REPO=$REPOSITORY
