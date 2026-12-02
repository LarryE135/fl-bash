# @category: agent
# @exit: 0
# @platform: any
printf '1\n2\n3\n' > a; printf 'x\ny\n' > b; for f in a b; do echo "== $f =="; head -n 2 "$f"; done
