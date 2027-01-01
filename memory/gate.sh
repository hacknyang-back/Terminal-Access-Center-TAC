#!/bin/sh
# 발행 문. git과 sh만 쓴다. Windows에서는 Git에 들어 있는 sh로 돈다.
#   git gate start          시작: 한 장을 받아 보여 주고, 태그 push에 문을 단다
#   git gate test 명령…     시험을 돌리고 결과를 LOG.md 맨 위 항목에 적는다
#   git gate review 바뀐곳|전체 찾은수 남은수 무엇으로     보안 점검을 적는다 (건너뛰면: review 건너뜀 까닭)
#   git gate check v1.2.3   발행해도 되나. 버전 태그를 push하면 저절로 돈다
# 새로 받은 폴더에서는 처음 한 번만: git -c alias.gate='!sh memory/gate.sh' gate start
# HackNyang Dev Kit v0.1.1 · https://github.com/hacknyang-back/HackNyang-Dev-Kit
# SPDX-License-Identifier: Apache-2.0
WAS=$LC_ALL; export LC_ALL=C
root=$(git rev-parse --show-toplevel 2>/dev/null) && [ -n "$root" ] && cd "$root" || { echo '여기는 Git 저장소가 아니다. 저장소 폴더로 가거나 git init을 먼저 한다.' >&2; exit 1; }
unset $(git rev-parse --local-env-vars)   # push 도중에 불려도 다른 저장소를 바르게 본다
export GIT_NO_REPLACE_OBJECTS=1   # 바꿔 보이게 한 커밋이 아니라 올라갈 커밋을 본다
LOG=memory/LOG.md
MINE=memory/private
url=   # 어디로 올리나 (훅이 채운다)

now() { TZ=KST-9 date '+%Y-%m-%d %H:%M'; }
die() { echo "$*" >&2; exit 1; }
note() { mkdir -p $MINE && echo "$(now) | $*" >>$MINE/gate.log; }
card() { [ -s $MINE/card.md ] && echo '한 장 읽음' || echo '한 장 없음'; }
about() { sed -n 's/^제품: *//p' CLAUDE.md 2>/dev/null | tr -d '\r' | head -n 1 | awk -F ' */ *' -v n="$1" '{print $n}'; }

# 지난 제품들의 기록(비공개)이 이 컴퓨터에 있으면 그 폴더. 없으면 실패하고, 부른 쪽은 그대로 이어 간다.
hkc() {
  [ "${TAC_GATE_LOCAL_ONLY:-0}" != 1 ] || return 1   # TAC만 발행할 때는 공용 기록을 읽거나 쓰지 않는다
  for d in "$HKC_DIR" ../hkc ../Knowledge-Center-HKC "$HOME/hkc"; do
    [ -n "$d" ] && [ -f "$d/hkcore/kmap.py" ] && (cd "$d" && pwd) && return
  done
  return 1
}
ask() { # ask 폴더 인자…  →  python -m hkcore 인자…
  k=$1; shift
  for p in python3 python py; do
    "$p" -c 'import sys; sys.exit(sys.version_info < (3, 10))' >/dev/null 2>&1 || continue
    (cd "$k" && PYTHONUTF8=1 "$p" -m hkcore "$@")
    return
  done
  return 1
}

