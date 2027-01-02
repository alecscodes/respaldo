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
    sed -n "s/^$1=//p" .env 2>/dev/null || true # nothing before the first start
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

# Everything that is missing at once, before the questions and a long build.
missing=
need() {
    echo "setup: $*" >&2
    missing=yes
}
if ! docker compose up --help 2>/dev/null | grep -q -e --wait-timeout; then
    need "Docker with a current Compose is not installed: https://docs.docker.com/engine/install/"
elif ! problem=$(docker ps 2>&1 >/dev/null); then
    need "Docker does not answer: $problem
  Start it, or let this user use it: https://docs.docker.com/engine/install/linux-postinstall/"
fi
if command -v ss >/dev/null && [ -z "$(RESPALDO_URL=$url docker compose ps --quiet web 2>/dev/null)" ]; then
    for name in HTTP:80 HTTPS:443; do
        address=$(value "RESPALDO_${name%:*}")
        port=${address##*:}
        port=${port:-${name#*:}}
        user=$(ss -Hltnp "sport = :$port")
        [ -z "$user" ] || need "another program uses the port $port. Stop it, or if it is your own proxy, see .env.example
$user"
    done
fi
[ -z "$missing" ] || fail "nothing was changed. Run this again when that is solved"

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
if [ ! -f release.pem ] && [ "$(value RESPALDO_OFFICIAL)" = no ]; then
    fail "this server has an image that was built here, but its key, release.pem, is gone. Put it back from your copy"
fi
if [ ! -f release.pem ] && docker compose pull --quiet; then
    set_value RESPALDO_OFFICIAL yes
else
    if [ ! -f release.pem ]; then
        [ -z "$copy$(value RESPALDO_OFFICIAL)" ] ||
            fail "the image cannot be downloaded now, try again later. If the server had a release.pem, put it here"
        openssl genpkey -algorithm ed25519 -out release.pem || {
            rm -f release.pem
            fail "a build needs openssl 1.1.1 or newer. Install it, and run this again"
        }
    fi
    memory=$(docker info --format '{{.MemTotal}}')
    [ "$memory" -ge 3500000000 ] || # a machine that is sold with 4 GB has a little less
        echo "Attention: the build needs 4 GB of memory, and here are $((memory / 1000000)) MB. It may stop halfway."
    free=$(df -Pk "$(docker info --format '{{.DockerRootDir}}')" 2>/dev/null | awk 'NR == 2 { print $4 }')
    [ "${free:-10000000}" -ge 10000000 ] || # unknown where Docker runs in a virtual machine, as on a Mac
        echo "Attention: the build needs 10 GB of disk, and only $((free / 1000000)) GB are free. It may stop halfway."
    echo "Building the image here. This takes 10 to 30 minutes."
    docker compose build
    set_value RESPALDO_OFFICIAL no
fi
if [ -n "$copy" ]; then
    if [ -f offsite.key ]; then # of the user that the SFTP server knows
        docker compose run --rm -T --entrypoint sh vault -c 'umask 077 && cat >/settings/offsite.key' <offsite.key
    fi
    docker compose run --rm --env RESPALDO_RECOVERY_PASSWORD --env AWS_ACCESS_KEY_ID --env AWS_SECRET_ACCESS_KEY \
        --env AWS_DEFAULT_REGION --env B2_ACCOUNT_ID --env B2_ACCOUNT_KEY vault --recover "$copy"
fi
docker compose up --detach --wait --wait-timeout 300 --remove-orphans ||
    fail "the server did not start. The reason is in: docker compose logs --tail 100"
echo "
Respaldo runs at $url"
code=$(docker compose exec panel respaldo-panel setup:code)
[ -z "$code" ] || echo "Open $url/setup and make the first account with this code: $code"
