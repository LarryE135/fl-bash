# @category: agent
# @exit: 0
# @platform: any
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@x GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@x GIT_AUTHOR_DATE='2026-01-01T00:00:00Z' GIT_COMMITTER_DATE='2026-01-01T00:00:00Z'
git init -q -b main r && cd r && echo hi > f && git add f && git commit -qm init && git log --oneline | wc -l && git status --short && echo x >> f && git status --short && git diff --stat | tail -1
