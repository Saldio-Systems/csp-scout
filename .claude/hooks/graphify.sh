#!/bin/sh
# Claude Code hooks for graphify (optional tooling). Every path exits 0 silently
# when graphify is not installed, so contributors without it are unaffected.
# Usage: graphify.sh start|stop
cd "${CLAUDE_PROJECT_DIR:-.}" || exit 0
graphify --help >/dev/null 2>&1 || exit 0
graph=graphify-out/graph.json

case "$1" in
start)
  # graphify is installed but this checkout has no graph yet: offer to build it.
  [ -f "$graph" ] && exit 0
  printf '%s\n' '{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"graphify is installed but this checkout has no graph (graphify-out/graph.json). Offer the user to build it with /graphify . and to run graphify hook install so commits keep it current."}}'
  ;;
stop)
  [ -f "$graph" ] || exit 0
  stamp=graphify-out/.refresh-stamp
  ref=$stamp
  [ -f "$ref" ] || ref=$graph
  code=0
  docs=
  # shortcut: only uncommitted files are checked; commits and checkouts are
  # covered by graphify's own git hooks (graphify hook install).
  changed=$(git status --porcelain --untracked-files=all 2>/dev/null | cut -c4- | sed 's/.* -> //')
  while IFS= read -r f; do
    [ -n "$f" ] || continue
    case "$f" in graphify-out/*|.agents/*) continue ;; esac
    if [ ! -e "$f" ]; then code=1; continue; fi
    [ "$f" -nt "$ref" ] || continue
    case "$f" in
      *.md|*.txt|*.html) docs="$docs $f" ;;
      *) code=1 ;;
    esac
  done <<EOF
$changed
EOF
  touch "$stamp"
  # Code: AST-only, incremental, no LLM. Detached so the turn is not held up.
  if [ "$code" = 1 ]; then
    nohup graphify update . >/dev/null 2>&1 </dev/null &
  fi
  # Docs need LLM extraction, which a hook cannot do: tell the user instead.
  if [ -n "$docs" ]; then
    printf '{"systemMessage":"graphify: docs changed (%s). Run /graphify . --update to refresh them in the graph."}\n' "${docs# }"
  fi
  ;;
esac
exit 0