# 기록 폴더(k)를 GitHub와 맞춘다. 덮어쓰거나 대신 합치지 않는다. 안 되면 한 줄 알리고 그냥 지나간다.
net() { GIT_TERMINAL_PROMPT=0 GCM_INTERACTIVE=never timeout -k 2 "${GATE_WAIT:-20}" git -C "$k" "$@" </dev/null 2>&1; }
pull() { # 받은 커밋이 r. 비어 있으면 맞추지 못한 것이다
  r=
  [ -e "$k/.git" ] && [ "$(git -C "$k" symbolic-ref -q --short HEAD)" = main ] || { echo "기록 폴더가 main이 아니어서 GitHub와 맞추지 않았다: $k"; return 1; }
  net fetch -q origin main >/dev/null || { echo '기록을 GitHub에서 새로 받지 못했다. 이 컴퓨터에 있는 것으로 한다.'; return 1; }
  r=$(git -C "$k" rev-parse FETCH_HEAD)
  if git -C "$k" merge-base --is-ancestor "$r" HEAD; then return 0
  elif ! git -C "$k" merge-base --is-ancestor HEAD "$r"; then echo "기록이 이 컴퓨터와 GitHub에서 갈라졌다. 그대로 두었다. Claude에게 \"$k 에서 갈라진 기록을 양쪽 다 남기고 합쳐 줘\"라고 한다."
  elif [ -n "$(git -C "$k" status --porcelain)" ]; then echo "기록 폴더에 커밋하지 않은 것이 있어 새로 받지 않았다: $k"
  elif git -C "$k" merge -q --ff-only "$r" >/dev/null 2>&1; then return 0
  else echo "기록을 받았지만 폴더에 넣지 못했다: $k"; fi
  r=; return 1
}
push() { # 문이 만든 세 줄 커밋만, 비공개 저장소에만 올린다
  x=
  for x in $(git -C "$k" rev-list "$r..HEAD"); do
    git -C "$k" log -1 --format=%s "$x" | grep -q '^[A-Z]\{2,5\} v[0-9][^ ]* 세 줄$' && f=$(git -C "$k" diff-tree -r -m --no-commit-id --name-only "$x") &&
      ! printf '%s\n' "$f" | grep -qvE '^(knowledge/(gate-log|records/(lessons|decisions)/[A-Z]{2,5})\.md)?$' ||
      { echo "기록 폴더에 이 문이 만들지 않은 커밋이 있어 GitHub에 올리지 않았다. 보고 직접 올린다: $k"; return 1; }
  done
  [ -n "$x" ] || return 0   # 올릴 것이 없다
  # 로그인 없이 물어본다. 읽히면 비공개가 아니고, 로그인하라고 하면 비공개다
  u=$(git -C "$k" config remote.origin.pushurl || git -C "$k" config remote.origin.url)
  u=$(echo "$u" | sed -e 's#^https://[^/@]*@#https://#' -e 's#^ssh://\([^/@]*@\)\{0,1\}#https://#' -e 's#^[^/@:]*@\([^/:]*\):#https://\1/#' -e 's#/*$##' -e 's#\.git$##')
  case $u in https://*) ;; *) u= ;; esac
  if [ -n "$u" ] && x=$(unset GIT_ASKPASS SSH_ASKPASS; net -c credential.helper= -c core.askPass= ls-remote "$u" HEAD); then
    echo '기록 저장소가 비공개가 아니다. 누구나 읽을 수 있어 올리지 않았다.'; return 1
  fi
  case $u:$x in https:*'could not read Username'*) ;; *) echo '기록 저장소가 비공개인지 확인하지 못해 올리지 않았다. 다음에 시작할 때 다시 해 본다.'; return 1 ;; esac
  if net push -q origin HEAD:main >/dev/null; then echo '기록을 GitHub에 올렸다. 다른 컴퓨터에서도 보인다.'
  else echo '기록을 GitHub에 올리지 못했다. 다음에 시작할 때 다시 해 본다.'; return 1; fi
}

# pre-push 훅. 문을 쓰는 저장소인데 펼친 폴더에 온전한 문이 없으면, 보지 않은 것을 올리지 않는다
HOOK='#!/bin/sh
# HackNyang Dev Kit의 pre-push. memory/gate.sh를 새 버전으로 바꾸면 이것도 저절로 바뀐다. 직접 고친 것은 건드리지 않는다.
g=memory/gate.sh
grep -q "^  hook)" $g 2>/dev/null && old=1 || old=
[ -z "$old" ] || ! grep -q "^outgoing()" $g || exec sh $g hook "$@"
# 펼친 폴더에 문이 없거나, 온전하지 않거나, v0.1.0의 문이다. v0.1.0의 문은 버전 태그만 본다
export GIT_NO_REPLACE_OBJECTS=1
in=$(cat) bad=0
while read -r l; do
  had=${l##* } l=${l% *}; ref=${l##* } l=${l% *}; sha=${l##* }
  case $sha in *[!0]*) ;; *) continue ;; esac   # 지우는 push
  case $old:$ref in 1:refs/tags/v[0-9]*) continue ;; esac
  x=$(git rev-list -n 1 "$sha" --all -- $g) || x=모름
  [ -n "$x" ] || continue   # 문을 쓴 적이 없는 저장소
  case $ref in refs/tags/v[0-9]*) ;; *)
    git cat-file -e "$had^{commit}" 2>/dev/null || had=
    x=$(git rev-list --full-history -n 1 "$sha" --not $had -- ":(icase)memory/private") || x=모름
    [ -n "$x" ] || continue
    echo "올리기를 막았다: $ref. 올릴 커밋에 memory/private 이 들어 있거나, 들어 있는지 확인하지 못했다. 공개하면 안 된다." >&2 ;;
  esac
  bad=1
  echo "펼친 폴더에 새 발행 문(memory/gate.sh)이 없거나 온전하지 않아 $ref 을(를) 제대로 보지 못했다. 되돌리기: git checkout HEAD -- memory/gate.sh   (HEAD에도 없으면 문이 있는 가지로 옮긴다: git switch main)" >&2
