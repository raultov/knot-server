#!/usr/bin/env bash
#
# Install or upgrade the knot-server admin skills: Agent Skills (SKILL.md) for
# managing a knot-server cluster (repositories, health and troubleshooting,
# /index). Code exploration is not covered: connect your agent to /mcp.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/raultov/knot-server/master/scripts/install-admin-skills.sh | bash
#   curl -fsSL .../install-admin-skills.sh | bash -s -- --dry-run
#   ./scripts/install-admin-skills.sh [options]       # from a checkout: uses ./skills
#
# Without a target option the script upgrades every installation it finds,
# including those of the previous installer (.knot-server-agent-skills.sh), and
# removes what that installer left behind. With nothing to upgrade it installs
# into ~/.agents/skills (Codex, Cursor, Gemini CLI, GitHub Copilot, OpenCode)
# and ~/.claude/skills (Claude Code).
#
# Requires bash 3.2+ and curl (unless run from a checkout). python3 (or python)
# is used only to clean opencode.json entries left by the previous installer.

if [ -z "${BASH_VERSION:-}" ]; then
  exec bash "$0" "$@"
fi

set -euo pipefail

SKILLS=(knot-server-repos knot-server-ops knot-server-index)
# Skill directories created by the previous installer.
LEGACY_SKILLS=(
  knot-server-preflight knot-server-search knot-server-callers knot-server-explore
  knot-server-deps knot-server-graph knot-server-list-repos knot-server-workflows
)
# Flat files the previous installer copied into ~/.agents/skills and into its
# extraction directory (.knot-server-agent-skills).
LEGACY_FILES=(
  preflight.md search.md callers.md explore.md deps.md graph.md repos.md
  workflows.md index.md
)
REPO_RAW="${KNOT_SERVER_RAW_URL:-https://raw.githubusercontent.com/raultov/knot-server}"

usage() {
  cat <<'USAGE'
Usage: install-admin-skills.sh [--global | --project | --dir DIR] [options]

Targets (default: upgrade existing installations, else --global):
  --global     ~/.agents/skills and ~/.claude/skills
  --project    ./.agents/skills and ./.claude/skills (current project)
  --dir DIR    only DIR (one sub-directory per skill)

Options:
  --no-claude  skip the .claude/skills copy (--global / --project)
  --ref REF    git ref to download the skills from (default: master; e.g. v0.11.0)
  --uninstall  remove the skills (current and legacy) from every location found
  --dry-run    print what would change and change nothing
  --permissions allow|remove|keep
               what to do, without asking, when opencode.json denies the
               knot-server skills (default: ask; keep when there is no terminal)
  -h, --help   show this help
USAGE
}

MODE=auto
CUSTOM_DIR=""
CLAUDE=1
REF=master
UNINSTALL=0
DRY_RUN=0
PERMISSION_CHOICE=""
while [ $# -gt 0 ]; do
  case "$1" in
    --global) MODE=global ;;
    --project) MODE=project ;;
    --dir)
      [ $# -ge 2 ] || { echo "--dir needs a directory" >&2; exit 2; }
      MODE=custom; CUSTOM_DIR="$2"; shift ;;
    --no-claude) CLAUDE=0 ;;
    --ref)
      [ $# -ge 2 ] || { echo "--ref needs a git ref" >&2; exit 2; }
      REF="$2"; shift ;;
    --uninstall) UNINSTALL=1 ;;
    --dry-run) DRY_RUN=1 ;;
    --permissions)
      [ $# -ge 2 ] || { echo "--permissions needs allow, remove or keep" >&2; exit 2; }
      case "$2" in allow|remove|keep) PERMISSION_CHOICE="$2" ;; *)
        echo "--permissions needs allow, remove or keep" >&2; exit 2 ;; esac
      shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

# --- helpers -----------------------------------------------------------------

say() { printf '%s\n' "$*"; }

# Run a command, or only print it with --dry-run.
act() {
  if [ "$DRY_RUN" = 1 ]; then
    printf '  (dry-run) %s\n' "$*"
  else
    "$@"
  fi
}

# Whether a file or directory was written by a knot-server installer.
ours() { grep -rqs "knot-server" "$1"; }

