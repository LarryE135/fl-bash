# @category: cond
# @exit: 1
# @platform: any
for s in cat dog bird; do [[ $s =~ ^(cat|dog)$ ]] && echo "$s pet"; done
