#!/bin/sh
# Starts a Respaldo server here: ./setup.sh https://backup.example.com
# Safe to run again, also to update: git pull && ./setup.sh
# Puts back a server that is lost: ./setup.sh https://backup.example.com --recover <address of the off-site copy>
set -eu
umask 077 # .env and release.pem are nobody else's business
cd "$(dirname "$0")"

fail() {
    echo "setup: $*" >&2
    exit 1
}

# set_value <name> <value>: in .env
set_value() {
    { grep -sv "^$1=" .env || true; } >.env.new
    echo "$1=$2" >>.env.new
    mv .env.new .env
}

value() {
    sed -n "s/^$1=//p" .env 2>/dev/null
}

url=${1:-$(value RESPALDO_URL)}
host=${url#http*://}
case $host in
    "$url" | *[!a-zA-Z0-9.:-]*) fail "say the address of the server, without a path: ./setup.sh https://backup.example.com" ;;
    *:*) [ -n "$(value RESPALDO_SITE)" ] || fail "an address with a port needs a proxy of your own, see .env.example" ;;
esac
copy=
if [ $# -gt 1 ]; then
    [ "$2" = --recover ] && copy=${3:?say the address of the off-site copy after --recover}
    [ -n "$copy" ] || fail "unknown: $2"
    [ -n "${RESPALDO_RECOVERY_PASSWORD-}" ] || fail "RESPALDO_RECOVERY_PASSWORD is empty. The recovery kit says what it is"
fi
docker compose version >/dev/null 2>&1 || fail "this needs Docker with Compose: https://docs.docker.com/engine/install/"

if [ "$(value RESPALDO_ACCEPT_TERMS)" != yes ]; then
    cat LICENSE DISCLAIMER.md
    printf '\nIf you have read them, have checked the code and accept them, type "I agree": '
    read -r answer
    [ "$answer" = "I agree" ] || fail "nothing was started"
    set_value RESPALDO_ACCEPT_TERMS yes
fi
set_value RESPALDO_URL "$url"

# The official image, or one that is built here. Machines only take updates that are signed with the key that they
# know, so whoever has built one with a key of their own goes on with that.
if [ ! -f release.pem ] && docker compose pull --quiet; then
    set_value RESPALDO_OFFICIAL yes
else
    if [ ! -f release.pem ]; then
        # The images are those of a server that is older than this line in .env, or was started without this script.
        [ -z "$copy$(value RESPALDO_OFFICIAL)$(docker compose images --quiet)" ] ||
            fail "the image cannot be downloaded now, try again later. If the server had a release.pem, put it here"
        openssl genpkey -algorithm ed25519 -out release.pem
    fi
    echo "Building the image here. This takes 10 to 30 minutes."
    docker compose build
fi
if [ -n "$copy" ]; then
    if [ -f offsite.key ]; then # of the user that the SFTP server knows
        docker compose run --rm -T --entrypoint sh vault -c 'umask 077 && cat >/settings/offsite.key' <offsite.key
    fi
    docker compose run --rm --env RESPALDO_RECOVERY_PASSWORD --env AWS_ACCESS_KEY_ID --env AWS_SECRET_ACCESS_KEY \
        --env AWS_DEFAULT_REGION --env B2_ACCOUNT_ID --env B2_ACCOUNT_KEY vault --recover "$copy"
fi
docker compose up --detach --wait --remove-orphans
echo "
Respaldo runs at $url"
code=$(docker compose exec panel respaldo-panel setup:code)
[ -z "$code" ] || echo "Open $url/setup and make the first account with this code: $code"
