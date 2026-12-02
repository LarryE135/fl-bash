# @category: coreutils
# @exit: 0
# @platform: any
mkdir -p r/s; touch r/s/f; ln -s r/s/f lnk; [ -L lnk ] && echo link; readlink lnk; cat lnk; echo ok
