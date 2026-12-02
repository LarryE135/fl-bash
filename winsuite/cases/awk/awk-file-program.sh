# @category: awk
# @exit: 0
# @platform: any
printf '{ n++ }\nEND { print n " lines" }\n' > p.awk; awk -f p.awk
