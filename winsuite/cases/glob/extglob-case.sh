# @category: glob
# @exit: 2
# @platform: any
shopt -s extglob; for w in abc aaa ab1; do case $w in +(a)) echo "$w all-a";; *([a-c])) echo "$w abc";; *) echo "$w other";; esac; done
