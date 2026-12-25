"""THIRD-PARTY.txt 를 만든다: 설치 파일에 들어가는 남의 부품과 그 라이선스 글.

    python tools/third-party.py [CARGO_HOME]

의존성(Cargo.lock, package-lock.json)이 바뀌면 다시 돌린다. 그 전에 `npm ci` 와 `cargo fetch` 로 부품을 받아 둔다.
Windows 용 실행 파일에 들어가는 것만 고른다. 시험할 때만, 만들 때만, 다른 운영체제에서만 쓰는 것은 뺀다.
정확히 가려내지 못하는 것은 넣는 쪽으로 했다. 그래서 실제보다 조금 많을 수 있다.
"""
import hashlib, json, os, re, sys, tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HOME = Path(sys.argv[1] if len(sys.argv) > 1 else os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
SRC = [d for d in HOME.glob("registry/src/*") if d.is_dir()]
TRUE = {"windows", 'target_os="windows"', 'target_family="windows"', 'target_arch="x86_64"', 'target_env="msvc"',
        'target_vendor="pc"', 'target_pointer_width="64"', 'target_endian="little"', 'panic="unwind"'}


def cfg(expr):
    """cfg(...) 가 Windows x64 에서 참인가"""
    expr = expr.strip()
    m = re.fullmatch(r"(all|any|not|cfg)\((.*)\)", expr, re.S)
    if not m:
        key = re.sub(r"\s*=\s*", "=", expr)
        return key in TRUE or not re.match(r"(target_|unix|wasm|miri|docsrs|loom|test|fuzzing)", key)
    parts, depth, cur = [], 0, ""
    for ch in m[2]:
        depth += (ch == "(") - (ch == ")")
        if ch == "," and depth == 0:
            parts.append(cur); cur = ""
        else:
            cur += ch
    vals = [cfg(p) for p in parts + [cur] if p.strip()]
    return {"all": all(vals), "any": any(vals), "not": not all(vals), "cfg": all(vals)}[m[1]]


def crates():
    lock = tomllib.loads((ROOT / "src-tauri/Cargo.lock").read_text(encoding="utf-8"))["package"]
    by = {}
    for p in lock:
        by.setdefault(p["name"], []).append(p)

    def folder(p):
        if "source" not in p:
            return ROOT / "src-tauri"
        d = next((s / f"{p['name']}-{p['version']}" for s in SRC if (s / f"{p['name']}-{p['version']}").is_dir()), None)
        return d or sys.exit(f"{p['name']} {p['version']} 이(가) {HOME} 에 없다. 먼저 cargo fetch 를 한다.")

    seen, todo = {}, [by["tac"][0]]
    while todo:
        p = todo.pop()
        key = (p["name"], p["version"])
        if key in seen:
            continue
        d = folder(p)
        t = tomllib.loads((d / "Cargo.toml").read_text(encoding="utf-8"))
        if t.get("lib", {}).get("proc-macro") or t.get("lib", {}).get("proc_macro"):
            continue    # 만들 때만 돈다
        seen[key] = (d, t["package"])
        tables = [t.get("dependencies", {})]
        for name, tab in t.get("target", {}).items():
            if cfg(name) if name.startswith("cfg(") else name == "x86_64-pc-windows-msvc":
                tables.append(tab.get("dependencies", {}))
        want = {(v.get("package") if isinstance(v, dict) else None) or k for tab in tables for k, v in tab.items()}
        for dep in p.get("dependencies", []):
            name, _, ver = dep.partition(" ")
            if name in want:
                todo += [q for q in by[name] if not ver or q["version"] == ver.split(" ")[0]]
    seen.pop(("tac", by["tac"][0]["version"]))
    for (name, ver), (d, pkg) in sorted(seen.items()):
        yield name, ver, pkg.get("license") or "아래 글 참고", f"https://crates.io/crates/{name}/{ver}", d


def npm():
    """화면에 들어가는 것: package.json 의 dependencies 와 거기에 딸린 것"""
    lock = json.loads((ROOT / "package-lock.json").read_text(encoding="utf-8"))["packages"]
    mods = Path(os.environ.get("NODE_MODULES", ROOT / "node_modules"))
    seen, todo = set(), list(lock[""]["dependencies"])
    while todo:
        n = todo.pop()
        if n not in seen:
            seen.add(n)
            todo += lock[f"node_modules/{n}"].get("dependencies", {})
    for n in sorted(seen):
        p = lock[f"node_modules/{n}"]
        yield n, p["version"], p.get("license", "?"), f"https://www.npmjs.com/package/{n}/v/{p['version']}", mods / n


def texts(d, lic):
    files = sorted(f for f in d.iterdir() if f.is_file() and re.match(r"(?i)(licen[cs]e|copying|copyright|notice|unlicense)", f.name)
                   and f.suffix.lower() not in (".html", ".spdx", ".json", ".rs"))
    mit = [f for f in files if re.search(r"(?i)mit", f.name)]
    if mit and re.search(r"MIT", lic) and re.search(r"\bOR\b|/", lic) and not re.search(r"\bAND\b", lic):
        files = mit + [f for f in files if re.match(r"(?i)(notice|copyright)", f.name)]    # 고를 수 있으면 MIT 로 받는다
    return [f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip("\n") for f in files]


parts, groups, none = [], {}, []
for name, ver, lic, url, d in [*npm(), *crates()]:
    parts.append(f"{name} {ver} · {lic} · {url}")
    got = texts(d, lic)
    if not got:
        none.append(f"{name} {ver}")
    for body in got:
        k = hashlib.sha256(re.sub(r"\s+", " ", body).strip().encode()).hexdigest()
        groups.setdefault(k, (body, []))[1].append(f"{name} {ver}")

out = ["HackNyang TAC 에 들어 있는 다른 사람의 것 (Third-party notices)", "",
       "tools/third-party.py 가 만든다. 부품마다 자기 라이선스를 그대로 따른다.",
       "MPL-2.0 인 부품은 고치지 않고 썼고, 소스는 적힌 주소에서 받을 수 있다.", "", *parts, ""]
if none:
    out += ["라이선스 글이 부품 안에 없는 것: " + ", ".join(none),
            "위에 적힌 라이선스를 따른다. 그 전문은 같은 라이선스를 쓰는 다른 부품의 것이 아래에 있다.", ""]
for body, names in sorted(groups.values(), key=lambda g: g[1][0]):
    out += ["=" * 8 + " " + ", ".join(names), body, ""]
out.append((ROOT / "tools/third-party-extra.txt").read_text(encoding="utf-8"))    # 자동으로 찾지 못하는 것
(ROOT / "THIRD-PARTY.txt").write_text("\n".join(out), encoding="utf-8", newline="\n")
print(f"{len(parts)}개, 라이선스 글 {len(groups)}가지, 글이 없는 부품 {len(none)}개")
