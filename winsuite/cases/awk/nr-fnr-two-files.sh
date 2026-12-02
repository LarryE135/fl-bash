# @category: awk
# @exit: 0
# @platform: any
printf 'k1 v1\nk2 v2\n' > a; printf 'k2\nk1\nk3\n' > b; awk 'NR==FNR{m[$1]=$2; next} {print $1, ($1 in m ? m[$1] : "none")}' a b