done <<E
$in
E
[ -z "$old" ] || printf "%s\n" "$in" | sh $g hook "$@" || bad=1
exit $bad'
HOOK_OLD='#!/bin/sh
[ -f memory/gate.sh ] || exit 0
exec sh memory/gate.sh hook'   # v0.1.0까지. 글자까지 똑같은 것만 새것으로 바꾼다

# 훅에 넘어오는 올릴 목록은 한 번만 읽을 수 있다. 받아 두었다가 나눠 준다
chain='이렇게 적는다:
  in=$(cat)
  printf "%s\n" "$in" | sh memory/gate.sh hook "$@" || exit 1
목록을 읽는 다른 명령(git lfs 같은 것)이 있으면 그 앞에도 printf "%s\n" "$in" | 를 붙인다.'
door() { # push할 때 문이 돌게 하고, 어느 창에서나 git gate로 부를 수 있게 한다
  git config alias.gate >/dev/null || git config alias.gate '!sh memory/gate.sh'
  if g=$(git config core.hooksPath) && [ "$g" != "$(git config --local core.hooksPath)" ]; then   # 거기에 달면 남의 저장소에서도 돈다
    echo "주의: 모든 저장소가 함께 쓰는 훅 폴더($g)가 정해져 있어 문을 달지 못했다. 이 저장소만 따로 쓰려면 git config core.hooksPath .git/hooks 를 치고 다시 start 한다." >&2
    return
  fi
  h=$(git rev-parse --git-path hooks)/pre-push
  is=$(cat "$h" 2>/dev/null)
  if [ ! -e "$h" ] || [ "$is" = "$HOOK_OLD" ] || { [ "$is" = "$HOOK" ] && [ ! -x "$h" ]; }; then
    mkdir -p "${h%/*}" && printf '%s\n' "$HOOK" >"$h.new" && chmod +x "$h.new" && mv -f "$h.new" "$h" ||
      echo "주의: $h 에 쓰지 못해 문을 달지 못했다." >&2
  elif [ "$is" = "$HOOK" ]; then :
  elif ! grep -q '^[^#]*memory/gate\.sh' "$h"; then
    echo "주의: 다른 pre-push가 이미 있어 문을 달지 못했다. $h 의 맨 앞에서 문을 부른다. $chain" >&2
  elif grep '^[^#]*memory/gate\.sh' "$h" | grep -qv 'hook "\$@"'; then
    echo "주의: 직접 고친 pre-push라 그대로 두었다. 말없이 지나가거나 어디로 올리는지 모르는 옛 줄이 있다. $h 에서 문을 부르는 줄을 모두 지우고 새로 쓴다. $chain" >&2
  fi
}

start() {
  door
  git check-ignore -q $MINE/x || printf '\nprivate/\n' >>memory/.gitignore   # 복사할 때 빠졌으면
  mkdir -p $MINE && rm -f $MINE/card.md
  none='이 컴퓨터에 지난 제품들의 기록이 없다'
  if k=$(hkc); then
    none='지난 제품들의 기록을 읽지 못했다'
    pull && push
    ask "$k" map card "$(about 1)" "$(about 2)" "$(about 3)" >$MINE/card.md 2>$MINE/card.err || { rm -f $MINE/card.md; tail -n 1 $MINE/card.err; }
  fi
  note "시작 | $(card)"
  if [ -s $MINE/card.md ]; then cat $MINE/card.md; else echo "한 장 없음: $none. 그대로 일한다."; fi
  [ -e .gitignore ] || echo '.gitignore가 없다. 시험이나 빌드가 저절로 만드는 것(__pycache__/, node_modules/ 같은 것)을 적어 커밋해 두면 나중에 덜 막힌다.'
}

changed() { git -c core.quotepath=false diff --name-only --ignore-submodules=none "$1" "$2" -- . ':(exclude)*.md'; }   # 글은 보지 않는다

ver() { sed -n 's/^## \(v[0-9][^ ]*\).*/\1/p' $LOG | tr -d '\r' | head -n 1; }   # 맨 위 버전
top() { # 맨 위 버전(v)과 지금 커밋(c). 적으려는 줄의 자리가 있고, 커밋하지 않은 코드가 없어야 한다
  v=$(ver)
  [ -n "$v" ] || die "$LOG 맨 위에 '## v0.1.0 · 날짜' 항목부터 쓴다."
  git rev-parse -q --verify "refs/tags/$v" >/dev/null && die "맨 위 항목 $v 은(는) 이미 태그가 있다. 발행한 버전이면 새 버전 항목부터 쓰고, 막혀서 못 올린 태그면 지운다: git tag -d $v"
  awk -v k="- $1:" '/^## v/ {n++} n == 1 && index($0, k) == 1 {d = 1} END {exit !d}' $LOG || die "$LOG 의 $v 항목에 '- $1:' 줄이 없다."
  u=all; [ "$1" = 시험 ] || u=no   # 시험은 Git이 모르는 파일도 쓸 수 있다. 점검은 커밋된 것만 본다
  dirty=$(git status --porcelain --untracked-files=$u -- . ':(exclude)*.md') || die '커밋하지 않은 것이 있는지 확인하지 못했다. 위에 나온 Git의 말을 본다.'
  dirty=$(printf '%s\n' "$dirty" | head -n 3)
  case $dirty in *'?? '*) made='
