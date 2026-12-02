# -*- coding: utf-8 -*-
"""UTF-8 与中文文件名（any，LC_ALL=C.UTF-8）；CRLF、Windows 路径互转、PATHEXT 与 .cmd/.bat（windows，预期手写）。"""
from gen import C

# ---------------------------------------------------------------- UTF-8 / 中文文件名
U = "utf8"
ut = [
    ("touch-ls", r'''touch 中文.txt 文件二.md; ls; echo *.txt; [ -f 中文.txt ] && echo ok'''),
    ("mkdir-cd", r'''mkdir 目录; cd 目录; basename "$PWD"; touch 里面; ls'''),
    ("write-read", r'''echo 你好，世界 > 文件; cat 文件; wc -c < 文件'''),
    ("length", r'''s=中文abc; echo ${#s}; t=😀x; echo ${#t}'''),
    ("substr", r'''s=一二三四五; echo ${s:1:2} ${s: -1} ${s:0:1}'''),
    ("replace", r'''s=你好你好; echo ${s/好/坏} ${s//好/!} ${s#你} ${s%好}'''),
    ("case-pattern", r'''for w in 苹果 香蕉 apple; do case $w in 苹*) echo "$w 苹";; ?蕉) echo "$w 二字";; *) echo "$w 其他";; esac; done'''),
    ("glob-chinese", r'''touch 报告1.txt 报告2.txt 总结.txt; echo 报告*.txt; echo ??.txt'''),
    ("sort-chinese", r'''printf '%s\n' 中 b 文 a | sort'''),
    ("grep-chinese", r'''printf '第一行\n第二行 error\n第三行\n' > 日志.log; grep -n error 日志.log; grep -c 行 日志.log'''),
    ("find-chinese", r'''mkdir -p 项目/子目录; touch 项目/子目录/说明.md 项目/a.md; find 项目 -name '*.md' | sort'''),
    ("sed-chinese", r'''echo 今天天气很好 | sed 's/天气/心情/'; echo 一,二,三 | sed 's/,/、/g' '''),
    ("awk-chinese", r'''printf '张三 90\n李四 85\n' | awk '{s+=$2; print $1} END{print "平均", s/NR}' '''),
    ("awk-length-utf8", r'''echo 中文ab | awk '{print length($0), substr($0, 2, 2)}' '''),
    ("read-chinese", r'''read a b <<< "名字 值"; echo "[$b][$a]"'''),
    ("array-chinese", r'''a=(甲 "乙 丙" 丁); echo ${#a[@]} "${a[1]}"; declare -A h=([键]=值); echo ${h[键]}'''),
    ("printf-q-utf8", r'''printf '%q\n' 中文 '中 文' '''),
    ("upper-lower-utf8", r'''s=éàü; echo ${s^^}; t=ÉÀ; echo ${t,,}'''),
    ("spaces-and-chinese", r'''touch "我的 文档.txt"; for f in *.txt; do echo "[$f]"; done; mv "我的 文档.txt" 新名.txt; ls'''),
    ("emoji-bytes", r'''echo -n 😀 | od -An -tx1 | tr -s ' '; echo -n 😀 | wc -c'''),
    ("regex-chinese", r'''[[ 订单号：12345 =~ ([0-9]+) ]] && echo ${BASH_REMATCH[1]}; [[ 中 =~ ^.$ ]] && echo one-char'''),
    ("xargs-chinese", r'''printf '甲\n乙\n' | xargs -I{} echo "项:{}"'''),
    ("heredoc-chinese-var", r'''名=x 2>/dev/null; n=张三; cat <<EOF
你好，$n！
EOF'''),
    ("cut-tr-bytes-safe", r'''echo '中,文,字' | cut -d, -f2; echo 'a中b' | tr -d 'ab' '''),
]
for n, s in ut:
    C(U, n, s)

# ---------------------------------------------------------------- CRLF（Windows）
CR = "crlf"
CMD_REF = "gitbash: MSYS 把 //c 改写成 /c 再交给 cmd，与 flash-sh 一致；若 Git Bash 设置了 MSYS_NO_PATHCONV=1 会不同"
cr = [
    ("read-strip-cr", r'''printf 'a\r\nb\r\n' > f; while read -r l; do printf '%s|' "${l%$'\r'}"; done < f; echo''', "a|b|\n"),
    ("read-keeps-cr", r'''printf 'k\r\n' > f; read -r x < f; echo ${#x}''', "2\n"),
    ("cmd-output-cr", r'''cmd //c echo hi | od -An -c | tr -s ' ' ''', " h i \\r \\n\n"),
    ("cmdsub-keeps-cr", r'''x=$(cmd //c echo hi); echo ${#x}''', "3\n"),
    ("tr-strip", r'''cmd //c echo hi | tr -d '\r' ''', "hi\n"),
    ("sed-strip", r'''printf 'a\r\nb\r\n' > f; sed 's/\r$//' f | od -An -c | tr -s ' ' ''', " a \\n b \\n\n"),
    ("wc-l", r'''printf 'a\r\nb\r\nc\r\n' | wc -l''', "3\n"),
    ("kv-config", r'''printf 'host=example\r\nport=80\r\n' > c.ini; while IFS='=' read -r k v; do v=${v%$'\r'}; echo "$k:[$v]"; done < c.ini''', "host:[example]\nport:[80]\n"),
    ("cat-preserves", r'''printf 'x\r\n' > f; cat f | od -An -c | tr -s ' ' ''', " x \\r \\n\n"),
    ("echo-no-cr", r'''echo plain > f; od -An -c f | tr -s ' ' ''', " p l a i n \\n\n"),
    ("grep-c-crlf-file", r'''printf 'one\r\ntwo\r\n' > f; grep -c o f''', "2\n"),
    ("bat-output-loop", r'''printf '@echo l1\r\n@echo l2\r\n' > two.bat; ./two.bat | while read -r l; do echo "[${l%$'\r'}]"; done''', "[l1]\n[l2]\n"),
]
for n, s, out in cr:
    C(CR, n, s, platform="windows", expect=(out, 0), refdiff=[CMD_REF] if "cmd //c" in s else None)

