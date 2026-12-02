# -*- coding: utf-8 -*-
"""工具题：awk / sed / grep / find / xargs / 大输出 / diff / agent 常写片段。
预期输出由 GNU bash 5.2 + gawk + GNU sed/grep/findutils 生成（Git Bash 自带的也是这几样）。"""
from gen import C

DATA = "alice 30 paris\nbob 25 oslo\ncarol 35 rome\ndave 25 paris\n"
CSV = "name,qty,price\napple,3,1.50\npear,10,0.25\nfig,7,2.00\n"
LOG = ("2026-11-01 INFO start\n2026-11-01 WARN disk 80%\n2026-11-02 ERROR failed id=17\n"
       "2026-11-02 INFO retry\n2026-11-03 ERROR failed id=42\n2026-11-03 INFO done\n")

# ---------------------------------------------------------------- awk
AW = "awk"
aw = [
    ("print-fields", r'''awk '{print $1, $3}' ''', DATA),
    ("nf-nr", r'''awk '{print NR": "NF" "$NF}' ''', DATA),
    ("sum", r'''awk '{s+=$2} END{print s, s/NR}' ''', DATA),
    ("filter", r'''awk '$2 > 26' ''', DATA),
    ("regex-match", r'''awk '/ERROR/ {print $NF}' ''', LOG),
    ("fs-option", r'''awk -F, 'NR>1 {t+=$2*$3} END{printf "%.2f\n", t}' ''', CSV),
    ("fs-var", r'''awk 'BEGIN{FS=","; OFS="|"} {$1=$1; print}' ''', CSV),
    ("v-option", r'''awk -v n=2 -v s=x 'NR==n {print s $0}' ''', DATA),
    ("assoc-count", r'''awk '{c[$2]++} END{for (k in c) print k, c[k]}' | sort''', DATA),
    ("printf", r'''awk '{printf "%-6s|%4d|%s\n", $1, $2, toupper($3)}' ''', DATA),
    ("begin-only", r'''awk 'BEGIN{print 1+2, 7/2, 2^10, 10%3; x="a" "b"; print x, length(x)}' '''),
    ("string-funcs", r'''awk 'BEGIN{s="Hello World"; print substr(s,1,5), index(s,"World"), tolower(s), length(s)}' '''),
    ("split", r'''awk 'BEGIN{n=split("a:b:c", arr, ":"); print n, arr[1], arr[3]}' '''),
    ("sub-gsub", r'''awk '{gsub(/a/, "A"); sub(/[0-9]+/, "<&>"); print}' ''', DATA),
    ("match-rstart", r'''awk 'BEGIN{if (match("foo123bar", /[0-9]+/)) print RSTART, RLENGTH}' '''),
    ("nr-fnr-two-files", r'''printf 'k1 v1\nk2 v2\n' > a; printf 'k2\nk1\nk3\n' > b; awk 'NR==FNR{m[$1]=$2; next} {print $1, ($1 in m ? m[$1] : "none")}' a b'''),
    ("uniq-idiom", r'''awk '!seen[$2]++' ''', DATA),
    ("last-line", r'''awk 'END{print $0}' ''', DATA),
    ("range-pattern", r'''awk '/bob/,/carol/' ''', DATA),
    ("ofs-rebuild", r'''awk -v OFS=- '{$2=$2*2; print}' ''', DATA),
    ("if-else-loop", r'''awk '{ if ($2 >= 30) t="old"; else t="young"; for (i=1;i<=2;i++) printf "%s%s", $i, (i<2?" ":"\n"); print " ->", t }' ''', DATA),
    ("while-do", r'''awk 'BEGIN{i=0; while (i<3) {printf "%d ", i; i++}; do {j++} while (j<5); print "j=" j}' '''),
    ("next-exit", r'''awk 'NR==2{next} NR==4{exit} {print NR}' ''', DATA),
    ("exit-code", r'''awk 'BEGIN{exit 3}'; echo rc=$?'''),
    ("getline-var", r'''printf 'a\nb\nc\n' | awk 'NR==1{getline x; print "cur=" $0, "next=" x}' '''),
    ("print-redirect", r'''awk '{print $1 > "names.txt"} END{close("names.txt")}' && cat names.txt''', DATA),
    ("ternary-concat", r'''awk 'BEGIN{for (i=1;i<=5;i++) s = s (i%2 ? "o" : "e"); print s}' '''),
    ("number-formats", r'''awk 'BEGIN{print 0.1+0.2; print 1e6; print 1/3; print 100000000; print 3.0; x=017; print x+0}' '''),
    ("string-num-compare", r'''awk 'BEGIN{print ("10" < "9"), (10 < 9); a="10"; b=9; print (a<b)}' '''),
    ("field-assign-nf", r'''echo "a b c d" | awk '{NF=2; print; $5="e"; print; print NF}' '''),
    ("multi-char-fs", r'''echo "a::b::c" | awk -F'::' '{print $2, NF}' '''),
    ("regex-fs", r'''echo "a1b22c333d" | awk -F'[0-9]+' '{print $1 $2 $3 $4, NF}' '''),
    ("rs-paragraph", r'''printf 'a\nb\n\nc\nd\n' | awk 'BEGIN{RS=""} {print NR": "$1"+"$2}' '''),
    ("printf-formats", r'''awk 'BEGIN{printf "%5.2f|%-5s|%05d|%x|%c|%e\n", 3.14159, "ab", 42, 255, 65, 1234.5}' '''),
    ("functions", r'''awk 'function max(a,b){return a>b?a:b} function fact(n){return n<=1?1:n*fact(n-1)} BEGIN{print max(3,7), fact(10)}' '''),
    ("int-sqrt-math", r'''awk 'BEGIN{print int(3.9), int(-3.9), sqrt(16), exp(0), log(1), sin(0), 7%3}' '''),
    ("delete-in", r'''awk 'BEGIN{a["x"]=1; a["y"]=2; delete a["x"]; print ("x" in a), ("y" in a), length(a)}' '''),
    ("csv-header-map", r'''awk -F, 'NR==1{for(i=1;i<=NF;i++) h[$i]=i; next} {print $h["name"], $h["price"]}' ''', CSV),
    ("tail-sum-pipe", r'''seq 1 100 | awk '{s+=$1} END{print s}' '''),
    ("toupper-pipe", r'''printf 'x y\n' | awk '{print toupper($0)}' | awk '{print length($0)}' '''),
    ("sprintf-substr-loop", r'''awk 'BEGIN{for(i=1;i<=3;i++){s=sprintf("%s[%02d]", s, i)}; print s, substr(s, 5)}' '''),
    ("uninit-vars", r'''awk 'BEGIN{print x+0, "[" x "]", length(y)}' '''),
    ("dollar-zero-modify", r'''echo "a b" | awk '{$0="x y z"; print NF, $3}' '''),
    ("utf8-length", r'''echo "中文ab" | awk '{print length($0)}' '''),
    ("awk-file-program", r'''printf '{ n++ }\nEND { print n " lines" }\n' > p.awk; awk -f p.awk''', DATA),
    ("environ", r'''FOO=bar awk 'BEGIN{print ENVIRON["FOO"]}' '''),
    ("regex-dynamic", r'''awk -v re='^[bc]' '$1 ~ re {print $1}' ''', DATA),
    ("not-match", r'''awk '$3 !~ /paris/ {print $1}' ''', DATA),
    ("compound-pattern", r'''awk '$2==25 && $3=="paris" || $1=="carol"' ''', DATA),
    ("print-no-args", r'''awk 'NR<=2{print}' ''', DATA),
    ("getline-file", r'''printf 'one\ntwo\n' > f; awk 'BEGIN{while ((getline line < "f") > 0) n++; print n, line}' '''),
    ("ofmt-convfmt", r'''awk 'BEGIN{x=3.14159265; print x; OFMT="%.2f"; print x; y = x ""; print y}' '''),
]
for t in aw:
    C(AW, t[0], t[1], stdin=t[2] if len(t) > 2 else None)