시험이나 빌드가 저절로 만든 것이면 커밋하지 말고, 그 이름을 .gitignore에 적고 .gitignore를 커밋한다. 예: __pycache__/' ;; *) made= ;; esac
  [ -z "$dirty" ] || die "커밋하지 않은 것이 있다. 본 코드와 발행할 코드가 같아야 하니 커밋부터 한다:
$dirty$made"
  c=$(git rev-parse --short=7 HEAD) || die '커밋이 아직 없다. 커밋부터 한다.'
}
put() { # put 이름 글: 맨 위 버전의 그 줄을 새로 쓴다
  mkdir -p $MINE && LINE=$(printf '%s' "- $1: $2" | tr '\r\n' '  ') awk -v k="- $1:" '/^## v/ {n++} n == 1 && !d && index($0, k) == 1 {print ENVIRON["LINE"]; d = 1; next} {print}' $LOG >$MINE/LOG.new &&
    cat $MINE/LOG.new >$LOG && rm -f $MINE/LOG.new || die "$LOG 에 '$1' 줄을 적지 못했다. 쓰려던 것은 $MINE/LOG.new 에 있다."
}
# 명령은 공개 기록에 남는다. 비밀처럼 보이는 값을 …로 가린다. 모든 모양을 알 수는 없다
shape() { tr '\r\n' '  ' | sed -E -e 's#(^|[^A-Za-z0-9])(gh[pousr]_|github_pat_|glpat-|xox[a-z]-|sk-|npm_|hf_|AKIA|AIza|eyJ)[A-Za-z0-9_.-]{16,}#\1…#g' -e 's#://[^[:space:]]*@#://…@#g' -e 's#(hooks\.slack\.com/services|/api/webhooks)/[^[:space:]]*#\1/…#g'; }
mask() { # mask 인자…  →  s
  s=$(awk 'function cut(re) { if (match(tolower(b), re)) { if (RSTART + RLENGTH > length(b)) hide = 1; else b = substr(b, 1, RSTART + RLENGTH - 1) "…" } }
  BEGIN { for (i = 1; i < ARGC; i++) {
    a = ARGV[i]; gsub(/[\r\n]/, " ", a); l = tolower(a); b = a; was = hide; hide = 0
    if (l ~ /(^|[^a-z])(login|sshpass|mysql[a-z]*|mariadb[a-z]*|redis-cli)([^a-z]|$)/) login = 1   # 이런 명령에서만 -p와 -a가 비밀번호다
    n = "key|token|secret|pass|pwd|auth|cred|bearer|cookie|session"
    cut("(" n ")[a-z0-9_.-]*[\"\047]?[=: \t]")   # 이름 뒤에 = : 빈칸이 있으면 그 뒤를 모두 가린다
    cut("(^|[^a-z0-9])(pat|otp|pw|pin|sig)[\"\047]?[=: \t]")
    if (match(b, /(^|[ \t])(-[uU]|--user|--proxy-user)[= \t]?[^- \t][^ \t]*:/)) {   # curl -u 이름:비밀번호
      x = substr(b, 1, RSTART - 1); y = substr(b, RSTART); match(y, /(-[uU]|--user|--proxy-user)[= \t]?/); b = x substr(y, 1, RSTART + RLENGTH - 1) "…" }
    if (login && match(b, /(^|[ \t])-[pa][ \t]?[^ \t]/)) b = substr(b, 1, RSTART + RLENGTH - 2) "…"
    if (b == a && l ~ ("^(-.*(" n ")|/[^/]*(" n ")|(--?|/)(pat|otp|pw|pin)$|(token|password|passwd|passphrase|secret|login)$)")) hide = 1   # --token 값: 이름만 있으면 다음 것이 값이다
    if (login && a ~ /^-[pa]$/) hide = 1
    if (was == 1 || was == 2 && index(a, ":")) b = "…"
    if (!hide && a ~ /^(-[uU]|--user|--proxy-user)$/) hide = 2
    printf "%s ", b } }' "$@" | shape) || die '시험 명령에서 비밀을 가리지 못해 적지 않았다.'
  [ -n "$s" ] || die '시험 명령에서 비밀을 가리지 못해 적지 않았다.'
}
runtest() {
  [ $# -gt 0 ] || die '시험 명령을 적는다. 예: git gate test python -m pytest -q'
  top 시험
  (if [ -n "$WAS" ]; then LC_ALL=$WAS; else unset LC_ALL; fi; exec "$@"); r=$?
  [ $r = 0 ] && w=통과 || w="실패($r)"
  p=${1##*/}; shift; set -- "$p" "$@"   # 프로그램이 놓인 폴더(집 경로)는 적지 않는다
  mask "$@"
  put 시험 "$w · $c · $s· $(now) · $(card)"
  note "시험 $w | $v | $s"
  echo "$v 시험 $w. $LOG 에 적었다."
  return $r
}

before() { # 같은 버전에서 앞서 적은 점검의 수(b). 새로 적어도 사라지지 않게 줄 끝에 이어 적는다
  x=$(awk '/^## v/ {n++} n == 1' $LOG | tr -d '\r' | sed -n 's/^- 점검: //p' | head -n 1)
  b=$(printf '%s\n' "$x" | sed -n 's/.* · 앞 점검: //p')
  x=$(printf '%s\n' "$x" | sed -n 's/^[^ ]* · [0-9a-f]* · 찾음 \([0-9]*\) · 남음 \([0-9]*\) · .*/찾음 \1 남음 \2/p')
  [ -z "$x" ] || b="${b:+$b, }$x"
  [ -z "$b" ] || b=" · 앞 점검: $b"
}
review() { # 무엇을 어떻게 볼지는 정하지 않는다. 했다고 적은 것과, 그 뒤에 코드가 바뀌었는지만 다룬다
  git rev-parse -q --verify "refs/tags/$(ver)" >/dev/null && n=0 || n=1   # 아직 발행하지 않은 맨 위 항목은 뺀다
  p=$(awk -v m=$n '/^## v/ {n++} n > m' $LOG | sed -n -e 's/^- 점검: 전체 · \([0-9a-f]*\) .*/\1/p' -e 's/^- 점검: 바뀐곳 · \([0-9a-f]*\) .*/\1/p' | head -n 1)
  [ -n "$p" ] && from="'git diff $p HEAD'에서 바뀐 곳을 보안 점검해 줘" || from='저장소 전체를 보안 점검해 줘'
  how="git gate review 바뀐곳|전체 찾은수 남은수 무엇으로   (건너뛰면: review 건너뜀 까닭)
이번에 볼 곳: Claude에게 \"$from\"라고 한다."
  case $1 in
    건너뜀) [ -n "$2" ] || die "까닭을 적는다. $how"
      top 점검; shift; before
      if [ -z "$p" ]; then x='점검한 적 없음'
      elif x=$(changed "$p" HEAD 2>/dev/null); then x="지난 점검 뒤 바뀐 파일 $(printf '%s' "$x" | grep -c '')개"
      else x='지난 점검 뒤 바뀐 파일 수 모름'; fi
      put 점검 "건너뜀 · $c · $(printf '%s' "$*" | shape) · $x · $(now)$b" ;;
    전체 | 바뀐곳) s=$1 f=$2 l=$3
      case $f in '' | *[!0-9]*) die "찾은 수를 적는다. $how" ;; esac
      case $l in '' | *[!0-9]*) die "남은 수를 적는다. $how" ;; esac
      [ -n "$4" ] || die "무엇으로 점검했는지 적는다. $how"
      top 점검; shift 3; before
      ! awk '/^## v/ {n++} n == 1' $LOG | grep -q '^- 점검: 전체 · ' || s=전체   # 전체를 보고 고친 뒤, 고친 곳만 다시 본 것
      put 점검 "$s · $c · 찾음 $f · 남음 $l · $(printf '%s' "$*" | shape) · $(now)$b"
      [ "${b##*남음 }" -le "$l" ] 2>/dev/null || [ -z "$b" ] || echo "앞 점검은 남음 ${b##*남음 }이었는데 이번은 남음 $l 이다. 앞의 수도 줄에 남겼다. 아직 안 고친 것이 있으면 남은 수에 넣어 다시 적는다."
      [ "$l" = 0 ] || echo "남은 $l개의 내용은 $MINE/ 에만 적는다. 공개 기록에는 수만 남긴다."
      [ "$s" = 전체 ] || for b in HEAD main master; do
        git merge-base --is-ancestor HEAD "refs/remotes/origin/$b" 2>/dev/null || continue
        echo "주의: 이 코드는 이미 main에 올라가 있다. /security-review는 main에 없는 변경만 보므로 볼 것이 없어 0개였을 수 있다. 그랬다면 Claude에게 \"$from\"라고 시키고 다시 적는다."
        break
      done ;;
    '') echo "$how"; return ;;
    *) die "$how" ;;
  esac
  note "점검 | $v"
  echo "$v 점검을 $LOG 에 적었다. 점검한 뒤에 코드를 고치면 다시 보고 다시 적는다."
}

