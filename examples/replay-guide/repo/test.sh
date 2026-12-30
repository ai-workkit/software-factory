#!/bin/sh
set -eu
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
printf 'apple 1000 3\npear 500 2\n' > "$tmp"
test "$(sh bin/total.sh "$tmp")" = 4000