# ---------------------------------------------------------------- sed
SE = "sed"
se = [
    ("subst", r'''sed 's/a/A/' ''', DATA),
    ("subst-global", r'''sed 's/a/A/g' ''', DATA),
    ("subst-nth", r'''echo aaaa | sed 's/a/X/3' '''),
    ("delete-line", r'''sed '2d' ''', DATA),
    ("delete-regex", r'''sed '/paris/d' ''', DATA),
    ("print-n", r'''sed -n '2,3p' ''', DATA),
    ("ere", r'''sed -E 's/([a-z]+) ([0-9]+)/\2:\1/' ''', DATA),
    ("bre-group", r'''sed 's/\([a-z]*\) \([0-9]*\)/\2-\1/' ''', DATA),
    ("ampersand", r'''sed 's/[0-9][0-9]*/<&>/' ''', DATA),
    ("multiple-e", r'''sed -e 's/a/1/' -e 's/b/2/' ''', DATA),
    ("semicolon-cmds", r'''sed 's/a/1/;s/o/0/g' ''', DATA),
    ("in-place", r'''printf 'x1\nx2\n' > f.txt; sed -i 's/x/y/' f.txt; cat f.txt'''),
    ("in-place-backup", r'''printf 'k=v\n' > c.conf; sed -i.bak 's/v/w/' c.conf; cat c.conf c.conf.bak'''),
    ("append-insert", r'''sed -e '2a\
after-two' -e '1i\
before-one' ''', DATA),
    ("change", r'''sed '3c\
replaced' ''', DATA),
    ("last-line", r'''sed -n '$p' ''', DATA),
    ("quit", r'''sed '2q' ''', DATA),
    ("y-command", r'''echo hello | sed 'y/abcdefghij/ABCDEFGHIJ/' '''),
    ("regex-range", r'''sed -n '/bob/,/carol/p' ''', DATA),
    ("custom-delim", r'''echo /usr/local/bin | sed 's#/usr/local#/opt#; s|bin|sbin|' '''),
    ("case-insensitive", r'''echo HeLLo | sed 's/hello/hi/I' '''),
    ("hold-space-reverse", r'''sed -n '1!G;h;$p' ''', DATA),
    ("line-numbers", r'''sed -n '/oslo/=' ''', DATA),
    ("print-and-delete", r'''sed -n 's/paris/PARIS/p' ''', DATA),
    ("n-next", r'''seq 1 6 | sed -n 'n;p' '''),
    ("step-address", r'''seq 1 10 | sed -n '1~3p' '''),
    ("trailing-ws", r'''printf 'a  \nb\t\n' | sed 's/[[:space:]]*$//' | od -c | head -2'''),
    ("escape-newline-replace", r'''echo a,b,c | sed 's/,/\n/g' '''),
    ("delete-empty", r'''printf 'a\n\n\nb\n\n' | sed '/^$/d' '''),
    ("comment-strip", r'''printf 'x=1 # c\n# full\ny=2\n' | sed -e 's/#.*//' -e '/^ *$/d' '''),
    ("sed-script-file", r'''printf 's/a/A/g\n/bob/d\n' > s.sed; sed -f s.sed''', DATA),
    ("sed-utf8", r'''echo 中文测试 | sed 's/文测/-/' '''),
    ("sed-crlf-strip", r'''printf 'a\r\nb\r\n' | sed 's/\r$//' | od -c | head -1'''),
]
for t in se:
    C(SE, t[0], t[1], stdin=t[2] if len(t) > 2 else None)

