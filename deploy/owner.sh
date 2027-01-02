#!/bin/sh
# What only the owner of the server may do, such as `owner POST alex.site/12/delete`. See docs/panel-socket.md.
set -eu
method=$1 path=$2
shift 2
exec curl -sS --fail-with-body --unix-socket /data/admin/socket -X "$method" "http://vault/$path" \
    ${1:+-H "content-type: application/json" -d "$1"}
