# @category: grep
# @exit: 0
# @platform: any
mkdir -p r; echo x > r/a.py; echo x > r/b.js; grep -r --include='*.py' -l x r
