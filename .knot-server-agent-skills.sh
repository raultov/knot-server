#!/usr/bin/env sh
#
# Deprecated. The curl-based code-exploration skills this script installed were
# replaced by knot-server's MCP endpoint (/mcp), and the remaining cluster
# management skills are installed by scripts/install-admin-skills.sh.

cat >&2 <<'MSG'
.knot-server-agent-skills.sh is deprecated and installs nothing.

- Code search, callers and file outlines: connect your agent to knot-server's
  MCP endpoint (POST /mcp). See "MCP Endpoint" in the knot-server README.
- Cluster management skills (repositories, health, /index):

    curl -fsSL https://raw.githubusercontent.com/raultov/knot-server/master/scripts/install-admin-skills.sh | bash

  Run without options, it upgrades what this old script installed.
MSG
exit 1
