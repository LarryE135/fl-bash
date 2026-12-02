# @category: agent
# @exit: 0
# @platform: any
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@x GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@x
git init -q -b main r && cd r && git commit -q --allow-empty -m a && git branch feat && git branch --list | sed 's/^[* ] //' 
