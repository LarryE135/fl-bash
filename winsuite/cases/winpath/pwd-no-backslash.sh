# @category: winpath
# @exit: 0
# @platform: windows
case $PWD in *\\*) echo has-backslash;; /*) echo posix;; *) echo other;; esac
