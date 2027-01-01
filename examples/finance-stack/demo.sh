#!/usr/bin/env bash
#
# Runs the whole finance stack and walks through it. Needs Docker with Compose
# v2.19 or newer; nothing else is installed on your machine.
#
#   ./demo.sh        build, start from a clean state, run every step
#   ./demo.sh down   stop everything and delete the demo's data
#
# It stops with a non-zero exit code if any step does not go as described.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

EMAIL="jane.doe@example.com"
IBAN="GB33BUKB20201555555555"

step() { printf '\n\033[1m== %s\033[0m\n' "$*"; }
fail() { printf '\nFAILED: %s\n' "$*" >&2; exit 1; }

# ask <call> <expected decision>: the agent sends one call through mpl.
ask() {
    ANSWER="$(docker compose --progress quiet run --rm --no-deps -T agent "$1")" || fail "call '$1' got no answer"
    printf '%s\n' "$ANSWER"
    grep -q "^decision:   $2\$" <<<"$ANSWER" || fail "call '$1' should have been $2"
}

# closegate's CLI, as the human who signs off.
toolgate() {
    docker compose exec -T -e CLOSEGATE_ACTOR_ID=human:controller closegate-engine \
        uv run --no-sync closegate-engine toolgate "$@"
}

# no_personal_data <service> <directory> <file>: what it stored about the calls
# holds neither value. <file> has to be there, so an empty or stopped service does
# not pass.
no_personal_data() {
    local status=0
    docker compose exec -T "$1" grep -q post_journal_entry "$2/$3" || fail "$1 stored nothing in $2/$3"
    docker compose exec -T "$1" grep -rqF -e "$EMAIL" -e "$IBAN" "$2" || status=$?
    case "$status" in
    0) fail "$1 stored the email address or the IBAN in clear" ;;
    1) echo "$1: searched $2, no email address and no IBAN" ;;
    *) fail "could not search $2 in $1" ;;
    esac
}

in_mpl() { docker compose exec -T mpl-proxy "$@"; }

case "${1:-run}" in
run) ;;
down) exec docker compose --profile tools down --volumes --remove-orphans ;;
*) echo "usage: $0 [down]" >&2; exit 2 ;;
esac

step "Building and starting the stack (the first build takes several minutes)"
docker compose --profile tools build
docker compose --profile tools down --volumes --remove-orphans
docker compose up --detach --wait

step "1. A small entry: allowed"
ask small allowed

step "2. A large entry: held for a human (over closegate's USD 10,000 threshold)"
ask large held
REQUEST_ID="$(grep -o 'tcr_[0-9A-Za-z_-]*' <<<"$ANSWER" | head -n 1)"
[ -n "$REQUEST_ID" ] || fail "closegate gave no request id"

step "3. An entry with an email address and an IBAN: allowed, and redacted where it is stored"
ask personal allowed

step "4. A human approves the held entry with closegate's CLI"
toolgate approve "$REQUEST_ID" --rationale "Matches the approved refit budget"

step "5. The agent sends the same large entry again: posted"
ask large allowed

step "6. What the ledger received"
docker compose logs --no-log-prefix ledger-mcp | grep "tools/call"
[ "$(docker compose logs --no-log-prefix ledger-mcp | grep -c 'tools/call')" -eq 3 ] \
    || fail "the ledger should have received exactly three calls"

step "7. What mpl and regulus stored about call 3"
in_mpl sh -c 'grep -h "<EMAIL_1>.*<IBAN_1>" /app/.mpl/proofs/*.json' ||
    fail "no proof record holds the redacted memo"
no_personal_data mpl-proxy /app/.mpl qom/qom_events.jsonl
no_personal_data regulus-server /data audit.jsonl

step "8. regulog checks the stored records"
RECORDS="$(docker compose --progress quiet run --rm --no-deps -T regulog verify-record /mpl-data/proofs)" ||
    fail "regulog found a bad record"
printf '%s\n' "$RECORDS"
grep -q "^4 total: 4 valid" <<<"$RECORDS" || fail "there should be four valid records"

step "9. mpl checks the same records"
in_mpl sh -c 'for record in /app/.mpl/proofs/*.json; do mpl verify-record "$record" || exit 1; done'

step "Done. The stack is still running; README.md has a few things to try. Stop it with ./demo.sh down"
