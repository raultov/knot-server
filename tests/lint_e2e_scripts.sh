#!/usr/bin/env bash
# Static checks on the E2E scripts; no database or build needed.
#
#   1. Every script parses (bash -n).
#   2. No script fixes a port or the name of a container, nor stops containers
#      by name: they come from tests/lib/e2e_db.sh, so that runs of two
#      checkouts, or knot's suites, never share or remove each other's.
#   3. No script writes to a fixed file in /tmp, which another run would
#      overwrite: name it with $$ or put it in a `mktemp -d` directory. The
#      embedding model cache is shared on purpose.
#
# Usage: ./tests/lint_e2e_scripts.sh

set -uo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")" || exit 1

status=0

for script in ./*.sh lib/*.sh; do
    if ! bash -n "$script"; then
        echo "✗ $script does not parse" >&2
        status=1
    fi
done

if fixed=$(grep -nE 'localhost:[0-9]|_PORT=[0-9]|e2e_wait_port [0-9]|container_name: [^$]|- "[0-9]+:[0-9]+"|docker (stop|kill|rm) ' \
    run_*.sh lib/index_suite.sh docker-compose.e2e.yml | grep -v 'Origin: '); then
    echo "✗ Take the ports and containers from tests/lib/e2e_db.sh:" >&2
    echo "$fixed" >&2
    status=1
fi

if fixed=$(grep -nE '/tmp/' run_*.sh lib/index_suite.sh | grep -vE '/tmp/(fastembed_cache_shared|[^ "]*\$\$)'); then
    echo "✗ Another run would write to the same file:" >&2
    echo "$fixed" >&2
    status=1
fi

if [ "$status" -eq 0 ]; then
    echo "✓ E2E scripts: syntax OK, no fixed port, container or /tmp file"
fi
exit "$status"