leak() { # leak 커밋 뺄것…: 뺄 것에 없는 커밋 가운데 숨긴 폴더가 든 것 하나
  x=$1; shift
  x=$(git rev-list --full-history "$x" --not "$@" -- ":(icase)$MINE") || return
  for y in $x; do   # 빼기만 한 커밋과, 양쪽에 있던 것을 합치기만 한 커밋은 괜찮다
    y=$(git diff-tree --root -r -c --diff-filter=d --name-only --no-commit-id "$y" -- ":(icase)$MINE") || return
    [ -z "$y" ] || { echo "$y"; return; }
  done
}
outgoing() { # outgoing 커밋 거기에있던커밋: 새로 공개될 커밋 가운데 숨긴 폴더가 든 것. 이미 올라간 것은 여기서 막아도 늦어 보지 않는다
  git rev-parse -q --verify "$1^{commit}" >/dev/null || return
  o=$2; git cat-file -e "$o^{commit}" 2>/dev/null || o=
  l=$(leak "$1" $o) || return
  [ -n "$l" ] || return 0
  [ -n "$url" ] || { echo "$l"; return; }
  # 이미 올라가 있는지는 그 주소에 직접 묻는다. 이 컴퓨터의 refs/remotes는 주소를 바꾸기 전의 것일 수 있다
  l=$(git ls-remote "$url" </dev/null) || return
  for l in $(printf '%s\n' "$l" | cut -f1 | sort -u); do ! git cat-file -e "$l^{commit}" 2>/dev/null || o="$o $l"; done
  leak "$1" $o
}
history="$MINE 이 전에 커밋된 적이 있다. 파일을 지워도 기록에 남아 함께 공개된다. Claude에게 \"아직 올리지 않은 커밋에서 $MINE 을 빼 줘\"라고 한다. (예전에 이미 공개한 것이면 git fetch를 하고 다시 올린다)"

