FROM mcr.microsoft.com/devcontainers/rust:1-bookworm

RUN apt-get update \
    && apt-get install -y --no-install-recommends postgresql redis-server \
    && rm -rf /var/lib/apt/lists/*

USER vscode
ENV PATH="/home/vscode/.local/share/mise/shims:/home/vscode/.local/bin:${PATH}"
COPY --chown=vscode:vscode mise.toml /tmp/rillpay-setup/mise.toml
RUN curl -fsSL https://mise.run | sh \
    && mise trust /tmp/rillpay-setup/mise.toml \
    && mise -C /tmp/rillpay-setup install \
    && rm -rf /tmp/rillpay-setup
