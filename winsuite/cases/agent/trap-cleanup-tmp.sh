# @category: agent
# @exit: 0
# @platform: any
tmp=$(mktemp -d); trap 'rm -rf "$tmp"; echo cleaned' EXIT; touch "$tmp/x"; ls "$tmp"
