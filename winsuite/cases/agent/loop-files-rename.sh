# @category: agent
# @exit: 0
# @platform: any
touch a.txt b.txt; for f in *.txt; do mv "$f" "${f%.txt}.md"; done; ls
