FROM node:24-bookworm-slim AS node
FROM mcr.microsoft.com/devcontainers/rust:1-bookworm

COPY --from=node /usr/local/ /usr/local/
RUN apt-get update \
    && apt-get install -y --no-install-recommends postgresql redis-server shellcheck \
    && rm -rf /var/lib/apt/lists/*

COPY package.json /tmp/rillpay-package.json
RUN npm install --global "$(node -p 'require("/tmp/rillpay-package.json").packageManager')" \
    && rm /tmp/rillpay-package.json