# ---------------------------------------------------------------- grep
GR = "grep"
gr = [
    ("basic", r'''grep ERROR''', LOG),
    ("count", r'''grep -c INFO''', LOG),
    ("invert", r'''grep -v INFO''', LOG),
    ("ignore-case", r'''grep -i warn''', LOG),
    ("line-numbers", r'''grep -n ERROR''', LOG),
    ("only-matching", r'''grep -o 'id=[0-9]*' ''', LOG),
    ("ere", r'''grep -E 'WARN|ERROR' ''', LOG),
    ("fixed", r'''printf 'a.b\naxb\n' | grep -F 'a.b' '''),
    ("word", r'''printf 'cat\ncatalog\nthe cat\n' | grep -w cat'''),
    ("line-x", r'''printf 'abc\nabcd\n' | grep -x abc'''),
    ("quiet-status", r'''grep -q ERROR && echo found; grep -q NOPE; echo rc=$?''', LOG),
    ("no-match-rc", r'''echo a | grep b; echo rc=$?'''),
    ("max-count", r'''grep -m 2 INFO''', LOG),
    ("context", r'''grep -A1 WARN''', LOG),
    ("context-B-C", r'''grep -B1 -n retry''', LOG),
    ("context-C-separator", r'''seq 1 20 | grep -C1 -E '^(5|15)$' '''),
    ("recursive", r'''mkdir -p src/sub; echo 'TODO one' > src/a.txt; echo 'none' > src/b.txt; echo 'TODO two' > src/sub/c.txt; grep -rn TODO src | sort'''),
    ("recursive-l", r'''mkdir -p p/q; echo hit > p/1; echo hit > p/q/2; echo no > p/3; grep -rl hit p | sort'''),
    ("include", r'''mkdir -p r; echo x > r/a.py; echo x > r/b.js; grep -r --include='*.py' -l x r'''),
    ("multiple-files", r'''echo m1 > f1; echo m2 > f2; grep m f1 f2; grep -h m f1 f2'''),
    ("files-without", r'''echo yes > y1; echo no > n1; grep -L yes y1 n1'''),
    ("e-multiple", r'''grep -e WARN -e retry''', LOG),
    ("pcre-like-classes", r'''grep -E '[[:digit:]]{2}%' ''', LOG),
    ("bre-interval", r'''printf 'aa\naaa\na\n' | grep 'a\{3\}' '''),
    ("anchors", r'''printf 'start x\nx end\nmid\n' | grep -E '^start|end$' '''),
    ("count-multiple", r'''echo a > c1; printf 'a\na\n' > c2; grep -c a c1 c2'''),
    ("stdin-dash", r'''echo hit | grep hit -'''),
    ("utf8", r'''printf '中文\nabc\n中\n' | grep -c '中' '''),
    ("binary-nul", r'''printf 'a\0b\nmatch\n' > bin; grep -c match bin; grep -a -c match bin'''),
    ("early-exit-q", r'''seq 1 1000000 | grep -q 5; echo rc=$?'''),
    ("early-exit-m", r'''seq 1 1000000 | grep -m1 99; echo rc=$?'''),
    ("pipe-grep-wc", r'''seq 1 2000 | grep 7 | wc -l'''),
    ("o-multiple-per-line", r'''echo 'a1 b22 c333' | grep -oE '[0-9]+' '''),
    ("grep-exclude-dir", r'''mkdir -p w/node_modules w/src; echo k > w/node_modules/x; echo k > w/src/y; grep -r --exclude-dir=node_modules -l k w'''),
    ("grep-count-zero-rc", r'''echo x | grep -c y; echo rc=$?'''),
]
for t in gr:
    C(GR, t[0], t[1], stdin=t[2] if len(t) > 2 else None)

