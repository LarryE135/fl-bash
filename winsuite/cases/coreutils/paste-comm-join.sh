# @category: coreutils
# @exit: 0
# @platform: any
printf '1\n2\n' > a; printf 'x\ny\n' > b; paste -d, a b; printf 'a\nb\nc\n' > p; printf 'b\nc\nd\n' > q; comm -12 p q
