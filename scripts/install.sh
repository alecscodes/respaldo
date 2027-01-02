#!/bin/sh
# Installs `respaldo` for this user, without root: curl -fsSL https://backup.example.com/install | sh
# The server that sends this script fills in the two lines below.
set -eu
server='{{SERVER}}'
release_key='{{RELEASE_KEY}}' # the public half, in hex

fail() {
    echo "respaldo: $*" >&2
    exit 1
}

has() {
    command -v "$1" >/dev/null 2>&1
}

# download <path on the server> <file>
download() {
    if has curl; then
        curl -fsSL -o "$2" "$server/download/$1"
    else
        wget -q -O "$2" "$server/download/$1"
    fi || fail "cannot download $server/download/$1"
}

hash_of() {
    if has sha256sum; then
        sha256sum "$1"
    elif has shasum; then
        shasum -a 256 "$1"
    else
        openssl dgst -sha256 -r "$1"
    fi | cut -c 1-64
}

# The release key as openssl reads it: a fixed beginning, and then the 32 bytes.
write_key() {
    hex=302a300506032b6570032100$release_key
    while [ -n "$hex" ]; do
        rest=${hex#??}
        # shellcheck disable=SC2059 # the format is one byte
        printf "\\$(printf %03o "0x${hex%"$rest"}")"
        hex=$rest
    done
}

check_signature() {
    write_key >"$temporary/key"
    # Old versions, and the one of macOS, do not know this kind of key.
    if ! has openssl || ! openssl pkeyutl -help 2>&1 | grep -q rawin ||
        ! openssl pkey -pubin -inform DER -in "$temporary/key" -noout 2>/dev/null; then
        echo "The signature was not checked, because openssl is missing here or too old. The hash is checked."
        return
    fi
    openssl pkeyutl -verify -pubin -keyform DER -inkey "$temporary/key" -rawin \
        -in "$temporary/manifest.json" -sigfile "$temporary/manifest.sig" >/dev/null 2>&1 ||
        fail "the release key did not sign what the server offers. Nothing was installed"
}

# Puts the program into a folder, if programs may run there.
install_into() {
    mkdir -p "$1" 2>/dev/null && cp "$temporary/respaldo" "$1/respaldo.new" 2>/dev/null &&
        chmod 755 "$1/respaldo.new" && "$1/respaldo.new" --version >/dev/null 2>&1 &&
        mv -f "$1/respaldo.new" "$1/respaldo" && return
    rm -f "$1/respaldo.new" 2>/dev/null
    return 1
}

# In a function, so that a download of this script that stops halfway does nothing.
main() {
    has curl || has wget || fail "this needs curl or wget"
    has sha256sum || has shasum || has openssl || fail "this needs sha256sum, shasum or openssl"
    [ -n "${HOME:-}" ] || fail "the home folder is unknown"
    case "$(uname -s)" in
        Linux) system=linux ;;
        Darwin) system=macos ;;
        *) fail "there is no version for $(uname -s)" ;;
    esac
    case "$(uname -m)" in
        x86_64 | amd64) platform=$system-x86_64 ;;
        aarch64 | arm64) platform=$system-aarch64 ;;
        *) fail "there is no version for $(uname -m)" ;;
    esac

    temporary=$(mktemp -d)
    trap 'rm -rf "$temporary"' EXIT
    trap 'exit 1' HUP INT TERM
    download manifest.json "$temporary/manifest.json"
    download manifest.sig "$temporary/manifest.sig"
    check_signature
    text=$(tr -d ' \t\r\n' <"$temporary/manifest.json")
    version=$(printf %s "$text" | sed -n 's/.*"version":"\([0-9.]*\)".*/\1/p')
    file=$(printf %s "$text" | sed -n "s/.*\"$platform\":{\([^}]*\)}.*/\1/p")
    hash=$(printf %s "$file" | sed -n 's/.*"sha256":"\([0-9a-f]*\)".*/\1/p')
    case "$version-$hash" in -* | *-) fail "there is no version for $platform yet" ;; esac
    echo "Downloading respaldo $version..."
    download "$version/respaldo-$platform" "$temporary/respaldo"
    [ "$(hash_of "$temporary/respaldo")" = "$hash" ] || fail "the download is damaged. Nothing was installed"

    for folder in "${RESPALDO_FOLDER:-$HOME/.local/bin}" "$HOME/bin" "$HOME"; do
        if install_into "$folder"; then
            program=$folder/respaldo
            break
        fi
    done
    [ -n "${program:-}" ] || fail "no program may run in your home folder. Say another one with RESPALDO_FOLDER"
    echo "Installed respaldo $version in $program"
    case ":$PATH:" in
        *":$folder:"*) ;;
        *)
            case "${SHELL:-}" in */zsh) profile=.zprofile ;; *) profile=.profile ;; esac
            echo "To type only \`respaldo\`, add this line to the file ~/$profile, and sign in again:
export PATH=\"$folder:\$PATH\"" ;;
    esac

    if [ -f "$HOME/.config/respaldo/link.toml" ]; then
        echo "This machine is already linked to a server."
    elif (: </dev/tty) 2>/dev/null; then # what this script reads is the script itself
        "$program" terms
        "$program" link "$server" </dev/tty
        echo "
Now say what to back up: respaldo add"
    else
        echo "Read the terms with \`$program terms\`. If you accept them, go on with:
$program terms --accept && $program link $server"
    fi
}

main
