import { Fragment, useCallback, useEffect, useMemo, useRef, useState, type DragEvent } from "react";
import { api, Channel, connectedWith, errCode, errMsg, fmtSize, fmtTime, plain, toRequest, tildify, uid, untildify, type Entry, type PaneEvent, type Target, type TransferEvent } from "./api";
import { Icon } from "./icons";
import { showMenu } from "./ContextMenu";
import { applyTransferEvent, setRunning, type Transfer } from "./transfers";
import { toast, ui } from "./ui";

type Side = "local" | "remote";

/** what is being dragged from one panel to the other. Not taken from the drop itself: other programs can fill that in. */
let dragged: { side: Side; entries: Entry[] } | null = null;

const isWin = navigator.userAgent.includes("Windows");
const lsep = isWin ? "\\" : "/";

function localJoin(dir: string, name: string) {
  return dir.endsWith("\\") || dir.endsWith("/") ? dir + name : dir + lsep + name;
}
function localParent(p: string): string {
  if (isWin) {
    if (/^[A-Za-z]:\\?$/.test(p)) return ""; // drive root -> drive list
    const t = p.replace(/\\+$/, "");
    const i = t.lastIndexOf("\\");
    const r = i <= 2 ? t.slice(0, 3) : t.slice(0, i);
    return /^[A-Za-z]:$/.test(r) ? r + "\\" : r;
  }
  if (p === "/") return "/";
  const t = p.replace(/\/+$/, "");
  return t.slice(0, t.lastIndexOf("/")) || "/";
}
function remoteJoin(dir: string, name: string) {
  return dir.endsWith("/") ? dir + name : `${dir}/${name}`;
}
function remoteParent(p: string) {
  if (p === "/") return "/";
  const t = p.replace(/\/+$/, "");
  return t.slice(0, t.lastIndexOf("/")) || "/";
}

interface PanelState {
  path: string;
  entries: Entry[];
  loading: boolean;
  error: string;
  sel: Set<string>;
  anchor: string | null;
}
const emptyPanel = (path = ""): PanelState => ({ path, entries: [], loading: false, error: "", sel: new Set(), anchor: null });

