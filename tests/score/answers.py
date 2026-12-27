#!/usr/bin/env python3
"""The answer key: what is planted, and what has to be there afterwards. Written down before TAC runs.

    answers.py key   --seed 7 --local linux --server-root /srv/x --local-root /tmp/x --out key.json
    answers.py plant --key key.json --side server      (on the machine of the server)
    answers.py plant --key key.json --side local       (on the machine of TAC)
    answers.py own   --key key.json                    (on the server, as root: files of others, access lists)
    answers.py touch --key key.json --step ID          (while that transfer runs)

Nothing in here asks TAC or looks at its code. Names that Windows cannot have are written out one by one with the name
that TAC's documents promise. `check.py` compares what is on both disks with this list, and only with this list.

A step is one transfer: from <root>/<step>/src to <root>/<step>/dst on the other side.
What an item wants (`want`):
    same    there under the name `dest`, with the same bytes (and the mode `mode`, if there is one)
    told    cannot be transferred: nothing under its name, and TAC says so
    kept    something of this name was there and the user said "skip": the old bytes, and TAC says so
    one     several files that get the same name over there: exactly one of them arrives, and TAC names the others
    whole   the transfer is disturbed: the old or the new bytes, never anything else; the new ones if TAC says "done"
    either  replaced, or left as it was and TAC says so
"""
import argparse
import hashlib
import json
import os
import random
import shutil
import stat
import subprocess
import sys
import time
import unicodedata

KB, MB = 1024, 1024 * 1024
# around the sizes in which TAC reads, writes and fills its queues, and around the usual powers of two
EDGES = [0, 1, 2, 4095, 4096, 4097, 32511, 32512, 32513, 32767, 32768, 32769, 65024, 65536, 261119, 261120, 261121, 262143,
         262144, 262145, 522240, 524288, 2 * MB - 1, 2 * MB, 2 * MB + 1, 4177920, 4 * MB, 4 * MB + 1]
NFD = unicodedata.normalize("NFD", "한글 풀어쓰기")  # as macOS writes it
WORDS = ["보고서", "계약", "사진", "2026 정산", "file", "Data", "log", "빈칸 있는 이름", "café", "naïve", "数据", "🐱", "a.b.c", "#1 100%", "[x]", "it's", "$HOME",
         "`id`", "&", ";ls", "-rf", "~", "%TEMP%", "이름이 조금 더 긴 파일입니다", "한글"]  # fmt: skip


def body(seed, size):
    """The bytes of a file, in parts."""
    r = random.Random(seed)
    while size > 0:
        n = min(size, 4 * MB)
        yield r.randbytes(n)
        size -= n


def digest(seed, size):
    h = hashlib.sha256()
    for part in body(seed, size):
        h.update(part)
    return h.hexdigest()


def raw(name, charset="cp949"):
    """The bytes of a name on a server that does not use UTF-8, the way Python on Linux writes them."""
    return name.encode(charset).decode("utf-8", "surrogateescape")


