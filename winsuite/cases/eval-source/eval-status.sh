# @category: eval-source
# @exit: 3
# @platform: any
eval false; echo $?; eval 'exit 3' || true; echo unreachable