# ---------------------------------------------------------------- find
FI = "find"
SETUP = "mkdir -p t/a/b t/c; touch t/1.txt t/a/2.txt t/a/b/3.md t/c/4.txt t/.hid; "
fi = [
    ("name", SETUP + r'''find t -name '*.txt' | sort'''),
    ("type-d", SETUP + r'''find t -type d | sort'''),
    ("type-f-count", SETUP + r'''find t -type f | wc -l'''),
    ("maxdepth", SETUP + r'''find t -maxdepth 1 | sort'''),
    ("mindepth", SETUP + r'''find t -mindepth 2 -type f | sort'''),
    ("iname", SETUP + r'''touch t/UP.TXT; find t -iname '*.txt' | sort'''),
    ("path", SETUP + r'''find t -path '*a/b*' | sort'''),
    ("not", SETUP + r'''find t -type f ! -name '*.txt' | sort'''),
    ("or", SETUP + r'''find t \( -name '*.md' -o -name '1*' \) | sort'''),
    ("exec", SETUP + r'''find t -name '*.md' -exec echo found {} \;'''),
    ("exec-plus", SETUP + r'''find t -name '*.txt' -exec echo {} + | tr ' ' '\n' | sort'''),
    ("delete", SETUP + r'''find t -name '*.md' -delete; find t -name '*.md' | wc -l'''),
    ("empty", SETUP + r'''mkdir t/e; find t -empty -type d | sort'''),
    ("size", r'''mkdir s; head -c 2000 /dev/zero > s/big; echo x > s/small; find s -size +1k'''),
    ("prune", SETUP + r'''find t -path t/a -prune -o -type f -print | sort'''),
    ("print0-xargs", SETUP + r'''find t -name '*.txt' -print0 | sort -z | xargs -0 -n1 echo'''),
    ("newer", r'''touch -d 2020-01-01 old; sleep 0.01; touch ref; touch new; find . -newer old -type f | sort'''),
    ("dot", SETUP + r'''cd t && find . -name '*.md' '''),
    ("printf-fmt", SETUP + r'''find t -type f -name '*.txt' -printf '%f\n' | sort'''),
    ("spaces-names", r'''mkdir 'a dir'; touch 'a dir/f 1.txt'; find . -name '*.txt' | sort'''),
]
for n, s in fi:
    C(FI, n, s)

