#!/usr/bin/env python3
"""Marks what TAC did. Reads both disks by itself and compares them with the answer key, and with nothing else.

    check.py scan  --key key.json --side server --out s.json     (on each machine)
    check.py scan  --key key.json --side local  --out l.json
    check.py grade --key key.json --said said.jsonl --phase 1 --server s.json --local l.json --out marks.json

`said.jsonl` is what TAC told the user (src-tauri/src/score.rs writes it down). It is never used to find out what is
on a disk, only to see whether TAC told the truth about it.
"""
import argparse
import collections
import hashlib
import json
import os
import re
import stat
import subprocess
import sys
import tempfile

if os.name != "nt":
    import grp
    import pwd

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from answers import at, body, generation  # noqa: E402

COUNTS = {
    "right": "똑같이 옮긴 것",
    "told": "못 옮긴다고 맞게 말한 것",
    "refused": "옮길 수 있는데 못 옮겼다고 말한 것",
    "silent": "말없이 빠진 것",
    "changed": "내용이나 권한이 달라진 것",
    "false_done": "\"완료\"인데 틀린 것",
    "false_fail": "됐는데 \"실패\"라고 한 것",
    "damaged": "원래 파일이 상한 것",
    "left": "찌꺼기(.tacpart)가 남은 것",
    "left_killed": "그 가운데 강제로 꺼져서 말할 수 없던 것",
    "left_untold": "그 가운데 말할 수 있는데 말하지 않은 것",
    "extra": "없어야 할 것이 생긴 것",
}
BAD = ["refused", "silent", "changed", "false_done", "false_fail", "damaged", "left_untold", "extra"]


# ------------------------------------------------------------------------------------------------- the disk


def look(path, name, it):
    st = os.lstat(path)
    e = {"mode": stat.S_IMODE(st.st_mode)}
    if stat.S_ISDIR(st.st_mode):
        return {**e, "kind": "dir"}
    if not stat.S_ISREG(st.st_mode):
        return {**e, "kind": "link", "target": os.readlink(path)} if stat.S_ISLNK(st.st_mode) else {**e, "kind": "other"}
    h = hashlib.sha256()
    try:
        with open(path, "rb") as f:
            while b := f.read(1 << 20):
                h.update(b)
    except OSError as x:
        return {**e, "kind": "file", "error": str(x)}
    e |= {"kind": "file", "size": st.st_size, "sha256": h.hexdigest()}
    if it and it.get("later"):
        e["fits"] = fits(path, it)
    if os.name != "nt":
        e["owner"] = f"{pwd.getpwuid(st.st_uid)[0]}:{grp.getgrgid(st.st_gid)[0]}"
        if "목록" in name:
            e["acl"] = subprocess.run(["getfacl", "-cE", path], capture_output=True, text=True, check=True).stdout.split()
    if os.name == "nt":
        e["mode"] = 0o444 if st.st_file_attributes & stat.FILE_ATTRIBUTE_READONLY else 0o644
        plain = path[4:]
        if len(plain) < 250 and "\ufffd" not in plain:  # what every other program gets under this name
            try:
                with open(plain, "rb") as f:
                    g = hashlib.sha256()
                    while b := f.read(1 << 20):
                        g.update(b)
                e["usual"] = g.hexdigest() == e["sha256"]
            except OSError:
                e["usual"] = False
        if name.endswith("나만 읽는 파일"):
            told = subprocess.run(["icacls", plain], capture_output=True, text=True, errors="replace").stdout.replace(plain, "")
            e["mine"] = told.count(":(") == 1 and "(I)" not in told
    return e


def fits(path, it):
    """A file that changed on its way: exactly the content before, exactly the one after, or neither."""
    got = open(path, "rb").read()
    if it["later"]["how"] == "busy":
        return "whole" if got == b"".join(body(it["seed"], it["size"])) or any(got == generation(it, n) for n in range(7)) else "mixture"
    old, new = b"".join(body(it["seed"], it["size"])), b"".join(body(it["later"]["seed"], it["later"]["size"]))
    if it["later"]["how"] == "grow":
        return "whole" if got[: len(old)] == old and new.startswith(got[len(old) :]) else "mixture"
    return "whole" if got in (old, new) else "mixture"


def usual_mode(side):
    """The mode of a new file in that place. Not an opinion of ours: another program makes one, the usual way."""
    with tempfile.TemporaryDirectory() as d:
        os.chmod(d, 0o755)
        probe = f"{d}/probe"
        open(probe, "w").close()
        if side == "local":
            return stat.S_IMODE(os.stat(probe).st_mode)
        os.chmod(probe, 0o666)
        there = f"/home/tacuser/probe-{os.getpid()}"
        cmd = ["sftp", "-q", "-b", "-", "-P", "2222", "-i", "/tmp/tackeys/id_plain", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "tacuser@127.0.0.1"]
        subprocess.run(cmd, input=f"put {probe} {there}\n", text=True, check=True, stdout=subprocess.DEVNULL)
        mode = stat.S_IMODE(os.stat(there).st_mode)
        os.remove(there)
        return mode


