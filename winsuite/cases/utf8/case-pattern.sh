# @category: utf8
# @exit: 0
# @platform: any
for w in 苹果 香蕉 apple; do case $w in 苹*) echo "$w 苹";; ?蕉) echo "$w 二字";; *) echo "$w 其他";; esac; done
