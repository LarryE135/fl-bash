# @category: git：init、10 次提交、status/log/diff
# @needs: git
export GIT_AUTHOR_NAME=b GIT_AUTHOR_EMAIL=b@x GIT_COMMITTER_NAME=b GIT_COMMITTER_EMAIL=b@x
git init -q -b main r && cd r
for i in $(seq 1 10); do echo "v$i" > f$i.txt; git add f$i.txt; git commit -qm "c$i"; done
git status --short | wc -l; git log --oneline | wc -l; echo x >> f1.txt; git diff --stat | tail -1
