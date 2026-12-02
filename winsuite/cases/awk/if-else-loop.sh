# @category: awk
# @exit: 0
# @platform: any
awk '{ if ($2 >= 30) t="old"; else t="young"; for (i=1;i<=2;i++) printf "%s%s", $i, (i<2?" ":"\n"); print " ->", t }' 