# Absolute, symlink-free form of a directory (it may not exist yet).
canon() {
  if [ -d "$1" ]; then (cd "$1" && pwd -P); else printf '%s\n' "$1"; fi
}

TARGETS=()
add_target() {
  local dir t
  dir="$(canon "$1")"
  for t in "${TARGETS[@]+"${TARGETS[@]}"}"; do
    [ "$t" = "$dir" ] && return 0
  done
  TARGETS+=("$dir")
}

has_skill_dir() {
  local dir="$1" name
  for name in "${SKILLS[@]}" "${LEGACY_SKILLS[@]}"; do
    [ -d "$dir/$name" ] && return 0
  done
  return 1
}

has_legacy_flat_files() {
  local dir="$1" name
  for name in "${LEGACY_FILES[@]}"; do
    [ -f "$dir/$name" ] && ours "$dir/$name" && return 0
  done
  return 1
}

PYTHON=""
for candidate in python3 python; do
  if command -v "$candidate" >/dev/null 2>&1; then PYTHON="$candidate"; break; fi
done

# Reads and edits an opencode.json. Only strict JSON is rewritten: a file with
# comments (JSONC) would lose them, so it is reported for a manual edit.
#   legacy-entries FILE   list the "skills" entries of the previous installer
#   clean-entries FILE    remove them
#   denied FILE           describe the rules that deny the knot-server skills
#   allow FILE | remove FILE   make those rules admit knot-server-* / drop them
opencode_py() {
  "$PYTHON" - "$@" <<'PY'
import json, sys
from fnmatch import fnmatchcase

cmd, path = sys.argv[1], sys.argv[2]
SKILLS = ["knot-server-repos", "knot-server-ops", "knot-server-index"]
OURS = "knot-server-*"

try:
    with open(path, encoding="utf-8") as f:
        cfg = json.load(f)
except ValueError:
    print("not-strict-json")
    sys.exit(3)

def save():
    with open(path, "w", encoding="utf-8") as f:
        json.dump(cfg, f, indent=2, ensure_ascii=False)
        f.write("\n")

def legacy_keys():
    skills = cfg.get("skills")
    if not isinstance(skills, dict):
        return []
    return [k for k, v in skills.items()
            if k.startswith("knot-server-") and "knot-server-agent-skills" in json.dumps(v)]

# Current format: "permissions": [{"action", "resource", "effect"}], last match
# wins. Legacy format: "permission": {"skill": "deny" | {pattern: action}}.
def v2_rules():
    rules = cfg.get("permissions")
    return [r for r in rules if isinstance(r, dict) and r.get("action") == "skill"] \
        if isinstance(rules, list) else []

def v1_skill():
    perm = cfg.get("permission")
    return perm.get("skill") if isinstance(perm, dict) else None

def effect(skill):
    result = None
    v1 = v1_skill()
    if isinstance(v1, str):
        result = v1
    elif isinstance(v1, dict):
        for pattern, action in v1.items():
            if fnmatchcase(skill, pattern):
                result = action
    for r in v2_rules():
        if fnmatchcase(skill, str(r.get("resource", ""))):
            result = r.get("effect")
    return result

def denied():
    return [s for s in SKILLS if effect(s) == "deny"]

def deny_rules():
    out = []
    v1 = v1_skill()
    if v1 == "deny":
        out.append(('"permission": {"skill": "deny"}', False))
    elif isinstance(v1, dict):
        out += [('"permission.skill": {"%s": "deny"}' % p,
                 p.startswith("knot-server"))
                for p, a in v1.items() if a == "deny" and any(fnmatchcase(s, p) for s in SKILLS)]
    out += [(json.dumps(r), str(r.get("resource", "")).startswith("knot-server"))
            for r in v2_rules()
            if r.get("effect") == "deny"
            and any(fnmatchcase(s, str(r.get("resource", ""))) for s in SKILLS)]
    return out

def agent_denials():
    found = []
    for key, perm_key in (("agents", "permissions"), ("agent", "permission")):
        agents = cfg.get(key)
        if not isinstance(agents, dict):
            continue
        for name, agent in agents.items():
            text = json.dumps(agent.get(perm_key) if isinstance(agent, dict) else None)
            if '"deny"' in text and "skill" in text:
                found.append(name)
    return found

if cmd == "legacy-entries":
    keys = legacy_keys()
    print(", ".join(keys))
    sys.exit(0 if keys else 1)

if cmd == "clean-entries":
    keys = legacy_keys()
    for k in keys:
        del cfg["skills"][k]
    if keys and not cfg["skills"]:
        del cfg["skills"]
    if keys:
        save()
    print(", ".join(keys))
    sys.exit(0)

if cmd == "denied":
    agents = agent_denials()
    if not denied():
        if agents:
            print("agents:" + ",".join(agents))
        sys.exit(1)
    rules = deny_rules()
    for text, specific in rules:
        print(("specific " if specific else "broad ") + text)
    if agents:
        print("agents:" + ",".join(agents))
    sys.exit(0)

if cmd == "allow":
    for r in v2_rules():
        if r.get("resource") == OURS and r.get("effect") == "deny":
            r["effect"] = "allow"
    v1 = v1_skill()
    if v1 is not None and any(effect(s) == "deny" for s in SKILLS):
        if isinstance(v1, str):
            cfg["permission"]["skill"] = {"*": v1, OURS: "allow"}
        else:
            v1.pop(OURS, None)
            v1[OURS] = "allow"
    if denied():
        cfg.setdefault("permissions", []).append(
            {"action": "skill", "resource": OURS, "effect": "allow"})
    save()
elif cmd == "remove":
    if isinstance(cfg.get("permissions"), list):
        cfg["permissions"] = [
            r for r in cfg["permissions"]
            if not (isinstance(r, dict) and r.get("action") == "skill"
                    and r.get("effect") == "deny"
                    and str(r.get("resource", "")).startswith("knot-server"))]
    v1 = v1_skill()
    if isinstance(v1, dict):
        for p in [p for p, a in v1.items() if a == "deny" and p.startswith("knot-server")]:
            del v1[p]
    save()

still = denied()
if still:
    print("still denied by a broader rule: " + ", ".join(still))
PY
}