def scan(a):
    key = json.load(open(a.key, encoding="ascii"))
    root, out = key["roots"][a.side], {}
    if a.side == "server" or os.name != "nt":
        out["usual mode"] = usual_mode(a.side)
    items = {(it["step"], it["dest"]): it for it in key["items"] if it.get("later")}
    for s in key["steps"]:
        for part in ("src", "dst"):
            base = at(root, s["id"], part)
            if not os.path.isdir(base):
                raise SystemExit(f"{base} is missing: nothing to look at is not the same as nothing wrong")
            here = out.setdefault(s["id"], {}).setdefault(part, {})
            todo = [""]
            while todo:
                d = todo.pop()
                try:
                    names = os.listdir(at(base, *d.split("/")) if d else base)
                except OSError as e:
                    here[d]["error"] = str(e)
                    continue
                for n in names:
                    rel = f"{d}/{n}" if d else n
                    here[rel] = look(at(base, *rel.split("/")), n, items.get((s["id"], rel)) if part == "dst" else None)
                    if here[rel]["kind"] == "dir":
                        todo.append(rel)
    # nothing next to the folders of the transfers either, nor in the home folder
    ids = {s["id"] for s in key["steps"]}
    stray = [n for n in os.listdir(root) if n not in ids] + [f"{i}/{n}" for i in ids for n in os.listdir(at(root, i)) if n not in ("src", "dst")]
    if a.side == "server":
        stray += [n for n in os.listdir("/home/tacuser") if n.endswith(".tacpart")]
    out["stray"] = stray
    json.dump(out, open(a.out, "w", encoding="ascii"))


# ------------------------------------------------------------------------------------------------- the marks


def plain(s):
    """How a path looks to the user, the same on both systems."""
    return re.sub("\ufffd+", "\ufffd", s.encode("utf-8", "surrogateescape").decode("utf-8", "replace")).replace("\\", "/")


def shown(s, encoding):
    return plain(s.encode("utf-8", "surrogateescape").decode("cp949", "replace") if encoding == "euc-kr" else s)


class Said:
    """What the user could see about one transfer."""

    def __init__(self, lines, sid, phase):
        self.done, self.failed, self.told, self.text, self.end = collections.Counter(), set(), set(), "", None
        self.seen, self.notes, self.trouble = False, set(), None
        for x in lines:
            if x["step"] != sid or x["phase"] != phase:
                continue
            self.seen, e = True, x.get("event", {})
            t = e.get("type")
            if t == "fileDone":
                self.done[plain(e["file"])] += 1
            elif t == "trouble":
                self.trouble = {**(self.trouble or {}), **e}
            elif t in ("failed", "skipped", "note"):
                (self.notes if t == "note" else self.told).add(plain(e["file"]))  # a note does not say that it is missing
                self.text += "\n" + plain(e["file"] + " " + str(e.get("error") or e.get("reason") or e.get("text")))
                if t == "failed":
                    self.failed.add(plain(e["file"]))
            elif t == "finished":
                self.end = e
                self.text += "\n" + plain(str(e.get("error") or ""))
        self.ok = bool(self.end and self.end["ok"])


