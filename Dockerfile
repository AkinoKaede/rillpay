FROM --platform=$BUILDPLATFORM node:24-trixie-slim AS frontend
WORKDIR /src
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY contracts/package.json contracts/
COPY web/package.json web/
RUN npm install --global "$(node -p 'require("./package.json").packageManager')" \
    && pnpm install --frozen-lockfile --ignore-scripts
COPY contracts/ contracts/
RUN pnpm --dir contracts build --check-release
COPY resources/ resources/
COPY scripts/ scripts/
COPY web/ web/
RUN pnpm --dir web build

FROM rust:1.100.1-trixie AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY resources/ resources/
COPY contracts/releases/ contracts/releases/
COPY web/public/ web/public/
COPY --from=frontend /src/web/dist web/dist/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --locked --release --features embed-web --bin rillpay \
    && cp target/release/rillpay /rillpay

FROM debian:trixie-slim
LABEL org.opencontainers.image.source="https://github.com/AkinoKaede/rillpay" \
      org.opencontainers.image.authors="Kaede Akino" \
      org.opencontainers.image.licenses="Apache-2.0"
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 rillpay \
    && useradd --uid 10001 --gid rillpay --home-dir /var/lib/rillpay --no-create-home rillpay \
    && install -d -m 0700 -o rillpay -g rillpay /var/lib/rillpay
COPY --from=builder /rillpay /usr/local/bin/rillpay
COPY LICENSE NOTICE contracts/LICENSE-MIT resources/rpc-seeds.json /usr/share/doc/rillpay/
ENV RILLPAY_STATE_DIR=/var/lib/rillpay RILLPAY_HTTP_HOST=0.0.0.0
USER 10001:10001
VOLUME ["/var/lib/rillpay"]
EXPOSE 5173
ENTRYPOINT ["/usr/local/bin/rillpay"]
CMD ["all"]