# ---------------------------------------------------------------- xargs
XA = "xargs"
xa = [
    ("basic", r'''echo a b c | xargs echo items:'''),
    ("n1", r'''echo a b c | xargs -n1 echo x'''),
    ("n2", r'''seq 1 5 | xargs -n2'''),
    ("I-replace", r'''printf 'f1\nf2\n' | xargs -I{} echo "file {} done"'''),
    ("null", r'''printf 'a b\0c\0' | xargs -0 -n1 echo'''),
    ("quotes", r'''echo "'a b' \"c d\" e" | xargs -n1 echo'''),
    ("empty-input", r'''true | xargs echo ran; true | xargs -r echo norun; echo end'''),
    ("exit-code", r'''echo x | xargs false; echo rc=$?'''),
    ("d-delim", r'''printf 'a,b,c' | xargs -d , -n1 echo'''),
    ("with-rm", r'''touch x1 x2 x3; ls x* | xargs rm; ls x* 2>/dev/null | wc -l'''),
    ("L-lines", r'''printf 'a b\nc d\ne\n' | xargs -L1 echo line:'''),
    ("P-parallel", r'''seq 1 6 | xargs -P3 -n1 echo | sort'''),
    ("grep-pipe", r'''mkdir g; echo hit > g/1; echo miss > g/2; echo hit > g/3; ls g | sed 's#^#g/#' | xargs grep -l hit'''),
    ("s-max-chars", r'''seq 1 30 | xargs -s 20 | head -3'''),
]
for n, s in xa:
    C(XA, n, s)

# ---------------------------------------------------------------- 大输出
BO = "bigout"
bo = [
    ("seq-100k", r'''seq 1 100000''', 20),
    ("seq-md5", r'''seq 1 500000 | md5sum''', 30),
    ("echo-loop-20k", r'''for i in $(seq 1 20000); do echo "line $i"; done | tail -3; echo done''', 30),
    ("printf-loop-big", r'''for i in $(seq 1 30000); do printf '%05d\n' $i; done | sha256sum''', 30),
    ("cat-1mb", r'''head -c 1048576 /dev/zero | tr '\0' x > big; cat big | wc -c; cat big big | wc -c''', 20),
    ("long-line", r'''printf '%*s' 200000 '' | tr ' ' a | wc -c''', 20),
    ("many-lines-sort", r'''seq 1 50000 | sort -r | head -2; seq 1 50000 | sort -n | tail -1''', 30),
    ("var-big", r'''s=$(seq 1 50000); echo ${#s}; set -- $s; echo $#''', 30),
    ("pipeline-chain", r'''seq 1 200000 | grep 7 | sed 's/7/x/' | awk '{n++} END{print n}' ''', 30),
    ("stderr-big", r'''seq 1 50000 >&2 2>/dev/null; seq 1 30000 1>&2 | wc -l; { seq 1 20000 >&2; } 2>&1 | tail -1''', 20),
    ("yes-head-big", r'''yes abcdefgh | head -n 200000 | wc -c''', 20),
    ("output-100k-lines-direct", r'''i=0; while ((i<100000)); do echo $i; ((i++)); done | tail -1''', 60),
]
for n, s, t in bo:
    C(BO, n, s, timeout=t)