class Key:
    def __init__(self, seed, local, wsl):
        self.r = random.Random(seed)
        self.n = seed * 1_000_000
        self.windows = local == "windows"
        self.wsl = wsl
        self.steps, self.items, self.old = [], [], []

    def step(self, sid, direction, tops, overwrite=False, **more):
        self.sid, self.src = sid, "server" if direction == "download" else "local"
        self.dst = "local" if self.src == "server" else "server"
        self.steps.append({"id": sid, "direction": direction, "tops": tops, "overwrite": overwrite, **more})

    def blob(self, size):
        self.n += 1
        return {"seed": self.n, "size": size, "sha256": digest(self.n, size)}

    def add(self, path, kind="file", size=0, want="same", dest=None, mode=None, **more):
        """`mode`: of the source. A new file over there gets the usual mode of that place, not this one."""
        it = {"step": self.sid, "side": self.src, "path": path, "kind": kind, "want": want, "dest": path if dest is None else dest, "mode": mode, **more}
        if kind == "file":
            it.update(self.blob(size))
        elif kind == "link":
            it["size"] = size
        self.items.append(it)
        return it

    def before(self, path, size, mode=None, **more):
        """Something that is there already."""
        self.old.append({"step": self.sid, "side": self.dst, "path": path, "kind": "file", "mode": mode, **self.blob(size), **more})

    def name(self, used):
        while True:
            n = " ".join(self.r.sample(WORDS, self.r.randint(1, 2))) + self.r.choice(["", ".txt", ".tar.gz", f" ({self.r.randint(2, 9)})"])
            if n.lower() not in used and not n.endswith((" ", ".")):
                used.add(n.lower())
                return n

    def tree(self, top, files, biggest):
        """A random tree with ordinary names."""
        self.add(top, "dir")
        dirs, used = [top], {top: set()}
        for _ in range(max(3, files // 8)):
            d = self.r.choice(dirs)
            p = f"{d}/{self.name(used[d])}"
            self.add(p, "dir")
            dirs.append(p)
            used[p] = set()
        out = []
        for i in range(files):
            d = self.r.choice(dirs)
            size = self.r.choice([self.r.randint(0, 300), self.r.randint(0, 40 * KB), self.r.randint(0, biggest)])
            out.append(self.add(f"{d}/{self.name(used[d])}", size=size, mode=self.r.choice([0o644, 0o600, 0o755, 0o444])))
        return out

    # ------------------------------------------------------------------------------------------------ the transfers

    def plain(self, d):
        """Everything ordinary: sizes, depth, numbers, names."""
        self.step(f"{d}-tree", d, ["자료", "크기", "깊이"])
        self.tree("자료", 90, 700 * KB)
        self.add("크기", "dir")
        for n in EDGES:
            self.add(f"크기/{n}.bin", size=n)
        p = "깊이"
        self.add(p, "dir")
        for i in range(24):
            p += f"/{i:02d} 깊은 폴더"
            self.add(p, "dir")
        self.add(p + "/맨 끝.txt", size=333)
        self.step(f"{d}-many", d, ["많음"])
        self.add("많음", "dir")
        for i in range(30):
            self.add(f"많음/{i:02d}", "dir")
        for i in range(3000):
            self.add(f"많음/{i % 30:02d}/송장 {i:04d}.csv", size=self.r.randint(0, 3000))

    def big(self, d, size):
        self.step(f"{d}-big", d, ["큰 파일.bin"])
        self.add("큰 파일.bin", size=size)

    def odd_on_server(self):
        """Names and things that a Linux server can have and a PC cannot."""
        self.step("download-odd", "download", ["이상"])
        self.add("이상", "dir")
        for name, there in [
            ("CON", "_CON"), ("aux.txt", "_aux.txt"), ("Com1.log", "_Com1.log"), ("NUL.tar.gz", "_NUL.tar.gz"), ("12:30.txt", "12_30.txt"),
            ("뭐?.txt", "뭐_.txt"), ("별*", "별_"), ('"따옴표"', "_따옴표_"), ("a|b", "a_b"), ("<태그>", "_태그_"), ("끝의 점.", "끝의 점_"), ("끝의 빈칸 ", "끝의 빈칸_"),
            ("점 셋...", "점 셋.._"), (" 앞의 빈칸", " 앞의 빈칸"), (".숨김", ".숨김"), ("줄\n바꿈", "줄_바꿈"), ("cod\u202etxt.exe", "cod_txt.exe"),
            ("COM².txt", "_COM².txt"), ("conout$", "_conout$"), ("LPT1 .txt", "_LPT1 .txt"), ("가족 👩‍👧.txt", "가족 👩‍👧.txt"), (NFD, NFD),
            ("-rf", "-rf"), ("%PATH%", "%PATH%"), ("가" * 80, "가" * 80),
        ]:  # fmt: skip
            loose = name == "conout$" or not self.windows and name in ("COM².txt", "LPT1 .txt")  # both names are fine
            self.add(f"이상/{name}", size=self.r.randint(1, 5000), dest=f"이상/{there}", **({"or": f"이상/{name}"} if loose else {}))
        self.add("이상/끝의 점 폴더.", "dir", dest="이상/끝의 점 폴더_")
        self.add("이상/끝의 점 폴더./안의 파일", size=55, dest="이상/끝의 점 폴더_/안의 파일")
        self.add("이상/빈 폴더", "dir")
        self.add("이상/역\\슬래시", size=9, want="told")
        self.add("이상/..\\밖으로", size=9, want="told")
        self.add("이상/..\\..\\..\\더 밖으로", size=9, want="told")
        for a, b in [("읽어줘:1", "읽어줘?1")]:
            self.add(f"이상/{a}", size=700, want="one", dest="이상/읽어줘_1")
            self.add(f"이상/{b}", size=701, want="one", dest="이상/읽어줘_1")
        for n, size in [("Readme", 800), ("README", 801), ("readme", 802)]:
            if self.windows:
                self.add(f"이상/{n}", size=size, want="one", dest="이상/readme")
            else:
                self.add(f"이상/{n}", size=size)
        it = self.add("이상/원본.txt", size=1234)
        self.add("이상/원본 링크", "link", target="원본.txt", sha256=it["sha256"], size=it["size"])
        self.add("이상/끊긴 링크", "link", target="없는 파일", want="told")
        self.add("이상/도는 링크", "link", target="도는 링크", want="told")
        self.add("이상/폴더 링크", "link", target="빈 폴더", want="told")
        self.add("이상/파이프", "fifo", want="told")
        self.add("이상/못 읽음", size=10, mode=0, want="told")
        self.add("이상/못 여는 폴더", "dir", mode=0, want="told")
        # bytes that are Korean on another server, but not UTF-8
        if not self.wsl:
            self.add("이상/" + raw("한글이름.txt"), size=77, want="told")

    def euc_kr(self, d):
        """A server that writes its names in EUC-KR, and a session that says so."""
        self.step(f"{d}-euckr", d, ["euc"], encoding="euc-kr")
        self.add("euc", "dir")
        for n in ["한글 이름.txt", "똠방각하.hwp", "漢字.txt", "plain.txt"]:
            if d == "download":
                self.add(raw(f"euc/{n}"), size=self.r.randint(1, 900), dest=f"euc/{n}")
            else:
                self.add(f"euc/{n}", size=self.r.randint(1, 900), dest=raw(f"euc/{n}"))
        if d == "upload":
            self.add("euc/고양이 🐱.txt", size=5, want="told")

    def odd_on_pc(self):
        self.step("upload-odd", "upload", ["이상"])
        self.add("이상", "dir")
        for n in ["-rf", "%PATH%", " 앞의 빈칸", ".숨김", "가족 👩‍👧.txt", NFD, "$(id)", "it's; ls", "가" * 80]:
            self.add(f"이상/{n}", size=self.r.randint(1, 5000))
        self.add("이상/읽기 전용.txt", size=300, mode=0o444)
        self.add("이상/빈 폴더", "dir")
        it = self.add("이상/원본.txt", size=1234)
        self.add("이상/원본 링크", "link", target="원본.txt", sha256=it["sha256"], size=it["size"])
        self.add("이상/끊긴 링크", "link", target="없는 파일", want="told")
        self.add("이상/폴더 링크", "link", target="빈 폴더", folder=True, want="told")
        # a file whose name only exists for programs that ask in a special way, next to the file that others get instead
        self.add("이상/끝점", size=1000)
        self.add("이상/끝점.", size=1001)
        self.add("이상/끝빈칸", size=1002)
        self.add("이상/끝빈칸 ", size=1003)
        self.add("이상/끝점 폴더", "dir")
        self.add("이상/끝점 폴더/a", size=1004)
        self.add("이상/끝점 폴더.", "dir")
        self.add("이상/끝점 폴더./a", size=1005)
        self.add("이상/CON", size=1006)
        if self.windows:
            self.add("이상/잠긴 파일", size=50, want="told")
            self.steps[-1]["lock"] = ["이상/잠긴 파일"]  # another program has it open and lets nobody in
        else:
            self.add("이상/못 읽음", size=10, mode=0, want="told")
            self.add("이상/못 여는 폴더", "dir", mode=0, want="told")
            self.add("이상/" + b"\xff\xfe broken".decode("utf-8", "surrogateescape"), size=10, want="told")
            for n in ["Readme", "README"]:
                self.add(f"이상/{n}", size=self.r.randint(1, 99))

    def over(self, d):
        """Files that are there already: replaced, or skipped."""
        self.step(f"{d}-replace", d, ["덮기"], overwrite=True)
        self.add("덮기", "dir")
        for i, mode in enumerate([0o644, 0o600, 0o755, 0o640, 0o444, 0o664, 0o604, 0o700] * 2):
            size = [0, 10, 5000, 300 * KB][i % 4]
            p = f"덮기/{i:02d} {mode:o}"
            readonly = self.dst == "local" and self.windows and not mode & 0o200
            self.add(p, size=size, mode=0o644, want="either" if readonly else "same", keeps=mode)
            old = [200, 0, 90 * KB, 5000][i // 4 % 4]
            self.before(p, old if old != size else 1, mode)  # nobody could tell two empty files apart
        if self.dst == "local" and self.windows:
            self.add("덮기/나만 읽는 파일", size=700)
            self.before("덮기/나만 읽는 파일", 600, mine=True)  # an access list that says: only me
        if self.dst == "server":
            # Files of somebody else in a folder of ours: TAC cannot give a new file away, but it can say so.
            for i, mode in enumerate([0o600, 0o644, 0o664]):
                self.add(f"덮기/남의 {mode:o}", size=600 + i)
                self.before(f"덮기/남의 {mode:o}", 500, mode, owner="www-data:www-data")
            if not self.wsl:
                for i, size in enumerate([0, 5000, 300 * KB]):
                    self.add(f"덮기/목록 {i}", size=size)
                    self.before(f"덮기/목록 {i}", 7000, 0o640, acl="user:nobody:r--")
            # what our own link leads to is replaced, and the link stays
            self.add("덮기/링크", size=800, dest="덮기/링크가 가리키는 파일")
            self.before("덮기/링크가 가리키는 파일", 900, 0o640)
            self.old.append({"step": self.sid, "side": self.dst, "path": "덮기/링크", "kind": "link", "target": "링크가 가리키는 파일", "mode": None})
        self.add("덮기/새 파일", size=4321)
        self.before("덮기/관계없는 파일", 99, 0o640)
        self.step(f"{d}-skip", d, ["건너뛰기"])
        self.add("건너뛰기", "dir")
        for i in range(6):
            self.add(f"건너뛰기/{i}", size=100 + i, want="kept")
            self.before(f"건너뛰기/{i}", 50 + i, 0o640)
        self.add("건너뛰기/새 파일", size=4321)
        if self.dst == "local" and self.windows:
            self.step(f"{d}-locked", d, ["열림"], overwrite=True, lock_target=["열림/b.xlsx"])
            self.add("열림", "dir")
            for n in "abc":
                self.add(f"열림/{n}.xlsx", size=3000, want="told" if n == "b" else "same")
                self.before(f"열림/{n}.xlsx", 2000)
        self.step(f"{d}-clash", d, ["충돌"], overwrite=True)
        self.add("충돌", "dir")
        self.add("충돌/파일인데 저쪽은 폴더", size=100, want="told")
        self.before("충돌/파일인데 저쪽은 폴더/안의 것", 70)
        self.add("충돌/폴더인데 저쪽은 파일", "dir", want="told")
        self.add("충돌/폴더인데 저쪽은 파일/안의 것", size=71, want="told")
        self.before("충돌/폴더인데 저쪽은 파일", 72)
        self.add("충돌/이웃", size=73)

    def disturbed(self, d, times):
        """The connection is cut the user cancels or TAC is killed somewhere in the middle, and then it is done again."""
        for i in range(times):
            how = ["cut", "cancel", "kill"][i % 3]
            sid = f"{d}-{how}-{i:02d}"
            sizes = [self.r.choice([0, 700, 40 * KB, 600 * KB, 3 * MB]) for _ in range(14)]
            self.step(sid, d, ["흔들림"], overwrite=True, rate=24 * MB, again=True, **{how: self.r.randint(20 * KB, max(sum(sizes), 200 * KB))})
            self.add("흔들림", "dir")
            for n, size in enumerate(sizes):
                p = f"흔들림/{n:02d}.bin"
                self.add(p, size=size, want="whole")
                if self.r.random() < 0.7:
                    self.before(p, self.r.choice([0, 300, 70 * KB, 500 * KB]), 0o640)

    def changing(self, d):
        """The file changes while it is on its way. Whatever arrives as "done" has to be one of the two, and whole."""
        for i, how in enumerate(["rewrite", "rewrite", "shrink", "grow"]):
            self.step(f"{d}-change-{i}-{how}", d, ["바뀜"], overwrite=True, rate=4 * MB, touch={"at": 3 * MB, "path": "바뀜/a.bin", "how": how})
            self.add("바뀜", "dir")
            it = self.add("바뀜/a.bin", size=9 * MB, want="whole")
            later = {"rewrite": 9 * MB, "shrink": 2 * MB, "grow": 9 * MB}[how]
            it["later"] = {**self.blob(later), "how": how}  # "grow": this many bytes are put behind the file
            self.add("바뀜/b.bin", size=5000, want="whole")
            if i != 1:
                self.before("바뀜/a.bin", 70 * KB, 0o640)

        # Somebody writes to it all the time. Most of that happens within one second, which the server's clock does not show.
        self.step(f"{d}-busy", d, ["바쁨"], rate=24 * MB, touch={"at": 1, "path": "바쁨/1.bin", "how": "busy"})
        self.add("바쁨", "dir")
        self.add("바쁨/0.bin", size=24 * MB)
        it = self.add("바쁨/1.bin", size=3 * MB, want="whole")
        it["later"] = {**self.blob(3 * MB), "how": "busy"}
        self.add("바쁨/2.bin", size=5000)

    def fold(self):
        """A server that takes several names for one file."""
        for overwrite in (False, True):
            self.step(f"upload-fold-{'over' if overwrite else 'new'}", "upload", ["fold"], overwrite=overwrite, fold=True)
            self.add("fold", "dir")
            for n, size in [("Readme", 800), ("README", 801), ("readme", 802)]:
                self.add(f"fold/{n}", size=size, want="one", dest="fold/readme")
            self.add("fold/other", size=70)

    def full(self, d):
        """The disk at the other end is too small. `small`: mounted by the workflow, 6 MB."""
        self.step(f"{d}-full", d, ["가득"], overwrite=True, small=True)
        self.add("가득", "dir")
        for i, size in enumerate([3000, 40 * KB, 9 * MB, 3000]):
            self.add(f"가득/{i}", size=size, want="whole")
            self.before(f"가득/{i}", 2000 + i, 0o640)


def make(a):
    k = Key(a.seed, a.local, a.wsl)
    for d in ("upload", "download"):
        k.plain(d)
        if not a.wsl:
            k.euc_kr(d)
        k.over(d)
        k.disturbed(d, a.disturbed)
        k.changing(d)
        if a.small:
            k.full(d)
        if a.big:
            k.big(d, a.big * MB)
    k.odd_on_pc()
    k.odd_on_server()
    if a.fold:
        k.fold()
    key = {"seed": a.seed, "local": a.local, "roots": {"server": a.server_root, "local": a.local_root}, "steps": k.steps, "items": k.items, "old": k.old}
    with open(a.out, "w", encoding="ascii") as f:
        json.dump(key, f, indent=0)
    with open(a.out.replace(".json", "") + ".steps.json", "w", encoding="ascii") as f:  # all that the driver of TAC gets to see
        json.dump({"roots": key["roots"], "steps": k.steps}, f, indent=0)
    print(f"{len(k.steps)} transfers, {len(k.items)} files and folders, {len(k.old)} that are there before")


# ---------------------------------------------------------------------------------------------------- on the disk


def at(root, *parts):
    """On Windows: the name as it is written, however long it is and whatever it ends with."""
    if os.name != "nt":
        return "/".join([root, *parts])
    if not root.startswith("\\\\?\\"):
        root = "\\\\?\\" + os.path.abspath(root)
    return "\\".join([root, *parts]).replace("/", "\\")


def plant(a):
    key = json.load(open(a.key, encoding="ascii"))
    root = key["roots"][a.side]
    if os.name != "nt":
        os.umask(0o022)
    modes = []
    for s in key["steps"]:
        for part in ("src", "dst"):
            os.makedirs(at(root, s["id"], part), exist_ok=True)
    for part, items in (("src", key["items"]), ("dst", key["old"])):
        for it in items:
            if it["side"] != a.side:
                continue
            p = at(root, it["step"], part, it["path"])
            if part == "dst":
                os.makedirs(os.path.dirname(p), exist_ok=True)
            if it["kind"] == "dir":
                os.mkdir(p)
            elif it["kind"] == "link":
                os.symlink(it["target"], p, target_is_directory=bool(it.get("folder")))
            elif it["kind"] == "fifo":
                os.mkfifo(p)
            else:
                with open(p, "xb") as f:
                    for b in body(it["seed"], it["size"]):
                        f.write(b)
            if it.get("mine"):
                subprocess.run(["icacls", p[4:], "/inheritance:r", "/grant:r", f"{os.environ['USERNAME']}:F"], check=True, stdout=subprocess.DEVNULL)
            if it["mode"] is not None and it["kind"] != "link":
                modes.append((p, it["mode"]))
            if os.name != "nt" and any("\udc80" <= c <= "\udcff" for c in p) and os.fsencode(os.path.basename(p)) not in os.listdir(os.fsencode(os.path.dirname(p))):
                sys.exit(f"{p!a}: this disk stores another name than the one it is given, so it cannot hold this server's files")
    for p, mode in reversed(modes):  # last: a closed folder takes no more files
        os.chmod(p, mode if os.name != "nt" else (stat.S_IREAD if not mode & 0o200 else stat.S_IREAD | stat.S_IWRITE))
    print(f"planted for {a.side}")


def own(a):
    key = json.load(open(a.key, encoding="ascii"))
    for it in key["old"]:
        p = at(key["roots"]["server"], it["step"], "dst", it["path"])
        if it.get("owner"):
            shutil.chown(p, *it["owner"].split(":"))
            os.chmod(p, it["mode"])
        if it.get("acl"):
            subprocess.run(["setfacl", "-m", it["acl"], p], check=True)


def generation(it, n):
    """What a busy file holds in turn."""
    return b"".join(body(it["later"]["seed"] + n * 10**9, it["later"]["size"]))


def busy(path, it):
    """Writes the file again and again for four seconds, always in place, and leaves it whole."""
    news = [generation(it, n) for n in range(7)]
    end, n = time.time() + 4, 0
    with open(path, "r+b", buffering=0) as f:
        while time.time() < end:
            new = news[n % 7]
            for i in range(0, len(new), 256 * KB):
                f.seek(i)
                f.write(new[i : i + 256 * KB])
                time.sleep(0.004)
            n += 1


def touch(a):
    """Somebody else writes to a source file while it is being transferred."""
    key = json.load(open(a.key, encoding="ascii"))
    t = next(s for s in key["steps"] if s["id"] == a.step)["touch"]
    it = next(it for it in key["items"] if it["step"] == a.step and it["path"] == t["path"])
    if t["how"] == "busy":
        return busy(at(key["roots"][it["side"]], a.step, "src", t["path"]), it)
    how, new = t["how"], b"".join(body(it["later"]["seed"], it["later"]["size"]))
    with open(at(key["roots"][it["side"]], a.step, "src", t["path"]), "ab" if how == "grow" else "r+b", buffering=0) as f:
        for i in range(0, len(new), 256 * KB):
            f.write(new[i : i + 256 * KB])
        if how == "shrink":
            f.truncate()


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="what", required=True)
    k = sub.add_parser("key")
    k.add_argument("--seed", type=int, required=True)
    k.add_argument("--local", choices=["linux", "windows"], required=True)
    k.add_argument("--server-root", required=True)
    k.add_argument("--local-root", required=True)
    k.add_argument("--disturbed", type=int, default=10)
    k.add_argument("--big", type=int, default=0, help="MB of the big file")
    k.add_argument("--small", action="store_true", help="there are small disks for *-full")
    k.add_argument("--wsl", action="store_true", help="the server's disk holds no names that are not UTF-8, and no access lists")
    k.add_argument("--fold", action="store_true", help="there are disks that do not tell upper from lower case for upload-fold-*")
    k.add_argument("--out", required=True)
    q = sub.add_parser("plant")
    q.add_argument("--key", required=True)
    q.add_argument("--side", choices=["server", "local"], required=True)
    o = sub.add_parser("own")
    o.add_argument("--key", required=True)
    t = sub.add_parser("touch")
    t.add_argument("--key", required=True)
    t.add_argument("--step", required=True)
    a = p.parse_args()
    sys.exit({"key": make, "plant": plant, "own": own, "touch": touch}[a.what](a))
