# @category: read
# @exit: 0
# @platform: any
exec 3< <(printf 'f1\nf2\n'); read -u 3 a; read -u 3 b; exec 3<&-; echo "$a $b"