export function SftpView(props: { tabId: string; target: Target; startPath: string | null; home: string; visible: boolean; onConnected: (title: string, target: Target) => void }) {
  const sftpId = useMemo(() => uid("sftp"), []);
  const [status, setStatus] = useState<"connecting" | "ready" | "error">("connecting");
  const [statusMsg, setStatusMsg] = useState("");
  const [local, setLocal] = useState<PanelState>(emptyPanel(props.home));
  const [remote, setRemote] = useState<PanelState>(emptyPanel());
  const [showHidden, setShowHidden] = useState(false);
  const [transfers, setTransfers] = useState<Transfer[]>([]);
  const [focusSide, setFocusSide] = useState<Side>("remote");
  const remoteRef = useRef(remote);
  remoteRef.current = remote;
  const localRef = useRef(local);
  localRef.current = local;
  const connectSeq = useRef(0);
  const targetRef = useRef(props.target); // with the user name typed at connect time, if the session has none

  const failed = (e: unknown) => {
    if (!lost(e) && errCode(e) !== "CANCELLED") toast(errMsg(e), "error");
  };

  /** true if the server is gone: shows the bar with "reconnect", unless a newer connection (`conn`) is up already */
  const lost = (e: unknown, conn = connectSeq.current) => {
    if (errCode(e) !== "NOT_CONNECTED") return false;
    if (conn !== connectSeq.current) return true;
    setStatus("error");
    setStatusMsg(errMsg(e));
    return true;
  };

  const loadLocal = useCallback(async (path: string) => {
    setLocal((s) => ({ ...s, loading: true, error: "" }));
    try {
      const entries =
        path === ""
          ? (await api.localRoots()).map((r) => ({ name: r, path: r, isDir: true, isLink: false, size: 0, hidden: false }) as Entry)
          : await api.localList(path);
      setLocal({ ...emptyPanel(path), entries });
    } catch (e) {
      setLocal((s) => ({ ...s, loading: false, error: errMsg(e) }));
    }
  }, []);

  const loadRemote = useCallback(
    async (path: string) => {
      const conn = connectSeq.current;
      setRemote((s) => ({ ...s, loading: true, error: "" }));
      try {
        const entries = await api.sftpList(sftpId, path);
        setRemote({ ...emptyPanel(path), entries });
      } catch (e) {
        const gone = lost(e, conn);
        setRemote((s) => ({ ...s, loading: false, error: gone ? "" : errMsg(e) }));
      }
    },
    [sftpId],
  );

  const connect = useCallback(
    async (secrets?: { username?: string; password?: string; passphrase?: string; savePassword?: boolean; allowNetworkKey?: boolean }) => {
      const seq = ++connectSeq.current;
      const target = targetRef.current;
      setStatus("connecting");
      setStatusMsg("");
      const onEvent = new Channel<PaneEvent>();
      onEvent.onmessage = async (ev) => {
        if (ev.type === "hostKey") api.hostkeyAnswer(ev.requestId, await ui.askHostKey(ev));
        else if (ev.type === "question") api.questionAnswer(ev.requestId, await ui.question(ev, `${targetRef.current.username}@${target.host}:${target.port}`));
        else if (ev.type === "questionOver") ui.questionOver(ev.requestId);
      };
      try {
        const r = await api.sftpOpen(sftpId, { ...toRequest(target), ...secrets }, remoteRef.current.path || props.startPath, onEvent);
        if (seq !== connectSeq.current) return;
        setStatus("ready");
        if (r.warning) toast(r.warning, "error");
        targetRef.current = connectedWith({ ...target, username: r.username }, r.encoding);
        props.onConnected(`SFTP ${r.username}@${r.host}`, targetRef.current);
        loadRemote(r.start);
      } catch (e) {
        if (seq !== connectSeq.current) return; // the tab was closed: ask nothing
        const code = errCode(e);
        if (code === "NEED_KEY_OK") {
          const ok = await ui.allowNetworkKey(errMsg(e));
          if (seq !== connectSeq.current) return;
          if (ok) return connect({ ...secrets, allowNetworkKey: true });
          setStatus("error");
          return setStatusMsg("다른 컴퓨터에 있는 키 파일이라 열지 않았습니다");
        } else if (code === "NEED_USERNAME") {
          const u = await ui.askText(`${target.host} 접속 (SFTP)`, "사용자 이름 (login as)");
          if (seq !== connectSeq.current) return;
          if (u) return connect({ ...secrets, username: u.trim() }); // kept only once it worked, so a typo can be corrected
        } else if (code === "NEED_PASSWORD" || (code === "AUTH_FAILED" && target.auth !== "key")) {
          const r = await ui.askSecret({
            title: "비밀번호 입력",
            detail: `${secrets?.username || target.username}@${target.host}:${target.port} (SFTP)`,
            label: "비밀번호",
            error: code === "AUTH_FAILED" ? errMsg(e) : undefined,
            allowSave: !!target.sessionId,
          });
          if (seq !== connectSeq.current) return;
          if (r) return connect({ ...secrets, password: r.value, savePassword: r.save });
        } else if (code === "NEED_PASSPHRASE") {
          const r = await ui.askSecret({ title: "개인 키 암호", detail: errMsg(e), label: "키 암호", allowSave: false });
          if (seq !== connectSeq.current) return;
          if (r) return connect({ ...secrets, passphrase: r.value });
        }
        setStatus("error");
        setStatusMsg(errMsg(e));
      }
    },
    [sftpId, props.startPath, loadRemote],
  );

  useEffect(() => {
    loadLocal(props.home);
    connect();
    return () => {
      connectSeq.current++;
      setRunning(props.tabId, 0);
      api.sftpClose(sftpId).catch(() => {});
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ---------------------------------------------------------------- transfers

  const runTransfer = async (t: Transfer) => {
    const conn = connectSeq.current;
    setTransfers((ts) => [t, ...ts.filter((x) => x.id !== t.id)]);
    const ch = new Channel<TransferEvent>();
    ch.onmessage = (ev) => setTransfers((ts) => ts.map((x) => (x.id === t.id ? applyTransferEvent(x, ev) : x)));
    try {
      await api.sftpTransfer(sftpId, t.id, t.direction, t.items, ch);
    } catch (e) {
      // no "finished" event comes when the transfer could not even start (connection lost)
      setTransfers((ts) => ts.map((x) => (x.id === t.id && x.state === "running" ? { ...x, state: "failed", error: errMsg(e) } : x)));
      const gone = lost(e, conn);
      if (!gone && errCode(e) !== "CANCELLED") toast(errMsg(e), "error");
      if (gone && t.direction === "upload") return;
    }
    if (t.direction === "upload") loadRemote(remoteRef.current.path);
    else loadLocal(localRef.current.path);
  };

  const startTransfer = async (from: Side, entries: Entry[]) => {
    if (status !== "ready" || entries.length === 0) return;
    const to = from === "local" ? remoteRef.current : localRef.current;
    if (from === "remote" && to.path === "") {
      toast("로컬 폴더를 먼저 여세요", "error");
      return;
    }
    // no path: the server would take it for the home folder
    if (from === "local" && to.path === "") return toast("서버 폴더를 먼저 여세요", "error");
    // the name it gets over there; Windows does not tell "A.txt" from "a.txt"
    const key = (n: string) => (from === "remote" && isWin ? n.toLowerCase() : n);
    const names = new Set(to.entries.map((e) => key(e.name)));
    const conflicts = entries.filter((e) => names.has(key((from === "remote" && e.localName) || e.name)));
    let overwrite = false;
    if (conflicts.length) {
      const r = await ui.confirm({
        title: "같은 이름이 있습니다",
        body: `${conflicts.length}개 항목이 대상 폴더에 이미 있습니다.\n${conflicts
          .slice(0, 8)
          .map((c) => "• " + plain(c.name))
          .join("\n")}${conflicts.length > 8 ? "\n…" : ""}`,
        okText: "덮어쓰기",
        danger: true,
        extra: [{ label: "건너뛰기", value: "skip" }],
      });
      if (!r) return;
      overwrite = r === "ok";
    }
    const t: Transfer = {
      id: uid("xfer"),
      direction: from === "local" ? "upload" : "download",
      label: entries.length === 1 ? plain(entries[0].name) : `${plain(entries[0].name)} 외 ${entries.length - 1}개`,
      items: entries.map((e) => ({ src: e.path, destDir: to.path, overwrite: overwrite && conflicts.includes(e) })),
      bytes: 0,
      total: 0,
      speed: 0,
      file: "",
      state: "running",
      skipped: 0,
      notes: [],
      failed: [],
      toKnow: [],
    };
    runTransfer(t);
  };

  // ---------------------------------------------------------------- file ops

  const doMkdir = async (side: Side) => {
    const p = side === "local" ? local : remote;
    if (p.path === "") return;
    const n = await ui.askText("새 폴더", "폴더 이름", "", "만들기");
    if (!n) return;
    try {
      if (side === "local") {
        await api.localMkdir(localJoin(p.path, n));
        loadLocal(p.path);
      } else {
        await api.sftpMkdir(sftpId, remoteJoin(p.path, n));
        loadRemote(p.path);
      }
    } catch (e) {
      failed(e);
    }
  };

  const doRename = async (side: Side, e: Entry) => {
    const n = await ui.askText("이름 바꾸기", "새 이름", e.name, "변경");
    if (!n || n === e.name) return;
    if (/[\\/]/.test(n)) return toast("이름에 / 또는 \\ 를 넣을 수 없습니다", "error");
    try {
      if (side === "local") {
        await api.localRename(e.path, localJoin(local.path, n));
        loadLocal(local.path);
      } else {
        await api.sftpRename(sftpId, e.path, remoteJoin(remote.path, n));
        loadRemote(remote.path);
      }
    } catch (err) {
      failed(err);
    }
  };

  const doDelete = async (side: Side, entries: Entry[]) => {
    if (!entries.length) return;
    const dirs = entries.filter((e) => e.isDir && !e.isLink).length;
    const ok = await ui.confirm({
      title: side === "local" ? "로컬 파일 삭제" : "서버 파일 삭제",
      body: `${entries.length}개 항목을 삭제합니다${dirs ? ` (폴더 ${dirs}개는 안의 내용까지 모두)` : ""}. 되돌릴 수 없습니다.\n${entries
        .slice(0, 8)
        .map((e) => "• " + plain(e.name))
        .join("\n")}`,
      okText: "삭제",
      danger: true,
    });
    if (!ok) return;
    try {
      if (side === "local") {
        await api.localRemove(entries.map((e) => e.path));
        loadLocal(local.path);
      } else {
        await api.sftpRemove(sftpId, entries.map((e) => e.path));
        loadRemote(remote.path);
      }
    } catch (err) {
      if (lost(err)) return;
      failed(err);
      side === "local" ? loadLocal(local.path) : loadRemote(remote.path);
    }
  };

  // ---------------------------------------------------------------- keyboard

  useEffect(() => {
    if (!props.visible) return;
    const k = (e: KeyboardEvent) => {
      const tgt = e.target as HTMLElement;
      if (tgt.tagName === "INPUT" || document.querySelector(".modal-back")) return;
      const p = focusSide === "local" ? local : remote;
      const sel = p.entries.filter((x) => p.sel.has(x.path));
      if (e.key === "Delete" && sel.length) {
        e.preventDefault();
        doDelete(focusSide, sel);
      } else if (e.key === "F2" && sel.length === 1) {
        e.preventDefault();
        doRename(focusSide, sel[0]);
      } else if (e.key === "F5") {
        e.preventDefault();
        focusSide === "local" ? loadLocal(local.path) : loadRemote(remote.path);
      } else if (e.key === "Backspace") {
        e.preventDefault();
        focusSide === "local" ? loadLocal(localParent(local.path)) : loadRemote(remoteParent(remote.path));
      } else if ((e.ctrlKey || e.metaKey) && e.code === "KeyA") {
        e.preventDefault();
        const all = new Set(p.entries.filter((x) => showHidden || !x.hidden).map((x) => x.path));
        focusSide === "local" ? setLocal({ ...local, sel: all }) : setRemote({ ...remote, sel: all });
      }
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  });

  const running = transfers.filter((t) => t.state === "running").length;
  const bad = transfers.filter((t) => t.state === "failed" || t.failed.length > 0).length;
  useEffect(() => setRunning(props.tabId, running, bad), [props.tabId, running, bad]);

  return (
    <div className="sftp" style={{ display: props.visible ? "flex" : "none" }}>
      {status !== "ready" && (
        <div className={"sftp-status " + status}>
          {status === "connecting" ? "SFTP 연결 중…" : statusMsg || "연결이 끊어졌습니다"}
          {status === "error" && (
            <button className="btn small" onClick={() => connect()}>다시 연결</button>
          )}
        </div>
      )}
      <div className="sftp-panels">
        <FilePanel
          side="local"
          title="내 PC"
          state={local}
          setState={setLocal}
          showHidden={showHidden}
          focused={focusSide === "local"}
          onFocus={() => setFocusSide("local")}
          navigate={(p) => loadLocal(p)}
          parent={() => loadLocal(localParent(local.path))}
          refresh={() => loadLocal(local.path)}
          mkdir={() => doMkdir("local")}
          rename={(e) => doRename("local", e)}
          remove={(es) => doDelete("local", es)}
          transfer={(es) => startTransfer("local", es)}
          transferLabel="업로드 →"
          onDropFromOther={(es) => startTransfer("remote", es)}
          toggleHidden={() => setShowHidden((h) => !h)}
          canTransfer={status === "ready"}
        />
        <FilePanel
          side="remote"
          title={`${props.target.label}`}
          state={remote}
          setState={setRemote}
          showHidden={showHidden}
          focused={focusSide === "remote"}
          onFocus={() => setFocusSide("remote")}
          navigate={(p) => loadRemote(p)}
          parent={() => loadRemote(remoteParent(remote.path))}
          refresh={() => loadRemote(remote.path)}
          mkdir={() => doMkdir("remote")}
          rename={(e) => doRename("remote", e)}
          remove={(es) => doDelete("remote", es)}
          transfer={(es) => startTransfer("remote", es)}
          transferLabel="← 다운로드"
          onDropFromOther={(es) => startTransfer("local", es)}
          toggleHidden={() => setShowHidden((h) => !h)}
          canTransfer={status === "ready"}
          disabled={status !== "ready"}
        />
      </div>
      {transfers.length > 0 && (
        <div className="xfers">
          <div className="xfers-head">
            <span>전송 {running > 0 ? `(${running}개 진행 중)` : ""}</span>
            <button className="btn small ghost" onClick={() => setTransfers((ts) => ts.filter((t) => t.state === "running"))}>
              완료 항목 지우기
            </button>
          </div>
          <div className="xfers-list">
            {transfers.map((t) => (
              <Fragment key={t.id}>
                <div className={"xfer " + t.state}>
                  <span className="xfer-dir">{t.direction === "upload" ? "↑" : "↓"}</span>
                  <span className="xfer-name" title={plain(tildify(t.file || t.label))}>{tildify(t.label)}</span>
                  <div className="bar">
                    <div style={{ width: `${t.total ? Math.min(100, (t.bytes / t.total) * 100) : t.state === "done" ? 100 : 0}%` }} />
                  </div>
                  <span className="xfer-info" title={plain(tildify(t.notes.join("\n")), true)}>
                    {t.state === "running" && `${fmtSize(t.bytes)} / ${fmtSize(t.total)} · ${fmtSize(t.speed)}/s`}
                    {t.state === "done" && `${t.skipped ? "끝남" : "완료"} · ${fmtSize(t.total)}${t.speed ? ` · ${fmtSize(t.speed)}/s` : ""}${t.skipped ? ` · ${t.skipped}개 건너뜀` : ""}`}
                    {t.state === "cancelled" && "취소됨"}
                    {t.state === "failed" && <span className="err" title={plain(tildify(t.error ?? ""), true)}>실패: {plain(t.error ?? "", true)}</span>}
                  </span>
                  {t.state === "running" ? (
                    <button className="btn small ghost" onClick={() => api.sftpCancel(t.id)}>취소</button>
                  ) : t.state !== "done" ? (
                    <button className="btn small ghost" onClick={() => runTransfer({ ...t, id: uid("xfer"), state: "running", bytes: 0, skipped: 0, notes: [], failed: [], toKnow: [], error: undefined })}>
                      재시도
                    </button>
                  ) : (
                    <span />
                  )}
                </div>
                {t.toKnow.length + t.failed.length > 0 && (
                  <div className={"xfer-notes" + (t.state === "failed" ? "" : " muted")}>
                    {[...t.toKnow, ...t.failed].map((line, i) => <div key={i}>{plain(tildify(line))}</div>)}
                  </div>
                )}
              </Fragment>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

function FilePanel(p: {
  side: Side;
  title: string;
  state: PanelState;
  setState: (s: PanelState) => void;
  showHidden: boolean;
  focused: boolean;
  onFocus: () => void;
  navigate: (path: string) => void;
  parent: () => void;
  refresh: () => void;
  mkdir: () => void;
  rename: (e: Entry) => void;
  remove: (e: Entry[]) => void;
  transfer: (e: Entry[]) => void;
  transferLabel: string;
  onDropFromOther: (e: Entry[]) => void;
  toggleHidden: () => void;
  canTransfer: boolean;
  disabled?: boolean;
}) {
  const [pathInput, setPathInput] = useState(p.state.path);
  const [sort, setSort] = useState<{ key: "name" | "size" | "mtime"; asc: boolean }>({ key: "name", asc: true });
  const [dropOver, setDropOver] = useState(false);
  useEffect(() => setPathInput(p.side === "local" ? tildify(p.state.path) : p.state.path), [p.state.path, p.side]);

  const rows = useMemo(() => {
    const list = p.state.entries.filter((e) => p.showHidden || !e.hidden);
    const dir = sort.asc ? 1 : -1;
    return list.sort((a, b) => {
      if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
      if (sort.key === "size") return (a.size - b.size) * dir;
      if (sort.key === "mtime") return ((a.mtime ?? 0) - (b.mtime ?? 0)) * dir;
      return a.name.localeCompare(b.name, "ko", { numeric: true }) * dir;
    });
  }, [p.state.entries, p.showHidden, sort]);

  const selected = rows.filter((r) => p.state.sel.has(r.path));

  const click = (e: React.MouseEvent, r: Entry) => {
    p.onFocus();
    const sel = new Set(p.state.sel);
    if (e.shiftKey && p.state.anchor) {
      const a = rows.findIndex((x) => x.path === p.state.anchor);
      const b = rows.findIndex((x) => x.path === r.path);
      const [lo, hi] = a < b ? [a, b] : [b, a];
      if (!e.ctrlKey) sel.clear();
      rows.slice(lo, hi + 1).forEach((x) => sel.add(x.path));
      p.setState({ ...p.state, sel });
      return;
    }
    if (e.ctrlKey || e.metaKey) {
      if (sel.has(r.path)) sel.delete(r.path);
      else sel.add(r.path);
    } else {
      sel.clear();
      sel.add(r.path);
    }
    p.setState({ ...p.state, sel, anchor: r.path });
  };

  const open = (r: Entry) => {
    if (r.isDir) p.navigate(r.path);
    else if (p.canTransfer) p.transfer([r]);
  };

  const menu = (e: React.MouseEvent, r?: Entry) => {
    e.preventDefault();
    e.stopPropagation();
    p.onFocus();
    let sel = selected;
    if (r && !p.state.sel.has(r.path)) {
      p.setState({ ...p.state, sel: new Set([r.path]), anchor: r.path });
      sel = [r];
    }
    showMenu(e.clientX, e.clientY, [
      ...(r?.isDir ? [{ label: "열기", onClick: () => p.navigate(r.path) }] : []),
      { label: p.transferLabel, disabled: !sel.length || !p.canTransfer, onClick: () => p.transfer(sel) },
      "sep",
      { label: "새 폴더", onClick: p.mkdir },
      { label: "이름 바꾸기", shortcut: "F2", disabled: sel.length !== 1, onClick: () => p.rename(sel[0]) },
      { label: "삭제", shortcut: "Del", danger: true, disabled: !sel.length, onClick: () => p.remove(sel) },
      "sep",
      { label: "새로 고침", shortcut: "F5", onClick: p.refresh },
      { label: p.showHidden ? "숨김 파일 감추기" : "숨김 파일 표시", onClick: p.toggleHidden },
    ]);
  };

  const dragMime = `application/x-tac-${p.side}`;
  const otherMime = `application/x-tac-${p.side === "local" ? "remote" : "local"}`;

  return (
    <div className={"panel" + (p.focused ? " focused" : "") + (dropOver ? " drop" : "")} onMouseDown={p.onFocus}>
      <div className="panel-head">
        <Icon name={p.side === "local" ? "terminal" : "server"} size={14} />
        <span className="panel-title">{p.title}</span>
        <div className="panel-tools">
          <button className="icon-btn" title="상위 폴더 (Backspace)" onClick={p.parent} disabled={p.disabled}>
            <Icon name="up" />
          </button>
          <button className="icon-btn" title="새로 고침 (F5)" onClick={p.refresh} disabled={p.disabled}>
            <Icon name="refresh" />
          </button>
          <button className="icon-btn" title="새 폴더" onClick={p.mkdir} disabled={p.disabled}>
            <Icon name="newFolder" />
          </button>
          <button className={"icon-btn" + (p.showHidden ? " on" : "")} title="숨김 파일 표시" onClick={p.toggleHidden}>
            <Icon name="eye" />
          </button>
        </div>
      </div>
      <form
        className="path-bar"
        onSubmit={(e) => {
          e.preventDefault();
          p.navigate(p.side === "local" ? untildify(pathInput.trim()) : pathInput.trim());
        }}
      >
        <input value={pathInput} onChange={(e) => setPathInput(e.target.value)} spellCheck={false} disabled={p.disabled} placeholder={p.side === "local" ? "드라이브 목록" : ""} />
      </form>
      <div
        className="file-table"
        onContextMenu={(e) => menu(e)}
        onDragOver={(e) => {
          if (e.dataTransfer.types.includes(otherMime)) {
            e.preventDefault();
            e.dataTransfer.dropEffect = "copy";
            setDropOver(true);
          }
        }}
        onDragLeave={() => setDropOver(false)}
        onDrop={(e: DragEvent) => {
          setDropOver(false);
          const d = dragged;
          dragged = null;
          if (!d || d.side === p.side || !e.dataTransfer.types.includes(otherMime)) return;
          e.preventDefault();
          p.onDropFromOther(d.entries);
        }}
      >
        <div className="file-row header">
          <button onClick={() => setSort((s) => ({ key: "name", asc: s.key === "name" ? !s.asc : true }))}>이름</button>
          <button onClick={() => setSort((s) => ({ key: "size", asc: s.key === "size" ? !s.asc : false }))}>크기</button>
          <button onClick={() => setSort((s) => ({ key: "mtime", asc: s.key === "mtime" ? !s.asc : false }))}>수정한 날짜</button>
          {p.side === "remote" && <span>권한</span>}
        </div>
        {p.state.error && <div className="file-error">{p.state.error}</div>}
        {p.state.loading && rows.length === 0 && <div className="file-empty">불러오는 중…</div>}
        {!p.state.loading && !p.state.error && rows.length === 0 && <div className="file-empty">빈 폴더</div>}
        {rows.map((r) => (
          <div
            key={r.path}
            className={"file-row" + (p.state.sel.has(r.path) ? " sel" : "") + (r.hidden ? " hidden-file" : "")}
            onClick={(e) => click(e, r)}
            onDoubleClick={() => open(r)}
            onContextMenu={(e) => menu(e, r)}
            draggable={p.state.path !== "" || p.side === "remote"}
            onDragStart={(e) => {
              dragged = { side: p.side, entries: p.state.sel.has(r.path) ? selected : [r] };
              e.dataTransfer.setData(dragMime, "1");
              e.dataTransfer.effectAllowed = "copy";
            }}
            onDragEnd={() => (dragged = null)}
          >
            <span className="fname">
              <Icon name={r.isDir ? "folder" : r.isLink ? "link" : "file"} size={14} className={r.isDir ? "folder-ico" : "file-ico"} />
              <span>{plain(r.name)}</span>
            </span>
            <span className="num">{r.isDir ? "" : fmtSize(r.size)}</span>
            <span className="num">{fmtTime(r.mtime)}</span>
            {p.side === "remote" && <span className="mono small">{r.perm}</span>}
          </div>
        ))}
      </div>
      <div className="panel-foot">
        {selected.length > 0
          ? `${selected.length}개 선택 · ${fmtSize(selected.reduce((a, b) => a + (b.isDir ? 0 : b.size), 0))}`
          : `${rows.length}개 항목`}
      </div>
    </div>
  );
}
