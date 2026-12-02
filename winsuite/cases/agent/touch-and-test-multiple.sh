# @category: agent
# @exit: 0
# @platform: any
touch f1 f2; for f in f1 f2 f3; do [[ -e $f ]] && echo "$f ok" || echo "$f missing"; done
