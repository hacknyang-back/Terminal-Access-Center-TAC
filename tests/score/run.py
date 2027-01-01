#!/usr/bin/env python3
"""Marks one version of TAC: makes the key, plants the files, lets TAC work, looks at the disks, compares.

    run.py --exe old=/path/tac_lib-1234 --exe new=/path/tac_lib-5678 --seed 7 --work DIR --server-root /home/tacuser/score \\
           --server-python '["sudo", "-u", "tacuser", "python3"]' --server-look '["sudo", "python3"]' --out marks

`--exe` is the test program of `cargo test --no-run`, with src-tauri/src/score.rs in it. Every version gets the same key.
The server's Python sees this folder as `--server-here` and DIR as `--server-work` (they differ with WSL).
"""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))


def main(a):
    exes = [x.split("=", 1) for x in a.exe]
    server = json.loads(a.server_python)
    look = json.loads(a.server_look or a.server_python)
    here, table = a.server_here or HERE, {}
    prints = {hashlib.sha256(open(exe, "rb").read()).hexdigest() for _, exe in exes}
    if len(prints) != len(exes):
        sys.exit("Two versions are the same file: this would compare a version with itself")
    env = {**os.environ, "PYTHONUTF8": "1", "RUST_BACKTRACE": "1"}
    os.makedirs(a.out, exist_ok=True)

    def run(cmd, **k):
        return subprocess.run(cmd, check=True, env=env, **k)

    for label, exe in exes:
        for seed in a.seed:
            name = f"{label}-{seed}"
            work = os.path.join(a.work, name)
            shutil.rmtree(work, ignore_errors=True)
            os.makedirs(work, mode=0o777)
            os.chmod(work, 0o777)
            swork = f"{a.server_work or a.work}/{name}"
            local, sroot = os.path.join(work, "disk"), f"{a.server_root}/{name}"
            key, skey = os.path.join(work, "key.json"), f"{swork}/key.json"
            extra = ["--small"] * bool(a.small) + ["--fold"] * bool(a.fold) + ["--wsl"] * a.wsl
            folds = [f"{sroot}/upload-fold-{x}/dst" for x in ("new", "over")] if a.fold else []
            for d in folds:
                run([*json.loads(a.fold), d])
            run([sys.executable, f"{HERE}/answers.py", "key", "--seed", str(seed), "--local", "windows" if os.name == "nt" else "linux", "--server-root", sroot,
                 "--local-root", local, "--disturbed", str(a.disturbed), "--big", str(a.big), "--out", key, *extra])  # fmt: skip
            if a.small:
                for d in (f"{sroot}/upload-full/dst", f"{local}/download-full/dst"):
                    run([*json.loads(a.small), d])
            run([*server, f"{here}/answers.py", "plant", "--key", skey, "--side", "server"])
            run([*look, f"{here}/answers.py", "own", "--key", skey])
            run([sys.executable, f"{HERE}/answers.py", "plant", "--key", key, "--side", "local"])
            said = os.path.join(work, "said.jsonl")
            env |= {"TAC_SCORE": os.path.join(work, "key.steps.json"), "TAC_SCORE_SAID": said, "TAC_SCORE_TOUCH_SERVER": json.dumps([*server, f"{here}/answers.py", "touch", "--key", skey, "--step"]),
                    "TAC_SCORE_TOUCH_LOCAL": json.dumps([sys.executable, f"{HERE}/answers.py", "touch", "--key", key, "--step"])}  # fmt: skip
            drive = [exe, "score_drive", "--ignored", "--nocapture", "--test-threads=1"]
            steps = json.load(open(env["TAC_SCORE"], encoding="ascii"))["steps"]
            for s in steps:
                if s.get("kill"):
                    r = subprocess.run(drive, env={**env, "TAC_SCORE_KILL": s["id"]}, capture_output=True)
                    if r.returncode == 0 or b"ended before" in r.stderr + r.stdout or b"panicked" in r.stderr + r.stdout:
                        sys.exit(f"{s['id']} was not killed:\n" + (r.stdout + r.stderr).decode("utf-8", "replace"))
            p = subprocess.Popen(drive, env=env, stdout=subprocess.PIPE, text=True, encoding="utf-8")

            def mark(phase):
                run([*look, f"{here}/check.py", "scan", "--key", skey, "--side", "server", "--out", f"{swork}/server-{phase}.json"])
                mine = json.loads(a.local_look) if a.local_look else [sys.executable]
                run([*mine, f"{HERE}/check.py", "scan", "--key", key, "--side", "local", "--out", f"{work}/local-{phase}.json"])
                out = os.path.join(a.out, f"{name}-{phase}.json")
                run([sys.executable, f"{HERE}/check.py", "grade", "--key", key, "--said", said, "--phase", str(phase), "--server", f"{work}/server-{phase}.json",
                     "--local", f"{work}/local-{phase}.json", "--out", out])  # fmt: skip
                m = json.load(open(out, encoding="utf-8"))
                t = table.setdefault(label, {"files": 0})
                t["files"] += m["files"]
                for k, v in m["total"].items():
                    t[k] = t.get(k, 0) + v

            for x in p.stdout:
                print(x, end="", flush=True)
                if x.startswith("PHASE 1 DONE"):
                    mark(1)
                    open(said + ".go", "w").close()
            if p.wait() != 0:
                sys.exit(f"{name}: the driver failed")
            mark(2)
            shutil.copy(said, os.path.join(a.out, f"{name}-said.jsonl"))
            for d in folds:
                run(["sudo", "umount", d])
            if not a.keep:
                if a.small:
                    for d in (f"{sroot}/upload-full/dst", f"{local}/download-full/dst"):
                        run(["sudo", "umount", d])
                subprocess.run([*look, "-c", "import shutil,sys;shutil.rmtree(sys.argv[1])", sroot], env=env)
                subprocess.run([*(json.loads(a.local_look) if a.local_look else [sys.executable]), "-c", "import shutil,sys;shutil.rmtree(sys.argv[1], ignore_errors=True)", local], env=env)
    from check import BAD, COUNTS

    rows = [f"| | {' | '.join(table)} |", "|---" * (len(table) + 1) + "|", f"| 채점한 파일과 폴더 | {' | '.join(str(t['files']) for t in table.values())} |"]
    rows += [f"| {COUNTS[k]} | {' | '.join(str(t[k]) for t in table.values())} |" for k in COUNTS]
    print("\n".join(rows))
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8").write("\n".join(rows) + "\n\n")
    json.dump(table, open(os.path.join(a.out, "table.json"), "w", encoding="utf-8"), ensure_ascii=False, indent=1)
    if a.perfect:
        wrong = {k: table[a.perfect][k] for k in BAD if table[a.perfect][k]}
        if wrong or not table[a.perfect]["right"]:
            sys.exit(f"{a.perfect} is not perfect: {wrong}")


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--exe", action="append", required=True)
    p.add_argument("--seed", type=int, nargs="+", required=True)
    p.add_argument("--work", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--server-root", required=True)
    p.add_argument("--server-python", required=True)
    p.add_argument("--server-look", help="the same, but may read everything")
    p.add_argument("--local-look", help="Python that may read everything here")
    p.add_argument("--server-here")
    p.add_argument("--server-work")
    p.add_argument("--small", help="command that makes the folder behind it a disk of 6 MB")
    p.add_argument("--fold", help="command that makes the folder behind it a disk that does not tell upper from lower case")
    p.add_argument("--wsl", action="store_true", help="leave out what the disks of WSL cannot hold")
    p.add_argument("--big", type=int, default=0)
    p.add_argument("--disturbed", type=int, default=9)
    p.add_argument("--perfect", help="fail unless this one got everything right")
    p.add_argument("--keep", action="store_true")
    main(p.parse_args())
