# @category: glob
# @exit: 0
# @platform: any
mkdir -p a/b/c; touch a/1.md a/b/2.md a/b/c/3.md; shopt -s globstar; echo **/*.md
