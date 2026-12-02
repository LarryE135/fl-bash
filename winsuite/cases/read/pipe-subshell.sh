# @category: read
# @exit: 0
# @platform: any
echo piped | read x; echo "[$x]"; shopt -s lastpipe; set +m; echo piped | read y; echo "[$y]"