check() { # check 버전 커밋 원격에있던커밋
  v=$1 c=$(git rev-parse -q --verify "$2^{commit}") || die "$2 을(를) 찾지 못했다."
  why=
  no() { why="$why
  - $*"; }
  one() { sed -n "/^## $(echo "$v" | sed 's/[.[*^$/]/\\&/g')\( .*\)\{0,1\}\$/,/^## /p"; }   # 이 버전의 항목만
  line() { sed -n "s/^- $1: *//p" | head -n 1; }
  log=$(git show "$c:$LOG" 2>/dev/null | tr -d '\r')
  entry=$(printf '%s\n' "$log" | one)
  mine=$(tr -d '\r' <$LOG 2>/dev/null | one)   # 아직 커밋하지 않은 것까지
  off() { # off 이름 까닭: 고쳐 적고 커밋만 안 한 것이면 그렇게 말한다
    y=$(printf '%s\n' "$mine" | line "$1")
    if [ -n "$y" ] && [ "$y" != "$x" ]; then no "'$1' 줄을 적었지만 아직 커밋하지 않았다. $LOG 를 커밋한다."; else no "$2"; fi
  }
  if [ -z "$entry" ]; then
    [ -n "$mine" ] && no "'## $v' 항목을 썼지만 아직 커밋하지 않았다. $LOG 를 커밋한다." || no "$LOG 에 '## $v' 항목이 없다. 세 줄을 쓰고 커밋한다."
  else
    for k in '정한 것' '덴 것' '다음 제품에게'; do
      x=$(printf '%s\n' "$entry" | line "$k")
      case $x in
        '') off "$k" "'$k' 줄이 비어 있다." ;;
        없음*) [ "$k" != '다음 제품에게' ] || off "$k" "'$k'은(는) '없음'으로 둘 수 없다. 하나는 있다." ;;
        *) [ "$(printf '%s\n' "$log" | grep -cxF -- "- $k: $x")" = 1 ] || off "$k" "'$k' 줄이 전에 쓴 것과 똑같다." ;;
      esac
    done
    for k in 시험 점검; do
      x=$(printf '%s\n' "$entry" | line $k)
      case $k:$x in
        시험:통과\ * | 점검:전체\ * | 점검:바뀐곳\ * | 점검:건너뜀\ *) t=$(echo "$x" | sed -n 's/^[^ ]* · \([0-9a-f]\{7,40\}\) .*/\1/p') ;;
        시험:실패*) off 시험 '마지막 시험이 실패했다.'; continue ;;
        *) t= ;;
      esac
      if [ -z "$t" ]; then
        [ $k = 시험 ] && off 시험 '시험 기록이 없다. git gate test 시험명령' || off 점검 '보안 점검 기록이 없다. git gate review 라고 치면 쓰는 법이 나온다'
        continue
      fi
      [ "$(printf '%s\n' "$log" | grep -cxF -- "- $k: $x")" = 1 ] || off $k "'$k' 줄이 전에 쓴 것과 똑같다."
      if ! git cat-file -e "$t^{commit}" 2>/dev/null; then
        off $k "${k}한 커밋 $t 이(가) 이 저장소에 없다."
      else
        if f=$(changed "$t" "$c"); then f=$(printf '%s\n' "$f" | head -n 3); else f=; no "${k}한 뒤에 바뀐 파일이 있는지 확인하지 못했다. 위에 나온 Git의 말을 본다."; fi
        [ -z "$f" ] || off $k "${k}한 뒤에 바뀐 파일이 있다. 다시 ${k}한다: $(echo $f)"
      fi
    done
    seen=$x   # 마지막에 본 것이 점검 줄이다
    case $x in 바뀐곳*) printf '%s\n' "$log" | grep -q '^- 점검: 전체 · ' || off 점검 '전체를 본 적이 없다. 바뀐 곳만 보면 그 앞의 코드는 아무도 안 본 것이다. 한 번은 전체를 본다.' ;; esac
  fi
  if ! x=$(git ls-tree -r --name-only "$c" -- $MINE); then no "$MINE 이 커밋에 들어 있는지 확인하지 못했다. 위에 나온 Git의 말을 본다."
  elif [ -n "$x" ]; then no "$MINE 이 커밋에 들어 있다. 공개하면 안 된다."
  elif ! x=$(outgoing "$c" "$3"); then no "$MINE 이 전에 커밋된 적이 있는지 확인하지 못했다. 위에 나온 Git의 말을 본다."
  elif [ -n "$x" ]; then no "$history"; fi
  st=$(git show "$c:CLAUDE.md" 2>/dev/null | sed -n 's/^현황: *\([^ ]*\).*/\1/p' | tr -d '\r' | head -n 1)
  for f in $LOG "$st" memory/STATUS.md; do
    case $f in '' | 없음* | *://*) continue ;; esac
    if [ "$(git cat-file -t "$c:$f" 2>/dev/null)" != blob ]; then
      [ "$f" != "$st" ] || no "CLAUDE.md의 '현황:'에 적힌 $f 이(가) 커밋에 없어, 숨길 것이 있는지 확인하지 못했다. 이름을 고치거나 그 파일을 커밋한다."
      continue
    fi
    x=$(git show "$c:$f" | tr -d '\000' | grep -nE '(^|[^0-9.])(10\.[0-9]{1,3}|192\.168|172\.(1[6-9]|2[0-9]|3[01]))\.[0-9]{1,3}\.[0-9]{1,3}|[A-Za-z0-9._-]+@[A-Za-z0-9-]+\.[A-Za-z]{2,}|gh[pousr]_[A-Za-z0-9]{20}|github_pat_|sk-[A-Za-z0-9_-]{20}|AKIA[0-9A-Z]{16}|-----BEGIN|[\\/]Users[\\/]|/home/[a-z]' | cut -d: -f1 | head -n 3)
    [ -z "$x" ] || no "$f 에 숨길 것(주소, 계정, 열쇠, 집 경로)처럼 보이는 줄이 있다: $(echo $x)번째 줄"
  done
  if [ -n "$why" ]; then
    note "막음 | $v |$(echo "$why" | tr '\n' ' ')"
    echo "발행을 막았다: $v$why" >&2
    return 1
  fi
  echo "발행해도 된다: $v"
}

