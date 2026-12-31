#!/usr/bin/env python3
"""Tests the tests: takes one safeguard out of TAC at a time and counts how many of these versions the tests notice.

    python3 tests/safeguards.py [--only WORD] [--part 1/4] [--out result.json]

A test that never fails says nothing. Every entry below is a safeguard of docs/RULES.md: where it is, and what is left of
it when somebody takes it out by mistake. The files are changed for a moment, so it only runs in a clean checkout.
"""
import argparse
import json
import os
import subprocess
import sys
import time

os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
SFTP, REMOTE, SSH, STORE, LOCAL = (f"src-tauri/src/{n}.rs" for n in ("sftp", "remote", "ssh", "store", "local"))
ROAM = "src/roamingCat.ts"
RUST = ["cargo", "test", "--locked", "--lib", "--manifest-path", "src-tauri/Cargo.toml"]
PAGE = ["npm", "test"]

# Where two of them guard the same thing, taking out one shows nothing: those are not in the list (a file that turned up
# on this PC after the question is refused before the download and once more when it gets its name).
# (rule, what is taken out, file, text, what is there instead, tests)
SAFEGUARDS = [
    ("R1", "내려받은 크기를 확인", SFTP, "if short && !", "if false && short && !", RUST),
    ("R1", "내려받는 동안 원본이 바뀌었는지 확인", SFTP, "if (before.size, before.mtime) == (after.size, after.mtime) || made_up {", "if true {", RUST),
    ("R1", "1초 안에 두 번 바뀐 파일을 다시 읽음", SFTP, "            if settled || made_up", "            if true || made_up", RUST),
    ("R1", "서버에서 이름이 같아지는 두 파일을 알아챔", SFTP, "if !self.stop.or(self.both_there(&op, first, &j.dest)).await? {", "if false {", RUST),
    ("R1", "건너뛴 것이 있으면 완료라고 하지 않음", "src/SftpView.tsx", '${t.skipped ? "끝남" : "완료"}', "완료", PAGE),
    ("R1", "올리는 동안 원본이 바뀌었는지 확인", SFTP, "if looks(src, j).await? == before && sent.size == before.0 && (sent.size > 0 || j.size == 0 || pass > 0) {", "if true {", RUST),
    ("R1", "저장하는 중인 파일의 앞부분을 전체로 치지 않음(올리기)", SFTP, "if more && only_grew(sent.size, before.0, j.size) {", "if more { return Ok(sent); }\n            if more {", RUST),
    ("R1", "읽는 동안 짧아진 파일을 전체로 치지 않음(올리기)", SFTP, " && sent.size >= before.0 {", " {", RUST),
    ("R1", "읽는 동안 짧아진 파일을 전체로 치지 않음(내려받기)", SFTP, "last = Some(got).filter(|_| !short);", "last = Some(got);", RUST),
    ("R1", "목록을 만들 때보다 짧은 앞부분을 전체로 치지 않음(내려받기)", SFTP, "now > l.size) && !only_grew(l.size, 0, j.size)", "now > l.size) && l.size == 0", RUST),
    ("R1", "서버에 다 올라갔는지 크기를 확인", SFTP, "there.filter(|there| *there < sent.size)", "there.filter(|_| false)", RUST),
    ("R1", "크기를 답하지 않으면 이름으로 다시 물음", SFTP, "        if there.is_none() {\n", "        if false {\n", RUST),
    ("R1", "서버가 달라는 것보다 많이 보내면 거절", REMOTE, "if data.len() > asked as usize {", "if false {", RUST),
    ("R1", "실패한 파일이 있으면 끝을 실패로", SFTP, "1 => Err(failures.remove(0).error),", "1 => Ok(pr.done),", RUST),
    ("R1", "디스크에 쓰였다는 서버의 답을 기다림", REMOTE, "self.file.raw.fsync(self.file.id()).await.map(drop)", "{ let _ = self.file.raw.fsync(self.file.id()).await; Ok::<(), SftpError>(()) }", RUST),
    ("R2", "원래 파일 안에 쓰기 전에 원래 내용을 복사", SFTP, "now.size.filter(|len| tmp.is_some() &&", "now.size.filter(|len| false && tmp.is_some() &&", RUST),
    ("R2", "덮어쓰는 파일의 권한을 따라감", SFTP, "if let Err(e) = local::same_rights(&dest, &tmp) {", "if let Err(e) = Ok::<(), std::io::Error>(()) {", RUST),
    ("R2", "임시 파일에 받고 이름을 바꿈", SFTP, "exact(new_part_name(&j.dest, std::path::MAIN_SEPARATOR))", "{ let _ = std::fs::remove_file(exact(&j.dest)); exact(&j.dest) }", RUST),
    ("R3", "멈춘 뒤 임시 파일을 지움", SFTP, "        for tmp in leftover {\n            tmp.remove(&c.r, &ch).await;", "        for tmp in leftover.into_iter().take(0) {\n            tmp.remove(&c.r, &ch).await;", RUST),
    ("R3", "만들라는 요청이 지우라는 요청보다 먼저 나감", REMOTE, "|cx| std::task::Poll::Ready(answer.poll_unpin(cx))", "|_| std::task::Poll::Ready(std::task::Poll::<SftpResult<Handle>>::Pending)", RUST),
    ("R3", "끊겨서 못 지운 임시 파일을 다시 연결하면 지움", SFTP, "unwrap_or_default();\n        if !old.is_empty() {", "unwrap_or_default();\n        if false && !old.is_empty() {", RUST),
    ("R4", "폴더 밖으로 나가는 이름을 거절", SFTP, "name.is_empty() || name == \".\" || name == \"..\" || name.contains('/') || name.contains('\\\\')", "name.is_empty()", RUST),
    ("R4", "장치 이름(CON)을 바꿈", SFTP, "    if is_device(&n) {", "    if false && is_device(&n) {", RUST),
    ("R5", "올리는 사이에 생긴 파일을 덮지 않음", SFTP, "Ok(_) => return Err(turned_up(&op)),", "Ok(_) => {}", RUST),
    ("R5", "내려받는 사이에 생긴 파일을 덮지 않음", SFTP, "local::put(&from, &to, replaces)", "local::put(&from, &to, true)", RUST),
    ("R5", "덮어쓰기에 동의한 뒤 서버에 생긴 파일을 덮지 않음", SFTP, "            if j.new {\n                return", "            if false {\n                return", RUST),
    ("R6", "바뀐 서버 지문을 막음", SSH, "Some(k) if k.fingerprint == fp => return Ok(true),", "Some(_) => return Ok(true),", RUST),
    ("R6", "지문을 못 읽으면 막음", SSH, "연결을 중단했습니다: {e}\"));\n                return Ok(false);", "연결을 중단했습니다: {e}\"));\n                return Ok(true);", RUST),
    ("R7", "저장하지 못한 비밀번호를 알림", SFTP, "let warning = ssh::maybe_save_password(state, &resolved, req);", "let _ = ssh::maybe_save_password(state, &resolved, req); let warning = None;", RUST),
    ("R8", "붙여 넣는 글의 끝 표시를 지움", "src/terminal.ts", "const clean = withoutPasteMarks(copied);", "const clean = copied;", PAGE),
    ("R8", "글자 순서를 뒤집는 문자를 가림", SFTP, "'\\u{2028}'..='\\u{202e}' | ", "", RUST),
    ("R9", "입력을 한 번에 하나씩 보냄", "src/inputQueue.ts", "if (!this.busy) void this.drain();", "void this.drain();", PAGE),
    ("R9", "끊긴 뒤의 입력을 이어 보내지 않음", "src/inputQueue.ts", "        // end of a command alone can be another command.\n        this.pending = \"\";", "", PAGE),
    ("R10", "화면이 그릴 때까지 출력을 멈춤", SSH, "*self.undrawn.lock() >= MOST", "false", RUST),
    ("R11", "세션 저장은 모두 되거나 하나도 안 됨", STORE, "        let c = conn.transaction()?;\n        c.execute(\n            \"INSERT INTO sessions", "        let mut c = conn.transaction()?;\n        c.set_drop_behavior(rusqlite::DropBehavior::Commit);\n        c.execute(\n            \"INSERT INTO sessions", RUST),
    ("R12", "냥이: 마우스가 그대로 지나감", "src/styles.css", "  overflow: hidden;\n  pointer-events: none;", "  overflow: hidden;", PAGE),
    ("R12", "냥이: 화면 읽기 프로그램에는 없음", "src/CatLayer.tsx", ' aria-hidden="true"', "", PAGE),
    ("R12", "냥이: 단추 위로 가지 않음", "src/CatLayer.tsx", "gap.offsetWidth - CELL", "gap.offsetWidth", PAGE),
    ("R12", "냥이: 도구 줄 밖으로 나오지 않음", "src/styles.css", "  overflow: hidden;\n  pointer-events: none;", "  pointer-events: none;", PAGE),
    ("R12", "냥이: 칸 위에 서지 않음", ROAM, '    yield* this.walk(() => this.x, "roam");\n', "", PAGE),
    ("R12", "냥이: 창이 커지면 칸 위에 남지 않음", ROAM, 'pose.startsWith("roam") ? Math.min(this.x, places.free) : places.free, places.right)', "true ? Math.min(this.x, places.free) : 0, places.right)", PAGE),
    ("R12", "냥이: 상자를 칸 위에 두지 않음", ROAM, "    this.box = clamp(this.box, places.free, places.right);\n", "", PAGE),
    ("R12", "냥이: 칸을 누르면 비킴", "src/CatLayer.tsx", "|| document.activeElement === input", "", PAGE),
    ("R12", "냥이: 글이 들어 있으면 비킴", "src/CatLayer.tsx", 'input.value !== "" || ', "", PAGE),
    ("R12", "냥이: 빨리 쳐도 더 자주 그리지 않음", ROAM, "if (this.leaving || ", "if (", PAGE),
    ("R12", "냥이: 옮기는 동안 앉음", "src/transfers.ts", "running.size > 0 || ", "", PAGE),
    ("R12", "냥이: 실패한 전송이 보이면 앉음", "src/transfers.ts", " || (tabId !== null && failed.has(tabId))", "", PAGE),
    ("R12", "냥이: 쉬다가 바로 만세를 부르지 않음", ROAM, "this.life(this.back())", "this.life(this.errand())", PAGE),
    ("R12", "냥이: 다른 창이 앞이면 멈춤", "src/CatLayer.tsx", " || !document.hasFocus()", "", PAGE),
    ("R12", "냥이: 자리가 없으면 멈춤", "src/CatLayer.tsx", " || el.hidden", "", PAGE),
    ("R12", "냥이: 움직임 줄이기 설정이면 앉음", "src/CatLayer.tsx", " || motion?.matches", "", PAGE),
    ("R12", "냥이: 숨겨진 창이면 멈춤", "src/CatLayer.tsx", " || document.hidden", "", PAGE),
    ("R12", "냥이: 없어질 때 타이머를 지움", "src/CatLayer.tsx", "      cat.end();\n", "", PAGE),
    ("R12", "냥이: 설정에서 끔", "src/App.tsx", "{settings.cat && <CatLayer", "{<CatLayer", PAGE),
]  # fmt: skip


