# @category: case
# @exit: 0
# @platform: any
pat='*.log'; for f in a.log b.txt; do case $f in $pat) echo "$f log";; *) echo "$f other";; esac; done