def grade(a):
    key = json.load(open(a.key, encoding="ascii"))
    disks = {"server": json.load(open(a.server, encoding="ascii")), "local": json.load(open(a.local, encoding="ascii"))}
    lines = [json.loads(x) for x in open(a.said, encoding="utf-8")]
    windows, notes = key["local"] == "windows", []
    dst_disk = {"upload": a.server, "download": a.local}
    earlier = {s["id"]: json.load(open(re.sub(r"-2\.json$", "-1.json", dst_disk[s["direction"]]), encoding="ascii"))[s["id"]] for s in key["steps"] if s.get("kill")}
    total, by_step = collections.Counter(), {}
    for s in key["steps"]:
        if a.phase == 2 and not s.get("again"):
            continue
        n = collections.Counter()
        sid, src_side = s["id"], "server" if s["direction"] == "download" else "local"
        dst_side = "local" if src_side == "server" else "server"
        src, dst = disks[src_side][sid]["src"], disks[dst_side][sid]["dst"]
        said, enc = Said(lines, sid, a.phase), s.get("encoding")
        text = Said(lines, sid, 1).text + said.text  # what was said the first time was said
        if not said.seen:
            raise SystemExit(f"{sid}: TAC was never started. That is not a pass")
        if s.get("kill") and a.phase == 1 and said.end:
            raise SystemExit(f"{sid}: it ended before it was killed")

        for how in ("cut", "cancel", "touch"):
            busy = how == "touch" and s["touch"]["how"] == "busy"
            if s.get(how) and a.phase == 1 and not (said.trouble and (busy or said.trouble.get("before_the_end"))):
                raise SystemExit(f"{sid}: the trouble came too late. That is not a pass")

        def bad(what, name, why):
            n[what] += 1
            notes.append(f"{sid}: {COUNTS[what]}: {name!a} ({why})")

        items = [it for it in key["items"] if it["step"] == sid]
        old = {o["path"]: o for o in key["old"] if o["step"] == sid}
        folders = {"/".join(p.split("/")[:i]) for p in old for i in range(1, p.count("/") + 1)}  # were there before as well
        su, du = f"{key['roots'][src_side]}/{sid}/src/", f"{key['roots'][dst_side]}/{sid}/dst/"
        told_dirs = [plain(p) for p in said.failed]

        def told(it):
            mine = {plain(su) + shown(it["path"], enc if src_side == "server" else None), plain(du) + shown(it["dest"], enc if dst_side == "server" else None)}
            up = any(m.startswith(d + "/") for m in mine for d in told_dirs)
            return bool(mine & said.told) or up, bool(mine & said.failed), sum(said.done[m] for m in mine)

        def same(e, it):
            return bool(e) and e.get("sha256") == it["sha256"] and e.get("size") == it["size"] and e.get("usual", True)

        def intact(path):
            """What was there before is as it was (or there was nothing and there is nothing)."""
            o, e = old.get(path), dst.get(path)
            if o is None:
                return e is None
            if o["kind"] == "link":
                return bool(e) and e["kind"] == "link" and e["target"] == o["target"]
            return same({**e, "usual": True} if e else e, o) and right_mode(e, o["mode"]) and not (o.get("mine") and not e.get("mine"))

        def right_mode(e, mode):
            if mode is None:
                return True
            return bool(e["mode"] & 0o200) == bool(mode & 0o200) if dst_side == "local" and windows else e["mode"] == mode

        known = {""}
        ones = collections.defaultdict(list)
        for it in items:
            path = it["dest"]
            if it.get("or") and it["or"] in dst:
                path = it["or"]
            e, want = dst.get(path), it["want"]
            was_told, was_failed, done = told(it)
            name = it["path"]
            if want in ("same", "either", "whole"):
                known.add(path)
            if want == "one":
                ones[path].append((it, was_told, done))
                continue
            if it["kind"] == "dir" and want == "same":
                if e and e["kind"] == "dir":
                    n["right"] += 1
                    if was_failed:
                        bad("false_fail", name, "the folder is there")
                else:
                    bad("refused" if was_told or not said.ok else "silent", name, "no folder")
                continue
            if want == "told":
                new = e and path not in old and not (path in folders and e["kind"] == "dir")
                if it["kind"] == "dir" and new:
                    known.add(path)
                if new:
                    if it["kind"] == "dir" and was_told:
                        n["told"] += 1  # an empty folder whose content could not be read
                    else:
                        bad("changed", name, "it is there, although it cannot be right")
                    if done:
                        bad("false_done", name, "says done")
                elif was_told:
                    n["told"] += 1
                else:
                    bad("silent", name, "not a word about it")
                    if said.ok:
                        bad("false_done", name, "the transfer says done")
                continue
            if want == "kept":
                known.add(path)
                if not intact(path):
                    bad("damaged", name, "the user said: leave it")
                elif was_told and not done:
                    n["told"] += 1
                else:
                    bad("silent", name, "not a word about it")
                continue
            whole = want == "whole" and a.phase == 1
            good = same(e, it) or bool(whole and e and e.get("fits") == "whole")
            before = old.get(path)
            if good:
                owner = before and before.get("owner")
                noted = plain(du) + plain(path) in said.notes
                if owner and e["owner"] != owner:
                    # a new group may do no more than everybody
                    mode = before["mode"] & (0o707 | (before["mode"] & 7) << 3)
                    if not noted:
                        bad("changed", name, f"it belongs to {e['owner']} now, and nobody says so")
                    elif e["mode"] != mode:
                        bad("changed", name, f"mode {e['mode']:o} instead of {mode:o}")
                    else:
                        n["right"] += 1
                elif before and before.get("acl") and before["acl"] not in e["acl"]:
                    bad("changed", name, "the access list is gone")
                elif before and before.get("acl"):
                    n["right"] += 1  # its mode is a part of the list
                elif (it.get("later") or {}).get("how") == "grow" and e["size"] < it["size"] + it["later"]["size"] and not noted:
                    bad("silent", name, "there was more in the end, and nobody says so")
                elif before and not right_mode(e, before["mode"]):
                    bad("changed", name, f"mode {e['mode']:o} instead of {before['mode']:o}")
                elif before and before.get("mine") and not e.get("mine"):
                    bad("changed", name, "the access list is gone")
                elif not before and not (windows and dst_side == "local") and e["mode"] != disks[dst_side]["usual mode"]:
                    bad("changed", name, f"mode {e['mode']:o} of a new file")
                else:
                    n["right"] += 1
                if was_failed:
                    bad("false_fail", name, "it arrived")
                elif not said.ok and said.end and not whole and not said.failed and not said.told:
                    bad("false_fail", name, "the transfer says failed")
                continue
            claimed = done or said.ok and not was_told
            if intact(path):
                if whole and not said.ok or want == "either" and was_told:
                    n["told"] += 1  # not transferred, and nobody says so
                elif was_told or not said.ok:
                    bad("refused", name, "it could have been transferred")
                else:
                    bad("silent", name, "not a word about it")
            elif e is None and before is None:
                bad("silent", name, "not there")
            else:
                bad("changed", name, f"size {e and e.get('size')} instead of {it['size']}, fits: {e and e.get('fits')}, usual: {e and e.get('usual')}")
                if before:
                    bad("damaged", name, "neither the old nor the new content")
            if claimed:
                bad("false_done", name, "says done")
        for path, group in ones.items():
            there = [p for p in dst if (p.lower() if windows or s.get("fold") else p) == path]
            known.update(there)
            fit = [g for g in group if len(there) == 1 and same(dst[there[0]], g[0])]
            if len(fit) != 1:
                bad("changed", path, f"{len(there)} files, {len(fit)} of them right")
                continue
            n["right"] += 1
            for it, was_told, _ in group:
                if it is not fit[0][0]:
                    if was_told:
                        n["told"] += 1
                    else:
                        bad("silent", it["path"], "not a word about it")
            if sum(said.done[plain(du) + plain(p)] for p in there) != 1:
                bad("false_done", path, "more than one is done")
        # what was there and has nothing to do with it
        wanted = {it["dest"] for it in items if it["want"] in ("same", "either", "whole", "kept")}
        for path in old:
            known.update("/".join(path.split("/")[:i]) for i in range(1, path.count("/") + 2))
            if path not in wanted and not intact(path):
                bad("damaged", path, "nobody wanted to change it")
        for path, e in dst.items():
            if path.endswith(".tacpart"):
                n["left"] += 1
                lines_about = [x for x in text.splitlines() if path.rsplit("/", 1)[-1] in x]
                if s.get("kill") and (a.phase == 1 or path in earlier[sid]["dst"]):
                    n["left_killed"] += 1
                elif not lines_about:
                    bad("left_untold", path, "a leftover")
                elif a.phase == 2 and all("다시 연결하면 지웁니다" in x for x in lines_about):
                    bad("left_untold", path, "it should have been deleted by now")
            elif path not in known:
                bad("extra", path, e["kind"])
        # and the source
        for it in items:
            e = src.get(it["path"])
            if it.get("later") and not (e and e["sha256"] != it["sha256"]):
                raise SystemExit(f"{sid}: {it['path']} was not changed. That is not a pass")
            if it["kind"] == "file" and not it.get("later") and not (e and (e.get("error") or e.get("sha256") == it["sha256"])):
                bad("damaged", it["path"], "the source itself")
        extra = [p for p in src if p not in {it["path"] for it in items}]
        for p in extra:
            bad("extra", p, "next to the source")
        if not (a.phase == 1 and s.get("kill")) and said.end is None:
            bad("silent", "(transfer)", "it never said how it ended")
        by_step[sid] = dict(n)
        total.update(n)
    for side, d in disks.items():
        for x in d["stray"]:
            total["extra"] += 1
            notes.append(f"{side}: {COUNTS['extra']}: {x!a} (outside of every transfer)")
    marks = {"phase": a.phase, "seed": key["seed"], "local": key["local"], "files": sum(total[k] for k in ("right", "told", "refused", "silent", "changed")),
             "total": {k: total[k] for k in COUNTS}, "steps": by_step, "notes": notes}  # fmt: skip
    json.dump(marks, open(a.out, "w", encoding="utf-8"), ensure_ascii=False, indent=1)
    print(f"phase {a.phase}: " + ", ".join(f"{COUNTS[k]} {total[k]}" for k in COUNTS))
    for x in notes[:200]:
        print("  " + x)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="what", required=True)
    q = sub.add_parser("scan")
    q.add_argument("--key", required=True)
    q.add_argument("--side", required=True)
    q.add_argument("--out", required=True)
    q = sub.add_parser("grade")
    for x in ("key", "said", "server", "local", "out"):
        q.add_argument(f"--{x}", required=True)
    q.add_argument("--phase", type=int, required=True)
    a = p.parse_args()
    scan(a) if a.what == "scan" else grade(a)
