# @category: case
# @exit: 0
# @platform: any
set -- -v --name=x -o out file; while [ $# -gt 0 ]; do case $1 in -v) echo verbose;; --name=*) echo "name ${1#*=}";; -o) shift; echo "out $1";; -*) echo bad;; *) echo "arg $1";; esac; shift; done
