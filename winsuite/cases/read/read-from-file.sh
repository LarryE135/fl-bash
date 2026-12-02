# @category: read
# @exit: 0
# @platform: any
printf 'L1\nL2\n' > f.txt; { read a; read b; } < f.txt; echo "$b $a"
