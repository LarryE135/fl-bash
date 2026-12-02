# @category: eval-source
# @exit: 0
# @platform: any
echo 'echo "args: $# $1"' > a.sh; source ./a.sh x y; set -- p; . ./a.sh