# ---------------------------------------------------------------- diff / 其他小工具
DI = "coreutils"
du = [
    ("diff-u", r'''printf 'a\nb\nc\nd\n' > x; printf 'a\nB\nc\nd\ne\n' > y; diff -u x y | tail -n +3; echo rc=${PIPESTATUS[0]}'''),
    ("diff-same", r'''echo s > x; echo s > y; diff x y; echo rc=$?'''),
    ("diff-q", r'''echo 1 > x; echo 2 > y; diff -q x y >/dev/null; echo rc=$?'''),
    ("diff-u-labels", r'''printf 'one\ntwo\n' > a; printf 'one\nthree\n' > b; diff -u --label old --label new a b'''),
    ("diff-u-context-large", r'''seq 1 30 > a; seq 1 30 | sed 's/^15$/X/; s/^28$/Y/' > b; diff -u a b | tail -n +3'''),
    ("diff-u-add-only", r'''printf 'a\n' > p; printf 'a\nb\nc\n' > q; diff -u p q | tail -n +3'''),
    ("diff-u-delete-all", r'''printf 'a\nb\n' > p; : > q; diff -u p q | tail -n +3'''),
    ("diff-no-newline", r'''printf 'a\nb' > p; printf 'a\nb\n' > q; diff -u p q | tail -n +3'''),
    ("diff-normal", r'''printf 'a\nb\nc\n' > p; printf 'a\nc\nd\n' > q; diff p q'''),
    ("diff-stdin", r'''printf 'a\nb\n' > p; printf 'a\nc\n' | diff -u p - | tail -n +3'''),
    ("diff-r", r'''mkdir -p d1 d2; echo 1 > d1/f; echo 2 > d2/f; echo o > d1/only; diff -r d1 d2; echo rc=$?'''),
    ("sort-uniq-c", r'''printf 'b\na\nb\nc\nb\na\n' | sort | uniq -c | sort -rn'''),
    ("sort-k", r'''sort -k2,2n -k1,1''', DATA),
    ("sort-t", r'''printf 'x:3\ny:1\nz:2\n' | sort -t: -k2'''),
    ("cut-fields", r'''cut -d' ' -f1,3''', DATA),
    ("cut-chars", r'''echo abcdefgh | cut -c2-4,7'''),
    ("tr-ops", r'''echo 'Hello, World!' | tr -d '[:punct:]' | tr 'a-z' 'A-Z' | tr -s 'L' '''),
    ("head-tail", r'''seq 1 10 | head -n 3; seq 1 10 | tail -n 2; seq 1 10 | tail -n +9; seq 1 10 | head -n -8'''),
    ("wc-forms", r'''printf 'a b\nc\n' | wc; printf 'abc' | wc -c; printf 'x\ny\n' | wc -l'''),
    ("tee", r'''echo teed | tee t1 t2 >/dev/null; cat t1 t2; echo more | tee -a t1 >/dev/null; cat t1'''),
    ("basename-dirname", r'''basename /a/b/c.txt; basename /a/b/c.txt .txt; dirname /a/b/c.txt; dirname c.txt'''),
    ("mktemp-rm", r'''f=$(mktemp); [ -f "$f" ] && echo made; rm "$f"; [ -e "$f" ] || echo gone; d=$(mktemp -d); [ -d "$d" ] && echo dir; rmdir "$d"'''),
    ("cp-mv-rm", r'''mkdir -p a; echo x > a/f; cp -r a b; mv b/f b/g; ls b; rm -rf a b; ls'''),
    ("seq-forms", r'''seq 3; seq 2 4; seq 10 -3 1; seq -s, 1 5; seq -w 8 10; seq 1 0.5 2'''),
    ("date-utc", r'''TZ=UTC date -d @0 +%Y-%m-%dT%H:%M:%S; date -u -d '2026-01-02 03:04:05' +%s'''),
    ("sha-md5", r'''printf abc | md5sum; printf abc | sha256sum; printf abc | sha1sum'''),
    ("base64", r'''printf 'hello world' | base64; echo aGk= | base64 -d; echo'''),
    ("od-x", r'''printf 'AB\n' | od -An -tx1'''),
    ("paste-comm-join", r'''printf '1\n2\n' > a; printf 'x\ny\n' > b; paste -d, a b; printf 'a\nb\nc\n' > p; printf 'b\nc\nd\n' > q; comm -12 p q'''),
    ("nl-fold-rev", r'''printf 'a\nb\n' | nl -ba | tr -s ' \t' ' '; echo abcdefghij | fold -w 4; echo abc | rev'''),
    ("realpath-ln", r'''mkdir -p r/s; touch r/s/f; ln -s r/s/f lnk; [ -L lnk ] && echo link; readlink lnk; cat lnk; echo ok'''),
    ("du-sh-type", r'''mkdir dd; head -c 4096 /dev/zero > dd/f; du -s --apparent-size --block-size=1 dd | cut -f1'''),
    ("timeout-cmd", r'''timeout 0.3 sleep 3; echo rc=$?; timeout 2 true; echo rc=$?''' ),
    ("env-u", r'''X=1 env -u X sh -c 'echo "[${X-}]"' 2>/dev/null || X=1 env -u X printenv X; echo rc=$?'''),
    ("stat-size", r'''printf 12345 > f; stat -c %s f; wc -c < f'''),
]
for t in du:
    C(DI, t[0], t[1], stdin=t[2] if len(t) > 2 else None)

