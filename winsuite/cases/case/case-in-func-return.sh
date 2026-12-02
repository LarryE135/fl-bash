# @category: case
# @exit: 0
# @platform: any
k(){ case $1 in start) return 0;; stop) return 1;; *) return 2;; esac; }; for a in start stop x; do k $a; echo $?; done
