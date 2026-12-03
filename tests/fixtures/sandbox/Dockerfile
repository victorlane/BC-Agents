# The agent image with `claude` replaced by a fake (tests and smoke only): `docker build --build-arg
# BASE=bc-agents/agent:<version> -t bc-agents/agent-test:fake tests/fixtures/sandbox`.
ARG BASE
FROM ${BASE}
USER root
COPY --chmod=755 fake-claude.sh /usr/local/bin/claude
USER dev
