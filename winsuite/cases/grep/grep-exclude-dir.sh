# @category: grep
# @exit: 0
# @platform: any
mkdir -p w/node_modules w/src; echo k > w/node_modules/x; echo k > w/src/y; grep -r --exclude-dir=node_modules -l k w
