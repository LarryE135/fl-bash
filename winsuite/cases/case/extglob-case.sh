# @category: case
# @exit: 2
# @platform: any
shopt -s extglob; for f in a.tar.gz b.zip c; do case $f in *.@(tar.gz|tgz)) echo tar;; *.zip) echo zip;; *) echo none;; esac; done