# ---------------------------------------------------------------- agent 常写片段
AG = "agent"
ag = [
    ("mkdir-cd-write", r'''mkdir -p proj/src && cd proj && cat > src/main.py <<'EOF'
print("hi")
EOF
ls -R . | head -5; wc -l src/main.py'''),
    ("check-file-exists", r'''f=config.json; if [ -f "$f" ]; then echo exists; else echo "missing $f"; fi; echo '{}' > $f; [ -f "$f" ] && echo now-exists'''),
    ("count-lines-by-ext", r'''mkdir -p p; printf 'a\nb\n' > p/x.py; printf 'c\n' > p/y.py; printf 'd\n' > p/z.js; find p -name '*.py' | sort | xargs wc -l'''),
    ("grep-rn-todo", r'''mkdir -p s; printf 'x\n# TODO: fix\n' > s/a.sh; printf 'TODO later\n' > s/b.txt; grep -rn "TODO" s | sort'''),
    ("sed-i-version-bump", r'''echo '{"version": "1.2.3"}' > package.json; sed -i -E 's/"version": "([0-9]+)\.([0-9]+)\.([0-9]+)"/"version": "\1.\2.4"/' package.json; cat package.json'''),
    ("json-extract-grep", r'''echo '{"name":"demo","port":8080}' > c.json; grep -o '"port":[0-9]*' c.json | cut -d: -f2'''),
    ("loop-files-rename", r'''touch a.txt b.txt; for f in *.txt; do mv "$f" "${f%.txt}.md"; done; ls'''),
    ("head-of-each", r'''printf '1\n2\n3\n' > a; printf 'x\ny\n' > b; for f in a b; do echo "== $f =="; head -n 2 "$f"; done'''),
    ("env-default-config", r'''PORT=${PORT:-3000}; HOST=${HOST:-localhost}; echo "http://$HOST:$PORT"'''),
    ("command-v-check", r'''if command -v nonexistent_tool_zz >/dev/null 2>&1; then echo has; else echo "tool not found"; fi; command -v echo'''),
    ("retry-loop", r'''n=0; until [ $n -ge 3 ]; do n=$((n+1)); echo "attempt $n"; [ $n -eq 2 ] && break; done; echo "done after $n"'''),
    ("trap-cleanup-tmp", r'''tmp=$(mktemp -d); trap 'rm -rf "$tmp"; echo cleaned' EXIT; touch "$tmp/x"; ls "$tmp"'''),
    ("set-euo-script", r'''set -euo pipefail
main() {
  local count=0
  for f in a b c; do count=$((count + 1)); done
  echo "processed $count"
}
main "$@"'''),
    ("summary-table", r'''printf '%-10s %5s\n' NAME SIZE; for f in alpha beta; do printf '%-10s %5d\n' "$f" ${#f}; done'''),
    ("diff-before-after", r'''printf 'a=1\nb=2\n' > before; sed 's/b=2/b=3/' before > after; diff -u before after | grep '^[-+][^-+]' '''),
    ("git-init-commit", r'''export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@x GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@x GIT_AUTHOR_DATE='2026-01-01T00:00:00Z' GIT_COMMITTER_DATE='2026-01-01T00:00:00Z'
git init -q -b main r && cd r && echo hi > f && git add f && git commit -qm init && git log --oneline | wc -l && git status --short && echo x >> f && git status --short && git diff --stat | tail -1'''),
    ("git-branch-list", r'''export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@x GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@x
git init -q -b main r && cd r && git commit -q --allow-empty -m a && git branch feat && git branch --list | sed 's/^[* ] //' '''),
    ("tail-log-errors", r'''cat > app.log <<'EOF'
ok 1
ERROR a
ok 2
ERROR b
EOF
grep -c ERROR app.log; tail -n 1 app.log; grep ERROR app.log | tail -1'''),
    ("count-unique-words", r'''echo "the cat the dog the end" | tr ' ' '\n' | sort | uniq -c | sort -rn | head -1 | awk '{print $2, $1}' '''),
    ("heredoc-script-run", r'''cat > run.sh <<'EOF'
#!/bin/bash
echo "running with $# args"
EOF
chmod +x run.sh && ./run.sh a b'''),
    ("pushd-popd", r'''mkdir -p a/b; pushd a >/dev/null; pushd b >/dev/null; basename "$PWD"; popd >/dev/null; basename "$PWD"; popd >/dev/null; dirs -c'''),
    ("check-exit-and-message", r'''if ! grep -q needle haystack.txt 2>/dev/null; then echo "needle not found (rc=$?)"; fi'''),
    ("parse-key-value", r'''printf 'name=demo\nport=80\n# comment\n' > env; while IFS='=' read -r k v; do [[ $k == \#* || -z $k ]] && continue; echo "$k -> $v"; done < env'''),
    ("compare-numbers-from-cmd", r'''n=$(printf 'a\nb\nc\n' | wc -l); if [ "$n" -gt 2 ]; then echo "many ($n)"; fi'''),
    ("file-size-check", r'''head -c 1500 /dev/zero > f; s=$(wc -c < f); [ "$s" -gt 1024 ] && echo "big: $s bytes"'''),
    ("timestamp-stable", r'''d=$(TZ=UTC date -d @86400 +%F); echo "backup-$d.tar"'''),
    ("ls-sorted", r'''touch b a c; ls; ls -1 | head -1; ls -a | head -2'''),
    ("touch-and-test-multiple", r'''touch f1 f2; for f in f1 f2 f3; do [[ -e $f ]] && echo "$f ok" || echo "$f missing"; done'''),
    ("cat-n", r'''printf 'x\ny\n' > f; cat -n f'''),
    ("python-style-check", r'''printf 'def f():\n    return 1\n' > m.py; grep -n "def " m.py; awk 'length > 10' m.py'''),
    ("replace-in-many-files", r'''mkdir d; for i in 1 2 3; do echo "old $i" > d/f$i; done; grep -rl old d | sort | xargs sed -i 's/old/new/'; cat d/f*'''),
    ("subshell-cd-build", r'''mkdir -p build; (cd build && echo "built in $(basename "$PWD")"); basename "$PWD"'''),
    ("exit-code-capture", r'''out=$(ls nonexistent 2>&1); rc=$?; echo "rc=$rc"; [ $rc -ne 0 ] && echo failed'''),
    ("redirections", r'''{ echo out; echo err >&2; } > o.txt 2> e.txt; cat o.txt e.txt; { echo both; echo e2 >&2; } &> b.txt; cat b.txt; echo app >> o.txt; cat o.txt'''),
    ("noclobber", r'''set -C; echo a > f; (echo b > f) 2>/dev/null || echo blocked; echo c >| f; cat f'''),
    ("fd-redirection", r'''exec 3> out3; echo via3 >&3; exec 3>&-; cat out3; exec 4<out3; read l <&4; echo "[$l]"'''),
    ("process-sub-diff", r'''diff <(printf 'a\nb\n') <(printf 'a\nc\n'); echo rc=$?'''),
    ("dev-null-and-stdin", r'''echo x > /dev/null; cat < /dev/null | wc -c; echo ok'''),
]
for n, s in ag:
    C(AG, n, s)