# ---------------------------------------------------------------- Windows 路径互转
W = "winpath"
wp = [
    ("cd-posix-drive", r'''cd /c/Windows && pwd | tr A-Z a-z''', "/c/windows\n"),
    ("cd-native-backslash", r'''cd 'C:\Windows\System32' && pwd | tr A-Z a-z''', "/c/windows/system32\n"),
    ("cd-native-forward", r'''cd C:/Windows && pwd | tr A-Z a-z''', "/c/windows\n"),
    ("test-posix-file", r'''test -f /c/Windows/System32/drivers/etc/hosts && echo yes''', "yes\n"),
    ("test-native-dir", r'''[ -d 'C:\Windows' ] && echo native-dir''', "native-dir\n"),
    ("pwd-no-backslash", r'''case $PWD in *\\*) echo has-backslash;; /*) echo posix;; *) echo other;; esac''', "posix\n"),
    ("ls-posix-dir", r'''ls /c/Windows/System32/drivers/etc | grep -ci '^hosts$' ''', "1\n"),
    ("tmp-roundtrip", r'''echo hi > /tmp/fsh-ws-$$.txt && cat /tmp/fsh-ws-$$.txt && rm /tmp/fsh-ws-$$.txt''', "hi\n"),
    ("string-convert", r'''p='C:\Windows\System32'; echo "${p//\\//}"; q=/c/Users/x; d=${q:1:1}; echo "${d^^}:${q:2}"''', "C:/Windows/System32\nC:/Users/x\n"),
    ("relative-backslash", r'''mkdir -p a/b; touch a/b/f; [ -f 'a\b\f' ] && echo bs-ok''', "bs-ok\n"),
    ("run-exe-posix-path", r'''/c/Windows/System32/cmd.exe //c echo ok | tr -d '\r' ''', "ok\n"),
    ("run-exe-native-path", r''''C:\Windows\System32\cmd.exe' //c echo ok2 | tr -d '\r' ''', "ok2\n"),
    ("cygpath-u", r'''cygpath -u 'C:\Windows\System32' ''', "/c/Windows/System32\n"),
    ("cygpath-w", r'''cygpath -w /c/Windows/System32''', "C:\\Windows\\System32\n"),
    ("cygpath-m", r'''cygpath -m /c/Windows''', "C:/Windows\n"),
    ("os-env", r'''echo $OS; [ -n "$SYSTEMROOT$SystemRoot" ] && echo has-systemroot''', "Windows_NT\nhas-systemroot\n"),
    ("dev-null", r'''echo x > /dev/null; cat /dev/null | wc -c; echo ok''', "0\nok\n"),
    ("drive-letter-upper", r'''cd /C/Windows 2>/dev/null && pwd | tr A-Z a-z || echo no-upper''', "/c/windows\n"),
]
for n, s, out in wp:
    C(W, n, s, platform="windows", expect=(out, 0))

# ---------------------------------------------------------------- PATHEXT 与 .cmd/.bat
PX = "pathext"
NOPX = "gitbash: MSYS bash 不按 PATHEXT 查找 .cmd/.bat，只认 .exe"
px = [
    ("run-cmd-direct", r'''printf '@echo cmd-ok %%1\r\n' > t.cmd; ./t.cmd arg | tr -d '\r' ''', "cmd-ok arg\n", None),
    ("run-bat-exitcode", r'''printf '@echo bat-ok\r\n@exit /b 3\r\n' > b.bat; ./b.bat | tr -d '\r'; ./b.bat >/dev/null; echo rc=$?''', "bat-ok\nrc=3\n", None),
    ("pathext-lookup-cmd", r'''printf '@echo found %%1\r\n' > hellocmd.cmd; PATH="$PWD:$PATH"; hellocmd x | tr -d '\r' ''', "found x\n", NOPX),
    ("pathext-lookup-bat", r'''printf '@exit /b 4\r\n' > hb.bat; PATH="$PWD:$PATH"; hb; echo rc=$?''', "rc=4\n", NOPX),
    ("command-v-cmd", r'''printf '@echo x\r\n' > cv.cmd; PATH="$PWD:$PATH"; command -v cv | sed 's#.*/##' | tr A-Z a-z''', "cv.cmd\n", NOPX),
    ("exe-without-suffix", r'''hostname > /dev/null && echo ok; whoami.exe > /dev/null && echo ok2''', "ok\nok2\n", None),
    ("pathext-env", r'''[ -n "$PATHEXT" ] && echo has; case ";${PATHEXT^^};" in *";.CMD;"*) echo cmd-in-pathext;; esac''', "has\ncmd-in-pathext\n", None),
    ("cmd-in-pipeline", r'''printf '@echo a\r\n@echo b\r\n' > ab.cmd; ./ab.cmd | tr -d '\r' | wc -l''', "2\n", None),
    ("cmd-in-cmdsub", r'''printf '@echo v=42\r\n' > v.cmd; x=$(./v.cmd); x=${x%$'\r'}; echo "${x#v=}"''', "42\n", None),
]
for n, s, out, rd in px:
    C(PX, n, s, platform="windows", expect=(out, 0), refdiff=rd)