backup_of() { printf '%s.bak-%s' "$1" "$(date +%Y%m%d%H%M%S)"; }

# Whether an opencode.json registers skills from the previous installer.
opencode_has_legacy_entries() {
  [ -f "$1" ] && grep -qs 'knot-server-agent-skills' "$1"
}

# Remove the "skills" entries the previous installer added to an opencode.json
# (keys knot-server-* pointing into .knot-server-agent-skills). A stale entry
# would override the new skill of the same name.
clean_opencode_json() {
  local file="$1" backup keys
  [ -f "$file" ] && grep -qs 'knot-server-agent-skills' "$file" || return 0
  if [ -z "$PYTHON" ]; then
    say "  ! $file: remove the \"knot-server-*\" entries under \"skills\" by hand (python not found)"
    return 0
  fi
  if ! keys="$(opencode_py legacy-entries "$file")"; then
    [ "$keys" = "not-strict-json" ] \
      && say "  ! $file has comments: remove the \"knot-server-*\" entries under \"skills\" by hand"
    return 0
  fi
  if [ "$DRY_RUN" = 1 ]; then
    say "  (dry-run) remove from $file: $keys"
    return 0
  fi
  backup="$(backup_of "$file")"
  cp "$file" "$backup"
  opencode_py clean-entries "$file" >/dev/null
  say "  - removed from $file: $keys (backup: $backup)"
}

has_tty() { (exec </dev/tty) 2>/dev/null; }

# Ask the user, on the terminal even when the script is piped into bash. The
# answer is empty (keep) without a terminal.
ask() {
  local answer=""
  if [ -n "$PERMISSION_CHOICE" ]; then
    printf '%s' "$PERMISSION_CHOICE"
    return 0
  fi
  if has_tty; then
    printf '%s' "$1" >/dev/tty
    read -r answer </dev/tty || answer=""
  fi
  printf '%s' "$answer"
}