def tests(cmd):
    p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace", timeout=1500, shell=os.name == "nt")
    return p.returncode, p.stdout


def failed(out):
    names = [x.split(" ... FAILED")[0].removeprefix("test ") for x in out.splitlines() if x.endswith(" ... FAILED")]
    return names + [x.split(" - ", 1)[1] for x in out.splitlines() if x.startswith("not ok ") and " - " in x]


def main(a):
    if subprocess.run(["git", "status", "--porcelain", "--untracked-files=no"], capture_output=True, text=True, check=True).stdout.strip():
        sys.exit("There are changes that are not committed. This script would mix with them.")
    chosen = [s for s in SAFEGUARDS if not a.only or a.only in s[0] + s[1]]
    part, parts = map(int, a.part.split("/"))
    chosen = chosen[part - 1 :: parts]
    for _, what, file, old, _, _ in chosen:
        if (n := open(file, encoding="utf-8").read().count(old)) != 1:
            sys.exit(f"{what}: this safeguard is in {file} {n} times. Bring the list up to date")
    for cmd in {tuple(s[5]) for s in chosen}:
        code, out = tests(list(cmd))
        if code:
            sys.exit("The tests fail with all safeguards in place:\n" + out[-6000:])
    result = []
    for rule, what, file, old, new, cmd in chosen:
        text, start = open(file, encoding="utf-8", newline="").read(), time.time()
        try:
            with open(file, "w", encoding="utf-8", newline="") as f:
                f.write(text.replace(old, new))
            code, out = tests(cmd)
        finally:
            with open(file, "w", encoding="utf-8", newline="") as f:
                f.write(text)
        by = failed(out)
        if code and not by:
            print(f"{what}: this did not even compile, so it says nothing:\n" + out[-3000:])
        result.append({"rule": rule, "safeguard": what, "noticed": bool(by), "by": by})
        print(f"{'알아챔' if by else '컴파일 안 됨' if code else '모름  '} {rule} {what} ({time.time() - start:.0f} s) {', '.join(by[:4])}", flush=True)
    seen = sum(r["noticed"] for r in result)
    print(f"안전장치 {len(result)}개를 하나씩 뺐을 때 시험이 알아챈 것: {seen}개")
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write("| 규칙 | 뺀 안전장치 | 알아챈 시험 |\n|---|---|---|\n" + "".join(f"| {r['rule']} | {r['safeguard']} | {', '.join(r['by'][:4]) or '**없음**'} |\n" for r in result))
    if a.out:
        with open(a.out, "w", encoding="utf-8") as f:
            json.dump(result, f, ensure_ascii=False, indent=1)
    sys.exit(seen != len(result))


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--only")
    p.add_argument("--part", default="1/1", help="so that several machines can share the work")
    p.add_argument("--out")
    main(p.parse_args())
