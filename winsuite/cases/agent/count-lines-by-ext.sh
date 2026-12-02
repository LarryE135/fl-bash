# @category: agent
# @exit: 0
# @platform: any
mkdir -p p; printf 'a\nb\n' > p/x.py; printf 'c\n' > p/y.py; printf 'd\n' > p/z.js; find p -name '*.py' | sort | xargs wc -l