passed() { # 통과한 기록 한 줄을 남기고, 세 줄을 다음 제품의 한 장에 올린다
  line="$(about 1) $1 | $(card) | 막힌 횟수 $(grep -c "막음 | $1 |" $MINE/gate.log 2>/dev/null) | 점검 $seen"
  note "통과 | $line"
  k=$(hkc) || return 0   # 기록이 없는 사람에게는 할 말이 없다
  code=$(about 1) ver=$1 who=$(git log -1 --format=%an) mail=$(git log -1 --format=%ae)
  pull
  set -- knowledge/gate-log.md "knowledge/records/lessons/$code.md" "knowledge/records/decisions/$code.md"
  left() { [ -e "$k/.git" ] && git -C "$k" status --porcelain -- "$@"; }
  if [ -n "$(left "$@")" ]; then echo "세 줄을 기록에 옮기지 않았다. 같은 파일에 커밋하지 않은 것이 있어 함께 커밋하지 못했다: $k"; return 0; fi
  ask "$k" fill "$code" --from "$PWD" || { echo "세 줄을 기록에 옮기지 못했다: $k"; return 0; }
  # push가 실패해 다시 올리는 것이면 두 번 적지 않는다
  grep -qF "| $code $ver |" "$k/knowledge/gate-log.md" 2>/dev/null || echo "- $(now) | $line" >>"$k/knowledge/gate-log.md"
  if [ -e "$k/.git" ] && [ -z "$(left "$@")" ]; then echo '세 줄은 전에 이미 옮겼다.'
  elif (cd "$k" && [ -e .git ] && for f; do shift; [ ! -f "$f" ] || set -- "$@" "$f"; done
    git add -- "$@" && git -c user.name="$who" -c user.email="$mail" commit -q -m "$code $ver 세 줄" -- "$@") >/dev/null 2>&1
  then echo '세 줄을 기록에 옮겼다.'
  else echo "세 줄을 기록에 옮겼지만 커밋하지 못했다: $k"; return 0; fi
  [ -z "$r" ] || push
  return 0
}

