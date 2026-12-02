# @category: case
# @exit: 0
# @platform: any
for x in y yes n no q; do case $x in y|yes) echo Y;; n|no) echo N;; *) echo ?;; esac; done
