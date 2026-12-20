#!/usr/bin/env bash
set -euo pipefail

REPO="${1:-CrossPaste/crosspaste-desktop}"
cd "$(dirname "$0")/../.."

# Contributors omitted by GitHub's /contributors API (e.g. co-authored commits
# with unlinked noreply emails). Kept here so future runs do not drop them.
EXTRA_LOGINS=(
  "Pandas886" # Co-authored-by in #4351
)

logins=()
while IFS= read -r login; do
  [ -n "$login" ] && logins+=("$login")
done < <(gh api "repos/${REPO}/contributors?per_page=100" --paginate --jq '.[] | select(.type == "User") | .login')

if [ ${#logins[@]} -eq 0 ]; then
  echo "No contributors found, aborting to avoid emptying the README section." >&2
  exit 1
fi

add_login_if_missing() {
  local candidate="$1"
  [ -n "$candidate" ] || return 0
  if ! grep -iFx -- "$candidate" >/dev/null <<< "$(printf '%s\n' "${logins[@]}")"; then
    logins+=("$candidate")
  fi
}

for login in "${EXTRA_LOGINS[@]+"${EXTRA_LOGINS[@]}"}"; do
  add_login_if_missing "$login"
done

add_login_if_missing "${ENSURE_LOGIN:-}"

html=""
for login in "${logins[@]}"; do
  html+="<a href=\"https://github.com/${login}\"><img src=\"https://wsrv.nl/?url=github.com/${login}.png&w=120&h=120&fit=cover&mask=circle&output=png\" width=\"60\" height=\"60\" alt=\"${login}\" /></a>&nbsp;"
done

shopt -s nullglob
for file in README.md README.*.md; do
  CONTRIBUTORS_HTML="$html" perl -0777 -pi -e \
    's/<!-- contributors -->.*?<!-- contributors -->/"<!-- contributors -->" . $ENV{CONTRIBUTORS_HTML} . "<!-- contributors -->"/se' \
    "$file"
done