case $1 in
  start) start ;;
  test) shift; runtest "$@" ;;
  review) shift; review "$@" ;;
  check) [ -n "$2" ] || die '버전을 적는다. 예: git gate check v0.1.0'
    door; url=$(git remote get-url --push origin 2>/dev/null) || url=$(git remote get-url --push "$(git remote | head -n 1)" 2>/dev/null)
    at=HEAD; git rev-parse -q --verify "refs/tags/$2" >/dev/null && at=refs/tags/$2
    check "$2" "$at" ;;
  hook) bad=0 n=0 url=${3:-모름}; door
    while read -r l; do   # 이쪽이름 커밋 저쪽이름 저쪽커밋. 이쪽 이름에는 빈칸이 들 수 있어 뒤에서부터 읽는다
      [ -z "$l" ] || n=1
      old=${l##* } l=${l% *}; ref=${l##* } l=${l% *}; sha=${l##* }
      case $sha in *[!0]*) ;; *) continue ;; esac   # 지우는 push
      case $ref in refs/tags/v[0-9]*)
        if check "${ref#refs/tags/}" "$sha" "$old" </dev/null >&2; then passed "${ref#refs/tags/}" </dev/null >&2
        else bad=1; echo "막힌 태그를 먼저 지운다: git tag -d ${ref#refs/tags/}   그다음 고치고, 커밋하고, 태그를 다시 붙여 올린다." >&2; fi
        continue ;;
      refs/tags/*[0-9].[0-9]* | refs/tags/[Vv].* | refs/tags/V[0-9]*) echo "주의: ${ref#refs/tags/} 은(는) 문을 지나지 않는다. 발행하는 버전이면 v0.1.0처럼 v와 숫자로 시작하는 태그를 쓴다." >&2 ;;
      esac
      if ! x=$(outgoing "$sha" "$old"); then x="$MINE 이 들어 있는지 확인하지 못했다. 위에 나온 Git의 말을 본다."
      elif [ -n "$x" ]; then x=$history
      else
        [ -z "$(git ls-tree -r --name-only "$sha" -- $MINE)" ] || echo "주의: ${ref#refs/*/} 에 든 $MINE 이 이미 공개돼 있다. 비밀이면 바꾸고, git rm -r --cached $MINE 으로 뺀다." >&2
        continue
      fi
      bad=1; note "막음 | $ref | $x"
      echo "올리기를 막았다: ${ref#refs/*/}
  - $x" >&2
    done
    # 우리 훅은 목록을 그대로 넘긴다. 사람이 이은 훅에서는 앞의 명령이 먼저 읽어 버렸을 수 있다
    [ $n = 1 ] || [ "$is" = "$HOOK" ] || echo "주의: 올릴 목록이 넘어오지 않아 문이 아무것도 보지 못했다. 이미 모두 올라가 있으면 괜찮다. 아니면 pre-push에서 문보다 앞에 있는 명령이 목록을 읽어 버린 것이다. $chain" >&2
    exit $bad ;;
  '') sed -n '2,8s/^# \{0,1\}//p' "$0" ;;
  *) echo "모르는 명령: $1" >&2; sed -n '2,8s/^# \{0,1\}//p' "$0" >&2; exit 2 ;;
esac