# OpenCode hides and refuses skills its permission rules deny. Offer to allow
# knot-server-* or to remove the knot-server-specific rule.
fix_opencode_permissions() {
  local file="$1" report rules line choice backup result specific=0
  [ -f "$file" ] || return 0
  [ -n "$PYTHON" ] || return 0
  report="$(opencode_py denied "$file")" || {
    case "$report" in
      agents:*) say "  ! $file: agent(s) ${report#agents:} have their own skill rules; check they allow knot-server-*" ;;
      not-strict-json) say "  ! $file has comments: check its skill permission rules by hand" ;;
    esac
    return 0
  }
  rules="$(printf '%s\n' "$report" | grep -v '^agents:' || true)"
  printf '%s\n' "$rules" | grep -q '^specific ' && specific=1

  say ""
  say "$file denies the knot-server skills, so OpenCode will not load them:"
  printf '%s\n' "$rules" | while IFS= read -r line; do say "    ${line#* }"; done
  case "$report" in *agents:*) say "  (agents with their own skill rules: ${report##*agents:})" ;; esac
  if [ "$DRY_RUN" = 1 ]; then
    say "  (dry-run) would ask whether to allow knot-server-* or remove the rule"
    return 0
  fi

  if [ -z "$PERMISSION_CHOICE" ] && has_tty; then
    say "  [a] allow knot-server-* (adapt the rule, or add an allow rule after it)"
    [ "$specific" = 1 ] && say "  [r] remove the knot-server rule"
    say "  [k] keep the rules as they are (default)"
  fi
  choice="$(ask "  Choice: ")"
  case "$choice" in
    a|A|allow) choice=allow ;;
    r|R|remove) if [ "$specific" = 1 ]; then choice=remove; else choice=keep; fi ;;
    *) choice=keep ;;
  esac
  if [ "$choice" = keep ]; then
    say "  kept; to change it later, re-run with --permissions allow (or remove)"
    return 0
  fi
  backup="$(backup_of "$file")"
  cp "$file" "$backup"
  result="$(opencode_py "$choice" "$file")"
  say "  updated $file ($choice, backup: $backup)"
  [ -n "$result" ] && say "  ! $result"
  return 0
}

remove_path() {
  if [ -e "$1" ]; then
    act rm -rf "$1"
    [ "$DRY_RUN" = 1 ] || say "  - removed $1"
  fi
}

# --- locations ---------------------------------------------------------------

SKILL_DIRS=(
  "$HOME/.agents/skills" "$HOME/.claude/skills" "$HOME/.config/opencode/skills"
  "$HOME/.gemini/skills" "./.agents/skills" "./.claude/skills" "./.opencode/skills"
)
OPENCODE_JSONS=(
  "$HOME/.config/opencode/opencode.json" "$HOME/.config/opencode/opencode.jsonc"
  "./opencode.json" "./opencode.jsonc"
)
LEGACY_COMMANDS=(
  "$HOME/.config/opencode/commands/index.md" "./.opencode/commands/index.md"
  "$HOME/.gemini/commands/index.toml" "./.gemini/commands/index.toml"
)

# Every directory that holds these skills now, or held the previous ones.
detect_installations() {
  local dir
  for dir in "${SKILL_DIRS[@]}"; do
    has_skill_dir "$dir" && add_target "$dir"
  done
  has_legacy_flat_files "$HOME/.agents/skills" && add_target "$HOME/.agents/skills"
  # The previous installer's OpenCode options registered skills in
  # opencode.json and the /index command; its Gemini option only the command.
  opencode_has_legacy_entries "$HOME/.config/opencode/opencode.json" \
    && add_target "$HOME/.config/opencode/skills"
  { [ -f "$HOME/.config/opencode/commands/index.md" ] && ours "$HOME/.config/opencode/commands/index.md"; } \
    && add_target "$HOME/.config/opencode/skills"
  { opencode_has_legacy_entries "./opencode.json" \
    || { [ -f "./.opencode/commands/index.md" ] && ours "./.opencode/commands/index.md"; }; } \
    && add_target "./.opencode/skills"
  { [ -f "$HOME/.gemini/commands/index.toml" ] && ours "$HOME/.gemini/commands/index.toml"; } \
    && add_target "$HOME/.agents/skills"
  return 0
}

