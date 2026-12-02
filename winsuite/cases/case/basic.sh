# @category: case
# @exit: 0
# @platform: any
for x in apple Banana 42 ""; do case $x in a*) echo "$x: a";; [A-Z]*) echo "$x: upper";; *[0-9]*) echo "$x: num";; "") echo empty;; esac; done
