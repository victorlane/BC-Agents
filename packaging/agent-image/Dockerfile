# syntax=docker/dockerfile:1
# The image BC Agents runs an isolated agent in (docs/ISOLATION.md). Built locally with `bca sandbox image build`
# (or the app's Setup Checklist), tagged bc-agents/agent:<bca version>. Modelled on the Qstars rootless-agent dev
# container: everything system-wide is installed here, at build time; at run time the agent is user `dev`
# (uid 1000, no sudo) in a container without capabilities.
#
# BCA_SOURCE=local builds the in-container `bca` from the build context (a BC Agents checkout);
# BCA_SOURCE=git clones BCA_REPO at BCA_REF instead, so the image builds without a checkout.

ARG BCA_SOURCE=local

FROM docker.io/library/rust:1-slim-trixie AS src-local
WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs rust-toolchain.toml ./
COPY src ./src
COPY integrations ./integrations
COPY browser/package.json browser/package-lock.json ./browser/
COPY packaging/agent-image/Dockerfile ./packaging/agent-image/

FROM docker.io/library/rust:1-slim-trixie AS src-git
ARG BCA_REPO=https://github.com/victorlane/BC-Agents
ARG BCA_REF=main
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates && rm -rf /var/lib/apt/lists/*
RUN git clone --depth 1 --branch "${BCA_REF}" "${BCA_REPO}" /src
WORKDIR /src

# Only the CLI: the desktop crates are dropped from the workspace; the lock file keeps every version pinned.
FROM src-${BCA_SOURCE} AS bca
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    sed -i 's/^members = .*/members = ["."]/' Cargo.toml \
 && cargo build --release --bin bca \
 && install -m 755 target/release/bca /usr/local/bin/bca

FROM docker.io/library/node:24-trixie-slim AS node

FROM docker.io/library/debian:trixie-slim

ARG USERNAME=dev
ARG USER_UID=1000
ARG USER_GID=1000
ARG CLAUDE_CODE_VERSION=2.1.335
ARG CODEX_VERSION=0.173.0
# 0 leaves the agent CLIs out (tests that only run a fake agent).
ARG INSTALL_AGENTS=1

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git openssh-client less procps ncurses-base \
      ripgrep jq python3 python3-venv python-is-python3 libatomic1 \
 && rm -rf /var/lib/apt/lists/*

COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
 && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx

# The agent CLIs, pinned, installed system-wide as root: the agent cannot replace them.
RUN if [ "${INSTALL_AGENTS}" = 1 ]; then \
      npm install -g --no-fund --no-audit \
        "@anthropic-ai/claude-code@${CLAUDE_CODE_VERSION}" "@openai/codex@${CODEX_VERSION}" \
      && npm cache clean --force; \
    fi

# The hooks call this `bca`; with BCA_SPOOL set it only drops each event into the spool folder for the app.
COPY --from=bca /usr/local/bin/bca /usr/local/bin/bca

# Unprivileged user, deliberately not in sudoers. /home/dev is a volume (sign-in and settings survive the
# container); the folders BC Agents mounts into it exist here, owned by dev, so Docker does not create them as root.
RUN groupadd --gid "${USER_GID}" "${USERNAME}" \
 && useradd --uid "${USER_UID}" --gid "${USER_GID}" -m -s /bin/bash "${USERNAME}" \
 && mkdir -p "/home/${USERNAME}/.claude/projects" "/home/${USERNAME}/.codex/sessions" /workspace /bca/spool \
 && chown -R "${USERNAME}:${USERNAME}" "/home/${USERNAME}" /workspace /bca

ENV LANG=C.UTF-8 HOME=/home/${USERNAME} BCA_SPOOL=/bca/spool
LABEL org.opencontainers.image.title="BC Agents isolated agent"

USER ${USERNAME}
WORKDIR /workspace
CMD ["bash", "-l"]