# Remove everything the previous installer left, wherever it is.
remove_legacy() {
  local dir name path
  for dir in "${SKILL_DIRS[@]}"; do
    for name in "${LEGACY_SKILLS[@]}"; do
      remove_path "$dir/$name"
    done
  done
  for name in "${LEGACY_FILES[@]}"; do
    path="$HOME/.agents/skills/$name"
    [ -f "$path" ] && ours "$path" && remove_path "$path"
  done
  for path in "${LEGACY_COMMANDS[@]}"; do
    [ -f "$path" ] && ours "$path" && remove_path "$path"
  done
  for path in "${OPENCODE_JSONS[@]}"; do
    clean_opencode_json "$path"
  done
  path="./.knot-server-agent-skills"
  if [ -d "$path" ]; then
    if ours "$path" && [ -z "$(find "$path" -type f ! -name '*.md' ! -name '*.toml' 2>/dev/null)" ]; then
      remove_path "$path"
    else
      say "  ! $path holds other files: review and delete it by hand"
    fi
  fi
  return 0
}

# --- uninstall ---------------------------------------------------------------

if [ "$UNINSTALL" = 1 ]; then
  say "Removing the knot-server admin skills"
  for dir in "${SKILL_DIRS[@]}"; do
    for name in "${SKILLS[@]}"; do
      [ -f "$dir/$name/SKILL.md" ] && ours "$dir/$name/SKILL.md" && remove_path "$dir/$name"
    done
  done
  remove_legacy
  exit 0
fi

# --- targets -----------------------------------------------------------------

case "$MODE" in
  auto)
    detect_installations
    if [ "${#TARGETS[@]}" -gt 0 ]; then
      say "Upgrading the knot-server skills found in:"
      for t in "${TARGETS[@]}"; do say "  $t"; done
    else
      say "No previous installation found: installing a new one"
      add_target "$HOME/.agents/skills"
      [ "$CLAUDE" = 1 ] && add_target "$HOME/.claude/skills"
    fi
    ;;
  global)
    add_target "$HOME/.agents/skills"
    [ "$CLAUDE" = 1 ] && add_target "$HOME/.claude/skills"
    ;;
  project)
    add_target "./.agents/skills"
    [ "$CLAUDE" = 1 ] && add_target "./.claude/skills"
    ;;
  custom) add_target "$CUSTOM_DIR" ;;
esac

# --- fetch -------------------------------------------------------------------

# Prefer the skills of a local checkout when the script runs from one.
LOCAL_SRC=""
if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
  candidate="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/skills"
  [ -f "$candidate/${SKILLS[0]}/SKILL.md" ] && LOCAL_SRC="$candidate"
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
for name in "${SKILLS[@]}"; do
  mkdir -p "$TMP/$name"
  if [ -n "$LOCAL_SRC" ]; then
    cp "$LOCAL_SRC/$name/SKILL.md" "$TMP/$name/SKILL.md"
  elif ! curl -fsSL "$REPO_RAW/$REF/skills/$name/SKILL.md" -o "$TMP/$name/SKILL.md"; then
    echo "Could not download $name from $REPO_RAW/$REF" >&2
    exit 1
  fi
done
say "Source: ${LOCAL_SRC:-$REPO_RAW/$REF}"

# --- install -----------------------------------------------------------------

for dir in "${TARGETS[@]}"; do
  act mkdir -p "$dir"
  for name in "${SKILLS[@]}"; do
    if [ -d "$dir/$name" ]; then
      act rm -rf "${dir:?}/$name"
      verb=updated
    else
      verb=installed
    fi
    act cp -R "$TMP/$name" "$dir/$name"
    [ "$DRY_RUN" = 1 ] || say "  + $verb $dir/$name"
  done
done

remove_legacy

for path in "${OPENCODE_JSONS[@]}"; do
  fix_opencode_permissions "$path"
done

cat <<'DONE'

Done. Restart your agent so it picks up the skills:
  knot-server-repos  register, sync, delete repositories; webhooks; failure reasons
  knot-server-ops    health, progress, logs, metrics, stuck repos, /mcp check
  knot-server-index  register or re-index the current directory

For code search, callers and file outlines, connect your agent to knot-server's
MCP endpoint (POST /mcp); see the README section "MCP Endpoint".
DONE
