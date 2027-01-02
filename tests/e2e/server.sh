#!/bin/sh
# The way of docs/install.md, on this machine: the server with Docker, the program over HTTPS, a backup, a restore,
# and then everything back after the server is lost. It uses the ports 80 and 443, and its own Docker project.
set -eu
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
export RESPALDO_VERSION=test COMPOSE_PROJECT_NAME=respaldo-test COMPOSE_FILE=compose.yaml:tests/e2e/copy.yaml RESPALDO_TEST_COPY="$work/copy"
mkdir -m 777 "$RESPALDO_TEST_COPY"
if [ -e .env ] || [ -e release.pem ]; then echo "there is already a server in this folder" >&2; exit 1; fi
finish() {
    result=$?
    [ $result = 0 ] || docker compose logs --no-color --tail 50
    docker compose down --volumes 2>/dev/null
    rm -f .env release.pem
    exit $result
}
trap finish EXIT

ok() {
    echo "ok: $1"
}
owner() {
    docker compose exec -T vault owner "$@"
}
# Caddy signs the certificate for `localhost` itself.
believe() {
    docker compose cp web:/certificates/caddy/pki/authorities/local/root.crt "$work/ca.crt" 2>/dev/null
}

if ./setup.sh 2>"$work/address.txt"; then exit 1; fi
grep -q "say the address" "$work/address.txt"
# missing <what `docker` does here> <text>...: everything that is missing is said, and nothing is changed.
missing() {
    printf '#!/bin/sh\n%s\n' "$1" >"$work/fake/docker"
    shift
    if PATH="$work/fake:$PATH" ./setup.sh https://localhost </dev/null 2>"$work/missing.txt"; then exit 1; fi
    for text in "$@" "the port 18080" "nothing was changed"; do grep -q "$text" "$work/missing.txt"; done
    [ "$(cat .env)" = RESPALDO_HTTP=127.0.0.1:18080 ]
}
mkdir "$work/fake"
install -m 755 /dev/null "$work/fake/docker"
echo RESPALDO_HTTP=127.0.0.1:18080 >.env
python3 -m http.server --bind 127.0.0.1 18080 >/dev/null 2>&1 &
until ss -Hltn "sport = :18080" | grep -q .; do sleep 0.1; done
missing 'exit 127' "is not installed"
missing 'case "$*" in *--help) echo --wait-timeout ;; *) echo "no daemon" >&2; exit 1 ;; esac' "does not answer: no daemon"
kill $!
rm .env
ok "it says at once what is missing, and changes nothing"
if ./setup.sh https://localhost </dev/null >/dev/null 2>&1; then exit 1; fi
printf 'RESPALDO_ACCEPT_TERMS=yes\nRESPALDO_OFFICIAL=yes\n' >.env
if ./setup.sh https://localhost 2>"$work/official.txt"; then exit 1; fi
grep "the image cannot be downloaded" "$work/official.txt"
[ ! -e release.pem ]
rm .env
[ -z "$(docker compose ps --quiet)" ]
ok "nothing starts before the terms are accepted, or with a new key when there was an official image"
echo "I agree" | ./setup.sh https://localhost | tee "$work/setup.txt"
grep -q "with this code: ..*" "$work/setup.txt"
[ "$(stat -c %a .env release.pem | sort -u)" = 600 ]
ok "the server runs, and shows how to go on"
if ./setup.sh https://localhost:8443; then exit 1; fi
mv release.pem "$work/release.pem"
if RESPALDO_RECOVERY_PASSWORD=x ./setup.sh https://localhost --recover /copy/respaldo; then exit 1; fi
# Also when there is an official image by now.
# shellcheck disable=SC2016 # for the other shell
printf '#!/bin/sh\ncase "$*" in "compose pull"*) ;; *) exec %s "$@" ;; esac\n' "$(command -v docker)" >"$work/fake/docker"
if PATH="$work/fake:$PATH" ./setup.sh 2>"$work/key.txt"; then exit 1; fi
grep "its key, release.pem, is gone" "$work/key.txt"
grep -x RESPALDO_OFFICIAL=no .env
[ ! -e release.pem ]
mv "$work/release.pem" release.pem
ok "it never goes on with a key that the machines do not know"

export HOME="$work/home" CURL_CA_BUNDLE="$work/ca.crt" SSL_CERT_FILE="$work/ca.crt" PATH="$work/home/.local/bin:$PATH"
mkdir -p "$HOME/site"
echo "hello" >"$HOME/site/index.html"
believe
curl -fsS https://localhost/ | grep -q Respaldo
ok "the panel is there"
curl -fsSL https://localhost/install | sh
respaldo terms --accept
respaldo link https://localhost >"$work/link.txt" 2>&1 &
# The whole line, because a part of the fingerprint can look the same.
until code=$(grep -xE ' *[A-Z2-9]{4}-[A-Z2-9]{4}' "$work/link.txt"); do sleep 1; done
owner POST "links/$(echo "$code" | tr -d ' -')" '{"machine": "me.test", "apps": []}'
wait $!
ok "the machine is linked"
respaldo add site --path "$HOME/site" --no-cron
respaldo now site
respaldo restore site --target "$work/restored"
diff -r "$HOME/site" "$work/restored$HOME/site"
ok "a backup comes back as it was"

key() {
    docker compose exec -T panel sha256sum /panel/key
}
docker compose exec -T panel respaldo-panel panel:copy
key=$(key)
owner PUT offsite '{"repository": "/copy/respaldo", "environment": {}}'
until owner GET overview | grep -q '"last_ms":[0-9]'; do sleep 1; done
RESPALDO_RECOVERY_PASSWORD=$(owner GET offsite/kit | sed 's/.*"password":"\([^"]*\)".*/\1/')
export RESPALDO_RECOVERY_PASSWORD
docker compose down --volumes
./setup.sh https://localhost --recover /copy/respaldo
[ "$(key)" = "$key" ]
believe
rm -r "$work/restored"
respaldo restore site --target "$work/restored"
diff -r "$HOME/site" "$work/restored$HOME/site"
ok "a new server has the backups of the lost one, and the accounts of its panel"
echo "changed" >"$HOME/site/index.html"
respaldo now site
respaldo list site
[ "$(owner GET me.site | grep -o '"number":' | wc -l)" = 2 ]
ok "and the machine goes on by itself"
docker compose stop vault
docker compose run --rm --entrypoint rm vault -r /copy/respaldo # it belongs to the user of the vault
rm -r "$work"
