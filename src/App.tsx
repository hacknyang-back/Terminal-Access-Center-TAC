import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, encodingOf, errMsg, hasPassword, parseQuick, plain, sessionTarget, setHome, uid, withoutPassword, type AppInfo, type Encoding, type SessionInfo, type Target } from "./api";
import { ContextMenuHost, showMenu, type MenuItem } from "./ContextMenu";
import { DialogHost, ToastHost } from "./Dialogs";
import { Icon } from "./icons";
import { ImportDialog } from "./ImportDialog";
import { SessionDialog } from "./SessionDialog";
import { InfoDialog } from "./InfoDialog";
import { CatLayer } from "./CatLayer";
import { SettingsDialog } from "./SettingsDialog";
import { getSettings, holdSavedFont, loadSettings, onSettings, updateSettings, type Settings } from "./settings";
import { SftpView } from "./SftpView";
import { Sidebar } from "./Sidebar";
import { getPane, PaneController, registerPane, removePane } from "./terminal";
import { runningIn } from "./transfers";
import { toast, ui } from "./ui";

// ---------------------------------------------------------------- workspace model

type LayoutNode =
  | { kind: "pane"; paneId: string }
  | { kind: "split"; id: string; dir: "row" | "col"; ratio: number; a: LayoutNode; b: LayoutNode };

interface TermTab {
  id: string;
  kind: "term";
  custom?: string;
  root: LayoutNode;
  activePane: string;
}
interface SftpTab {
  id: string;
  kind: "sftp";
  custom?: string;
  title: string;
  target: Target;
  startPath: string | null;
}
interface HomeTab {
  id: string;
  kind: "home";
}
type Tab = TermTab | SftpTab | HomeTab;

type SavedNode = { kind: "pane"; target: Target; custom?: string } | { kind: "split"; dir: "row" | "col"; ratio: number; a: SavedNode; b: SavedNode };

function paneIds(n: LayoutNode): string[] {
  return n.kind === "pane" ? [n.paneId] : [...paneIds(n.a), ...paneIds(n.b)];
}
function replacePane(n: LayoutNode, paneId: string, fn: (p: LayoutNode) => LayoutNode | null): LayoutNode | null {
  if (n.kind === "pane") return n.paneId === paneId ? fn(n) : n;
  const a = replacePane(n.a, paneId, fn);
  const b = replacePane(n.b, paneId, fn);
  if (a && b) return a === n.a && b === n.b ? n : { ...n, a, b };
  return a ?? b;
}
function setRatio(n: LayoutNode, id: string, ratio: number): LayoutNode {
  if (n.kind === "pane") return n;
  if (n.id === id) return { ...n, ratio };
  return { ...n, a: setRatio(n.a, id, ratio), b: setRatio(n.b, id, ratio) };
}
function saveNode(n: LayoutNode): SavedNode | null {
  if (n.kind === "pane") {
    const p = getPane(n.paneId);
    return p ? { kind: "pane", target: p.target, custom: p.customLabel } : null;
  }
  const a = saveNode(n.a);
  const b = saveNode(n.b);
  if (a && b) return { kind: "split", dir: n.dir, ratio: n.ratio, a, b };
  return a ?? b;
}

// ---------------------------------------------------------------- app

function revealTab(bar: HTMLElement) {
  const tab = bar.querySelector<HTMLElement>(".tab.active");
  if (!tab) return;
  if (bar.clientWidth) {
    if (bar.scrollWidth <= bar.clientWidth) return;
    const area = bar.getBoundingClientRect();
    const rect = tab.getBoundingClientRect();
    if (rect.left >= area.left && rect.right <= area.right) return;
  }
  tab.scrollIntoView?.({ block: "nearest", inline: "nearest" });
}

export function App() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [settings, setSettings] = useState<Settings>(getSettings());
  const [sessions, setSessions] = useState<SessionInfo[]>([]);
  const [groups, setGroups] = useState<string[]>([]);
  const [tabs, setTabs] = useState<Tab[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [, setTick] = useState(0);
  const [sessionDlg, setSessionDlg] = useState<{ initial?: SessionInfo | null; group?: string } | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [infoOpen, setInfoOpen] = useState(false);
  const [lecture, setLecture] = useState(false);
  const [lectureHint, setLectureHint] = useState(false);
  const lectureRef = useRef({ on: false, font: 14 });
  const [importOpen, setImportOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [quick, setQuick] = useState("");
  const [dragTab, setDragTab] = useState<string | null>(null);
  const [recent, setRecent] = useState<Record<string, number>>({});
  const quickRef = useRef<HTMLInputElement>(null);
  const tabBar = useRef<HTMLDivElement>(null);
  const ready = useRef(false);

  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  const activeRef = useRef(activeId);
  activeRef.current = activeId;
  const sessionsRef = useRef(sessions);
  sessionsRef.current = sessions;

  const activeTab = tabs.find((t) => t.id === activeId) ?? null;
  const activePane = activeTab?.kind === "term" ? getPane(activeTab.activePane) ?? null : null;
  useLayoutEffect(() => {
    activePane?.select(true);
    return () => activePane?.select(false);
  }, [activePane]);

  useLayoutEffect(() => {
    const bar = tabBar.current;
    if (!bar || !activeId || dragTab) return;
    revealTab(bar);
  }, [activeId, dragTab, lecture]);

  useLayoutEffect(() => {
    const bar = tabBar.current;
    if (!bar || dragTab) return;
    const observer = new ResizeObserver(() => revealTab(bar));
    observer.observe(bar);
    return () => observer.disconnect();
  }, [dragTab, lecture]);

  const reload = useCallback(async () => {
    try {
      const r = await api.sessionsList();
      setSessions(r.sessions);
      setGroups(r.groups);
      return r.sessions;
    } catch (e) {
      toast(errMsg(e), "error");
      return [];
    }
  }, []);

  // ---------------------------------------------------------------- pane / tab actions

  const actions = useRef({
    shortcut: (_e: KeyboardEvent, _p?: PaneController): boolean => false,
    paneMenu: (_x: number, _y: number, _p: PaneController) => {},
    paneFocus: (_p: PaneController) => {},
    paneConnected: (_p: PaneController) => {},
    renamePane: (_p: PaneController) => {},
  });

  const newPane = useCallback((target: Target): PaneController => {
    const p = new PaneController(uid("pane"), target, {
      onShortcut: (e, pane) => actions.current.shortcut(e, pane),
      onContextMenu: (x, y, pane) => actions.current.paneMenu(x, y, pane),
      onFocus: (pane) => actions.current.paneFocus(pane),
      onChange: () => setTick((t) => t + 1),
      onConnected: (pane) => actions.current.paneConnected(pane),
      onRename: (pane) => actions.current.renamePane(pane),
    });
    registerPane(p);
    return p;
  }, []);

  const placeTab = useCallback((tab: Tab) => {
    const homeId = activeRef.current; // read now: the updater below runs later
    setTabs((ts) => {
      const i = ts.findIndex((t) => t.id === homeId && t.kind === "home");
      if (i < 0) return [...ts, tab];
      const n = [...ts];
      n[i] = tab;
      return n;
    });
    setActiveId(tab.id);
    activeRef.current = tab.id;
  }, []);

  const openHome = useCallback(() => {
    const tab: HomeTab = { id: uid("tab"), kind: "home" };
    setTabs((ts) => [...ts, tab]);
    setActiveId(tab.id);
    setSearchOpen(false);
  }, []);

  const openTerminal = useCallback(
    (target: Target, autoConnect = true) => {
      const p = newPane(target);
      const tab: TermTab = { id: uid("tab"), kind: "term", root: { kind: "pane", paneId: p.id }, activePane: p.id };
      placeTab(tab);
      setSearchOpen(false);
      requestAnimationFrame(() => {
        if (autoConnect) p.connect();
        else p.idleHint();
        if (activeRef.current === tab.id) p.focus();
      });
      return tab;
    },
    [newPane, placeTab],
  );

  const openSftp = useCallback(
    (target: Target, startPath: string | null) => {
      const tab: SftpTab = { id: uid("tab"), kind: "sftp", title: `SFTP ${target.label}`, target, startPath };
      placeTab(tab);
    },
    [placeTab],
  );

  const closeTab = useCallback((id: string) => {
    const ts = tabsRef.current;
    const idx = ts.findIndex((t) => t.id === id);
    if (idx < 0) return;
    const t = ts[idx];
    if (t.kind === "term") paneIds(t.root).forEach(removePane);
    const rest = ts.filter((x) => x.id !== id);
    tabsRef.current = rest; // several tabs may be closed before the next render
    setTabs(rest);
    if (activeRef.current === id) {
      const next = rest[Math.min(idx, rest.length - 1)];
      setActiveId(next?.id ?? null);
      if (next?.kind === "term") requestAnimationFrame(() => getPane(next.activePane)?.focus());
    }
  }, []);

  const requestCloseTab = useCallback(
    async (id: string) => {
      const t = tabsRef.current.find((x) => x.id === id);
      if (t?.kind === "term") {
        const live = paneIds(t.root).filter((pid) => getPane(pid)?.status === "connected").length;
        if (live >= 2) {
          const ok = await ui.confirm({
            title: "탭 닫기",
            body: `이 탭의 분할 창 ${live}개가 모두 연결 종료됩니다. 창 하나만 닫으려면 그 창의 X 버튼이나 Ctrl+Shift+W를 쓰세요.`,
            okText: "탭 전체 닫기",
            danger: true,
          });
          if (ok !== "ok") return;
        }
      } else if (t?.kind === "sftp" && runningIn(id)) {
        const ok = await ui.confirm({
          title: "SFTP 탭 닫기",
          body: `전송 ${runningIn(id)}개가 진행 중입니다. 닫으면 취소됩니다.`,
          okText: "취소하고 닫기",
          danger: true,
        });
        if (ok !== "ok") return;
      }
      closeTab(id);
    },
    [closeTab],
  );

  const closeOtherTabs = useCallback(
    async (keep: string) => {
      const others = tabsRef.current.filter((x) => x.id !== keep).map((x) => x.id);
      const running = others.reduce((n, id) => n + runningIn(id), 0);
      if (running) {
        const ok = await ui.confirm({
          title: "다른 탭 모두 닫기",
          body: `전송 ${running}개가 진행 중입니다. 닫으면 취소됩니다.`,
          okText: "취소하고 닫기",
          danger: true,
        });
        if (ok !== "ok") return;
      }
      others.forEach(closeTab);
    },
    [closeTab],
  );

  const closePane = useCallback(
    (paneId: string) => {
      const tab = tabsRef.current.find((t) => t.kind === "term" && paneIds(t.root).includes(paneId)) as TermTab | undefined;
      if (!tab) return;
      const root = replacePane(tab.root, paneId, () => null);
      if (!root) return closeTab(tab.id);
      removePane(paneId);
      const nextActive = tab.activePane === paneId ? paneIds(root)[0] : tab.activePane;
      setTabs((ts) => ts.map((t) => (t.id === tab.id ? { ...tab, root, activePane: nextActive } : t)));
      requestAnimationFrame(() => getPane(nextActive)?.focus());
    },
    [closeTab],
  );

  const duplicate = useCallback(
    (pane?: PaneController | null) => {
      const tab = tabsRef.current.find((t) => t.id === activeRef.current);
      const src = pane ?? (tab?.kind === "term" ? getPane(tab.activePane) : null);
      if (src) openTerminal({ ...src.target });
      else if (tab?.kind === "sftp") openTerminal({ ...tab.target });
    },
    [openTerminal],
  );

  const split = useCallback(
    (dir: "row" | "col", pane?: PaneController | null) => {
      const tab = tabsRef.current.find((t) => t.id === activeRef.current);
      if (tab?.kind !== "term") return;
      const src = pane ?? getPane(tab.activePane);
      if (!src) return;
      const p = newPane({ ...src.target });
      const root = replacePane(tab.root, src.id, (old) => ({
        kind: "split",
        id: uid("split"),
        dir,
        ratio: 0.5,
        a: old,
        b: { kind: "pane", paneId: p.id },
      }))!;
      setTabs((ts) => ts.map((t) => (t.id === tab.id ? { ...tab, root, activePane: p.id } : t)));
      requestAnimationFrame(() => {
        p.connect();
        if (activeRef.current === tab.id && tabsRef.current.some((t) => t.kind === "term" && t.activePane === p.id)) p.focus();
      });
    },
    [newPane],
  );

  const sftpForActive = useCallback(
    (pane?: PaneController | null) => {
      const tab = tabsRef.current.find((t) => t.id === activeRef.current);
      const src = pane ?? (tab?.kind === "term" ? getPane(tab.activePane) : null);
      if (src) openSftp({ ...src.target }, src.status === "connected" ? src.cwd : null);
      else toast("SFTP를 열 터미널 탭을 먼저 선택하세요");
    },
    [openSftp],
  );

  const selectTab = useCallback((id: string) => {
    setActiveId(id);
    setSearchOpen(false);
    const t = tabsRef.current.find((x) => x.id === id);
    if (t?.kind === "term")
      requestAnimationFrame(() => {
        if (activeRef.current === id) getPane(t.activePane)?.focus();
      });
  }, []);

  const cycleTab = useCallback(
    (delta: number) => {
      const ts = tabsRef.current;
      if (ts.length < 2) return;
      const i = ts.findIndex((t) => t.id === activeRef.current);
      selectTab(ts[(i + delta + ts.length) % ts.length].id);
    },
    [selectTab],
  );

  const renameTab = useCallback(async (tab: Tab) => {
    if (tab.kind === "home") return;
    const cur = tab.kind === "term" ? tab.custom ?? getPane(tab.activePane)?.label ?? "" : tab.custom ?? tab.title;
    const n = await ui.askText("탭 이름 바꾸기", "탭 이름", cur, "변경");
    if (n === null) return;
    setTabs((ts) =>
      ts.map((t) => (t.id !== tab.id ? t : t.kind === "home" ? t : { ...t, custom: n.trim() || undefined })),
    );
  }, []);

  const connectQuick = useCallback(
    (text: string) => {
      if (hasPassword(text)) {
        setQuick("");
        return toast("주소에는 비밀번호를 적지 마세요. user@host 로 연결하면 비밀번호를 따로 묻습니다", "error");
      }
      const q = parseQuick(text);
      if (!q) return toast("형식: user@host 또는 user@host:port", "error");
      openTerminal({ host: q.host, port: q.port, username: q.username, auth: "auto", label: `${q.username ? q.username + "@" : ""}${q.host}` });
      setQuick("");
    },
    [openTerminal],
  );

  // ---------------------------------------------------------------- lecture mode: only the terminal, full screen, bigger letters

  const toggleLecture = useCallback(() => {
    const L = lectureRef.current;
    const turningOn = !L.on;
    if (turningOn) {
      const t = tabsRef.current.find((x) => x.id === activeRef.current);
      if (t?.kind !== "term") {
        toast("강의 모드는 터미널 탭에서 켭니다");
        return;
      }
      const fs = getSettings().fontSize;
      L.on = true;
      L.font = fs;
      holdSavedFont(fs); // what is written to disk stays the old size: closing TAC in this mode must not keep it
      updateSettings({ fontSize: Math.min(40, Math.max(fs + 4, Math.round(fs * 1.5))) });
      setLecture(true);
      setLectureHint(true);
    } else {
      L.on = false;
      updateSettings({ fontSize: L.font });
      holdSavedFont(null);
      setLecture(false);
      setLectureHint(false);
    }
    api.setFullscreen(turningOn).catch((e) => toast(`전체 화면을 ${turningOn ? "켜" : "끄"}지 못했습니다: ${errMsg(e)}`, "error"));
    window.setTimeout(() => {
      const t = tabsRef.current.find((x) => x.id === activeRef.current);
      if (t?.kind === "term") getPane(t.activePane)?.focus();
    }, 50);
  }, []);
  useEffect(() => {
    if (!lectureHint) return;
    const h = window.setTimeout(() => setLectureHint(false), 5000);
    return () => window.clearTimeout(h);
  }, [lectureHint]);

  // ---------------------------------------------------------------- shortcuts (shared by terminal + window)

  const handleShortcut = useCallback(
    (e: KeyboardEvent, pane?: PaneController): boolean => {
      // the pane the key was typed in wins over the remembered active pane (focus events can lag)
      const cs = e.ctrlKey && e.shiftKey && !e.altKey;
      if (e.ctrlKey && !e.altKey && e.code === "Tab") {
        cycleTab(e.shiftKey ? -1 : 1);
        return true;
      }
      if (e.altKey && !e.ctrlKey && !e.shiftKey && /^Digit[1-9]$/.test(e.code)) {
        const t = tabsRef.current[Number(e.code.slice(5)) - 1];
        if (t) selectTab(t.id);
        return true;
      }
      if (!cs) return false;
      switch (e.code) {
        case "KeyD":
          duplicate(pane);
          return true;
        case "KeyF":
          setSearchOpen(true);
          return true;
        case "KeyW": {
          // split tab: close only the focused pane (Xshell-like); otherwise close the tab
          const t = tabsRef.current.find((x) => x.id === activeRef.current);
          if (t?.kind === "term" && t.root.kind === "split") closePane(pane && paneIds(t.root).includes(pane.id) ? pane.id : t.activePane);
          else if (t) requestCloseTab(t.id);
          return true;
        }
        case "KeyE":
          split("row", pane);
          return true;
        case "KeyO":
          split("col", pane);
          return true;
        case "KeyB":
          updateSettings({ sidebarVisible: !getSettings().sidebarVisible });
          return true;
        case "KeyN":
          setSessionDlg({});
          return true;
        case "KeyT":
          openHome();
          return true;
        case "KeyL":
          quickRef.current?.focus();
          return true;
        case "KeyS":
          sftpForActive(pane);
          return true;
        case "KeyM":
          if (!e.repeat) toggleLecture(); // a key held down must not flap the mode
          return true;
        case "KeyR": {
          const t = tabsRef.current.find((x) => x.id === activeRef.current);
          const p = pane ?? (t?.kind === "term" ? getPane(t.activePane) : null);
          if (p) void p.disconnect(true);
          return true;
        }
      }
      return false;
    },
    [cycleTab, selectTab, duplicate, requestCloseTab, closePane, split, sftpForActive, openHome, toggleLecture],
  );

  const renamePane = useCallback(async (p: PaneController) => {
    const n = await ui.askText("창 이름 바꾸기", "창 이름 (비우면 원래 이름)", p.label, "변경");
    if (n === null) return;
    p.customLabel = n.trim() || undefined;
    setTick((t) => t + 1);
    setTabs((ts) => [...ts]); // persist workspace
    p.focus();
  }, []);

  const setEncoding = useCallback((p: PaneController, encoding: Encoding) => {
    p.setEncoding(encoding);
    setTabs((ts) => [...ts]); // persist workspace
  }, []);

  const paneMenu = useCallback(
    (x: number, y: number, p: PaneController) => {
      const tab = tabsRef.current.find((t) => t.kind === "term" && paneIds(t.root).includes(p.id)) as TermTab | undefined;
      const multi = tab ? paneIds(tab.root).length > 1 : false;
      const items: MenuItem[] = [
        { label: "복사", shortcut: "Ctrl+Shift+C", disabled: !p.term.hasSelection(), onClick: () => p.copySelection() },
        { label: "붙여넣기", shortcut: "Ctrl+Shift+V", onClick: () => p.pasteFromClipboard() },
        { label: "모두 선택", onClick: () => p.term.selectAll() },
        { label: "찾기", shortcut: "Ctrl+Shift+F", onClick: () => setSearchOpen(true) },
        "sep",
        { label: "세션 복제 (새 탭)", shortcut: "Ctrl+Shift+D", onClick: () => duplicate(p) },
        { label: "오른쪽으로 분할", shortcut: "Ctrl+Shift+E", onClick: () => split("row", p) },
        { label: "아래로 분할", shortcut: "Ctrl+Shift+O", onClick: () => split("col", p) },
        { label: "SFTP 열기", shortcut: "Ctrl+Shift+S", onClick: () => sftpForActive(p) },
        { label: lectureRef.current.on ? "강의 모드 끄기" : "강의 모드 켜기", shortcut: "Ctrl+Shift+M", onClick: toggleLecture },
        "sep",
        { label: "다시 연결", shortcut: "Ctrl+Shift+R", onClick: () => p.disconnect(true) },
        { label: "화면 지우기 (스크롤백 포함)", onClick: () => p.term.clear() },
        p.encoding === "euc-kr"
          ? { label: "이 창의 한글을 UTF-8로 읽기", disabled: p.status === "connecting", onClick: () => setEncoding(p, "") }
          : { label: "이 창의 한글을 EUC-KR로 읽기", disabled: p.status === "connecting", onClick: () => setEncoding(p, "euc-kr") },
        { label: multi ? "이 창 이름 바꾸기" : "탭 이름 바꾸기", onClick: () => (multi ? renamePane(p) : tab && renameTab(tab)) },
        "sep",
        multi
          ? ({ label: "이 창 닫기", shortcut: "Ctrl+Shift+W", danger: true, onClick: () => closePane(p.id) } as MenuItem)
          : ({ label: "탭 닫기", shortcut: "Ctrl+Shift+W", danger: true, onClick: () => tab && requestCloseTab(tab.id) } as MenuItem),
      ];
      showMenu(x, y, items);
    },
    [duplicate, split, sftpForActive, closePane, renamePane, renameTab, requestCloseTab, toggleLecture],
  );

  actions.current.shortcut = handleShortcut;
  actions.current.paneMenu = paneMenu;
  actions.current.renamePane = renamePane;
  actions.current.paneConnected = (p) => {
    const sid = p.target.sessionId;
    if (sid) {
      setRecent((r) => {
        const n = { ...r, [sid]: Date.now() };
        api.settingsSet("recent", JSON.stringify(n)).catch(() => {});
        return n;
      });
    }
    // restored split panes of the same server: one Enter (and one password) wakes them all
    const tab = tabsRef.current.find((t) => t.kind === "term" && paneIds(t.root).includes(p.id)) as TermTab | undefined;
    if (!tab) return;
    paneIds(tab.root).forEach((pid) => {
      const o = getPane(pid);
      if (o && o !== p && o.pendingRestore && o.target.host === p.target.host && o.target.port === p.target.port) {
        // saved without a user name: the one that just worked goes for all of them
        if (!o.target.username && o.target.sessionId === sid) o.target = { ...o.target, username: p.target.username };
        o.connect();
      }
    });
  };
  actions.current.paneFocus = (p) => {
    setTabs((ts) => {
      const tab = ts.find((t) => t.kind === "term" && paneIds(t.root).includes(p.id)) as TermTab | undefined;
      if (!tab || tab.activePane === p.id) return ts;
      return ts.map((t) => (t.id === tab.id ? { ...tab, activePane: p.id } : t));
    });
  };

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      // never let the webview reload / print / open its own find bar: that would drop every session
      const block =
        e.key === "F5" || e.key === "F3" || e.key === "F7" || (e.ctrlKey && !e.shiftKey && ["KeyR", "KeyP", "KeyF", "KeyG", "KeyJ", "KeyU"].includes(e.code));
      if (block) e.preventDefault();
      const inTerm = (e.target as HTMLElement)?.classList?.contains("xterm-helper-textarea");
      if (inTerm) return; // the terminal's own key handler already ran the shortcut
      if (document.querySelector(".modal-back")) return;
      if (handleShortcut(e)) e.preventDefault();
    };
    const ctx = (e: MouseEvent) => {
      const t = e.target as HTMLElement;
      if (!(t instanceof HTMLInputElement || t instanceof HTMLTextAreaElement)) e.preventDefault();
    };
    window.addEventListener("keydown", k, true);
    window.addEventListener("contextmenu", ctx);
    return () => {
      window.removeEventListener("keydown", k, true);
      window.removeEventListener("contextmenu", ctx);
    };
  }, [handleShortcut]);

  // ---------------------------------------------------------------- startup + workspace restore

  useEffect(() => {
    const off = onSettings(setSettings);
    let stopped = false;
    (async () => {
      const [i, s, list, recent] = await Promise.all([api.appInfo(), loadSettings(), reload(), api.settingsGet("recent").catch(() => null)]);
      if (stopped) return;
      setHome(i.home);
      setInfo(i);
      setSettings(s);
      try {
        if (recent) setRecent(JSON.parse(recent));
      } catch {
        /* none yet */
      }
      if (s.restoreWorkspace) {
        const toStart: { p: PaneController; auto: boolean }[] = [];
        try {
          const raw = await api.settingsGet("workspace");
          if (stopped) return;
          const ws = raw ? (JSON.parse(raw) as { tabs: { custom?: string; root: SavedNode }[]; active: number }) : null;
          if (ws?.tabs?.length) {
            const restored: TermTab[] = [];
            const build = (n: SavedNode): LayoutNode => {
              if (n.kind === "split") return { kind: "split", id: uid("split"), dir: n.dir, ratio: n.ratio, a: build(n.a), b: build(n.b) };
              let target = n.target;
              let auto = false;
              if (target.sessionId) {
                const cur = list.find((x) => x.id === target.sessionId);
                if (cur) {
                  target = { ...sessionTarget(cur), encoding: n.target.encoding };
                  auto = cur.auth === "key" || cur.hasPassword;
                } else target = { ...target, sessionId: undefined, auth: "auto" };
              }
              if (!target.sessionId && hasPassword(`${target.username}@`)) {
                target = { ...target, username: target.username.split(":")[0], label: withoutPassword(target.label) };
              }
              const p = newPane(target);
              p.customLabel = n.custom;
              toStart.push({ p, auto });
              return { kind: "pane", paneId: p.id };
            };
            for (const t of ws.tabs) {
              const root = build(t.root);
              restored.push({ id: uid("tab"), kind: "term", custom: t.custom, root, activePane: paneIds(root)[0] });
            }
            // A session opened during startup must keep its tab and its focus.
            setTabs((ts) => [...restored, ...ts]);
            const act = restored[ws.active] ?? restored[0];
            setActiveId((id) => id ?? act.id);
            requestAnimationFrame(() => {
              if (stopped) return;
              toStart.forEach(({ p, auto }) => (auto ? p.connect() : p.idleHint()));
              if (activeRef.current === act.id) getPane(act.activePane)?.focus();
            });
          }
        } catch {
          // A later malformed node can fail after earlier panes were registered.
          for (const { p } of toStart) removePane(p.id);
        }
      }
      ready.current = true;
    })();
    return () => {
      stopped = true;
      off();
      for (const t of tabsRef.current) if (t.kind === "term") paneIds(t.root).forEach(removePane);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // persist workspace (terminal tabs only) whenever tabs change
  useEffect(() => {
    if (!ready.current) return;
    const h = window.setTimeout(() => {
      const term = tabs.filter((t): t is TermTab => t.kind === "term");
      const saved = term.map((t) => ({ custom: t.custom, root: saveNode(t.root) })).filter((t) => t.root);
      const active = Math.max(0, term.findIndex((t) => t.id === activeId));
      api.settingsSet("workspace", JSON.stringify({ tabs: saved, active })).catch(() => {});
    }, 400);
    return () => window.clearTimeout(h);
  }, [tabs, activeId]);

  useEffect(() => {
    document.documentElement.dataset.theme = settings.theme;
  }, [settings.theme]);

  // ---------------------------------------------------------------- derived

  const activeSessionIds = (() => {
    const s = new Set<string>();
    tabs.forEach((t) => {
      if (t.kind === "term")
        paneIds(t.root).forEach((id) => {
          const p = getPane(id);
          if (p?.status === "connected" && p.target.sessionId) s.add(p.target.sessionId);
        });
    });
    return s;
  })();

  const tabStatus = (t: Tab) => {
    if (t.kind !== "term") return t.kind;
    const st = paneIds(t.root).map((id) => getPane(id)?.status ?? "idle");
    if (st.includes("connecting")) return "connecting";
    if (st.every((s) => s === "connected")) return "connected";
    if (st.includes("connected")) return "partial";
    return "disconnected";
  };
  const tabTitle = (t: Tab) =>
    t.kind === "home" ? "새 탭" : plain(t.kind === "sftp" ? t.custom ?? t.title : t.custom ?? getPane(t.activePane)?.label ?? "터미널");

  const tabMenu = (e: React.MouseEvent, t: Tab) => {
    e.preventDefault();
    selectTab(t.id);
    const p = t.kind === "term" ? getPane(t.activePane) : null;
    showMenu(e.clientX, e.clientY, [
      ...(t.kind === "term"
        ? ([
            { label: "세션 복제", shortcut: "Ctrl+Shift+D", onClick: () => duplicate(p) },
            { label: "다시 연결", shortcut: "Ctrl+Shift+R", onClick: () => p?.disconnect(true) },
            { label: "SFTP 열기", shortcut: "Ctrl+Shift+S", onClick: () => sftpForActive(p) },
            "sep",
            { label: "오른쪽으로 분할", shortcut: "Ctrl+Shift+E", onClick: () => split("row", p) },
            { label: "아래로 분할", shortcut: "Ctrl+Shift+O", onClick: () => split("col", p) },
            "sep",
          ] as MenuItem[])
        : t.kind === "sftp"
          ? ([
              { label: "이 서버에 터미널 열기", onClick: () => openTerminal({ ...t.target }) },
              encodingOf(t.target) === "euc-kr"
                ? { label: "파일 이름을 UTF-8로 읽기 (새 탭)", onClick: () => openSftp({ ...t.target, encoding: "" }, null) }
                : { label: "파일 이름을 EUC-KR로 읽기 (새 탭)", onClick: () => openSftp({ ...t.target, encoding: "euc-kr" }, null) },
              "sep",
            ] as MenuItem[])
          : []),
      ...(t.kind !== "home" ? [{ label: "탭 이름 바꾸기", onClick: () => renameTab(t) } as MenuItem] : []),
      { label: "탭 닫기", shortcut: t.kind === "term" && t.root.kind === "split" ? undefined : "Ctrl+Shift+W", onClick: () => requestCloseTab(t.id) },
      {
        label: "다른 탭 모두 닫기",
        disabled: tabs.length < 2,
        onClick: () => closeOtherTabs(t.id),
      },
    ]);
  };

  const moveTab = (from: string, to: string) => {
    if (from === to) return;
    setTabs((ts) => {
      const a = ts.findIndex((t) => t.id === from);
      const b = ts.findIndex((t) => t.id === to);
      if (a < 0 || b < 0) return ts;
      const n = [...ts];
      const [m] = n.splice(a, 1);
      n.splice(b, 0, m);
      return n;
    });
  };

  // sidebar resize
  const startSidebarResize = (e: React.MouseEvent) => {
    e.preventDefault();
    const startX = e.clientX;
    const startW = settings.sidebarWidth;
    const move = (ev: MouseEvent) => updateSettings({ sidebarWidth: Math.min(480, Math.max(160, startW + ev.clientX - startX)) });
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      document.body.classList.remove("resizing-x");
    };
    document.body.classList.add("resizing-x");
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  const connectSession = (s: SessionInfo) => openTerminal(sessionTarget(s));

  return (
    <div className={"app" + (lecture ? " lecture" : "")}>
      {!lecture && (
      <header className="toolbar">
        <button className={"icon-btn" + (settings.sidebarVisible ? " on" : "")} title="세션 목록 (Ctrl+Shift+B)" onClick={() => updateSettings({ sidebarVisible: !settings.sidebarVisible })}>
          <Icon name="sidebar" />
        </button>
        <button className="icon-btn" title="새 세션 (Ctrl+Shift+N)" onClick={() => setSessionDlg({})}>
          <Icon name="plus" />
        </button>
        <form
          className="quick"
          onSubmit={(e) => {
            e.preventDefault();
            connectQuick(quick);
          }}
        >
          <Icon name="plug" size={14} />
          <input
            ref={quickRef}
            value={quick}
            onChange={(e) => setQuick(e.target.value)}
            placeholder="빠른 연결: user@host 또는 user@host:port 입력 후 Enter  (Ctrl+Shift+L)"
            spellCheck={false}
            onKeyDown={(e) => e.key === "Escape" && activePane?.focus()}
          />
        </form>
        <div className="tb-gap" />
        <button className="tb-btn" title="현재 서버의 SFTP 열기 (Ctrl+Shift+S)" disabled={!activePane} onClick={() => sftpForActive()}>
          <Icon name="transfer" />
          <span>SFTP</span>
        </button>
        <button className="icon-btn" title="세션 복제 (Ctrl+Shift+D)" disabled={!activeTab} onClick={() => duplicate()}>
          <Icon name="copy" />
        </button>
        <button className="icon-btn" title="오른쪽으로 분할 (Ctrl+Shift+E)" disabled={!activePane} onClick={() => split("row")}>
          <Icon name="splitH" />
        </button>
        <button className="icon-btn" title="아래로 분할 (Ctrl+Shift+O)" disabled={!activePane} onClick={() => split("col")}>
          <Icon name="splitV" />
        </button>
        <span className="tb-sep" />
        <button className="icon-btn" title="세션 가져오기 (Xshell / PuTTY / OpenSSH)" onClick={() => setImportOpen(true)}>
          <Icon name="import" />
        </button>
        <button className="icon-btn" title="강의 모드: 터미널만 크게 전체 화면으로 (Ctrl+Shift+M)" aria-label="강의 모드" disabled={!activePane} onClick={toggleLecture}>
          <Icon name="expand" />
        </button>
        <button className="icon-btn" title="설정" onClick={() => setSettingsOpen(true)}>
          <Icon name="gear" />
        </button>
        <button className="icon-btn" title="정보, 단축키, 기능, 믿을 수 있는 이유" aria-label="정보" onClick={() => setInfoOpen(true)}>
          <b>?</b>
        </button>
        {settings.cat && <CatLayer tabId={activeTab?.id ?? null} />}
      </header>
      )}

      <div className="main">
        {settings.sidebarVisible && !lecture && (
          <>
            <Sidebar
              sessions={sessions}
              groups={groups}
              width={settings.sidebarWidth}
              activeSessionIds={activeSessionIds}
              onConnect={connectSession}
              onSftp={(s) => openSftp(sessionTarget(s), null)}
              onEdit={(s) => setSessionDlg({ initial: s })}
              onNew={(g) => setSessionDlg({ group: g })}
              onImport={() => setImportOpen(true)}
              reload={reload}
            />
            <div className="resizer-x" onMouseDown={startSidebarResize} />
          </>
        )}
        <section className="work">
          {!lecture && (
            <div className="tabbar" role="tablist" ref={tabBar}>
              {tabs.map((t, i) => (
                <div
                  key={t.id}
                  role="tab"
                  aria-selected={t.id === activeId}
                  className={"tab" + (t.id === activeId ? " active" : "") + (dragTab && dragTab !== t.id ? " droppable" : "")}
                  title={`${tabTitle(t)}${i < 9 ? `  (Alt+${i + 1})` : ""}`}
                  draggable
                  onDragStart={(e) => {
                    setDragTab(t.id);
                    e.dataTransfer.setData("application/x-tac-tab", t.id);
                    e.dataTransfer.effectAllowed = "move";
                  }}
                  onDragEnd={() => setDragTab(null)}
                  onDragOver={(e) => {
                    if (dragTab) {
                      e.preventDefault();
                      moveTab(dragTab, t.id);
                    }
                  }}
                  onMouseDown={(e) => {
                    if (e.button === 0) selectTab(t.id);
                    if (e.button === 1) {
                      e.preventDefault();
                      requestCloseTab(t.id);
                    }
                  }}
                  onDoubleClick={() => renameTab(t)}
                  onContextMenu={(e) => tabMenu(e, t)}
                >
                  {t.kind === "sftp" ? (
                    <Icon name="transfer" size={13} className="tab-ico" />
                  ) : t.kind === "home" ? (
                    <Icon name="terminal" size={13} className="tab-ico" />
                  ) : (
                    <span className={"dot " + tabStatus(t)} />
                  )}
                  <span className="tab-title">{tabTitle(t)}</span>
                  <button
                    className="tab-close"
                    aria-label="탭 닫기"
                    onMouseDown={(e) => e.stopPropagation()}
                    onClick={(e) => {
                      e.stopPropagation();
                      requestCloseTab(t.id);
                    }}
                  >
                    <Icon name="x" size={12} />
                  </button>
                </div>
              ))}
              <button className="tab-new" title="새 탭 (빠른 시작)  Ctrl+Shift+T" onClick={openHome}>
                <Icon name="plus" size={14} />
              </button>
            </div>
          )}
          <div className="stage">
            {(tabs.length === 0 || activeTab?.kind === "home") && (
              <HomeView
                key={activeTab?.id ?? "none"}
                sessions={sessions}
                recent={recent}
                onConnect={connectSession}
                onSftp={(s) => openSftp(sessionTarget(s), null)}
                onEdit={(s) => setSessionDlg({ initial: s })}
                onQuick={connectQuick}
                onNew={() => setSessionDlg({})}
                onImport={() => setImportOpen(true)}
              />
            )}
            {tabs.map((t) =>
              t.kind === "home" ? null : t.kind === "term" ? (
                <div key={t.id} className="tab-body" style={{ display: t.id === activeId ? "flex" : "none" }}>
                  <LayoutView
                    node={t.root}
                    activePane={t.activePane}
                    multi={t.root.kind === "split"}
                    onClosePane={closePane}
                    onRatio={(id, r) => setTabs((ts) => ts.map((x) => (x.id === t.id && x.kind === "term" ? { ...x, root: setRatio(x.root, id, r) } : x)))}
                  />
                  {searchOpen && t.id === activeId && activePane && <SearchBar pane={activePane} onClose={() => { setSearchOpen(false); activePane.focus(); }} />}
                </div>
              ) : (
                <SftpView
                  key={t.id}
                  tabId={t.id}
                  target={t.target}
                  startPath={t.startPath}
                  home={info?.home ?? ""}
                  visible={t.id === activeId}
                  onConnected={(title, target) => setTabs((ts) => ts.map((x) => (x.id === t.id && x.kind === "sftp" ? { ...x, title, target } : x)))}
                />
              ),
            )}
          </div>
        </section>
      </div>

      {!lecture && (
      <footer className="statusbar">
        {activePane ? (
          <>
            <span className={"dot " + activePane.status} />
            <span>{activePane.status === "connected" ? "연결됨" : activePane.status === "connecting" ? "연결 중" : "끊김"}</span>
            <span className="mono">{activePane.status === "connected" ? activePane.statusText : `${activePane.target.username ? activePane.target.username + "@" : ""}${activePane.target.host}:${activePane.target.port}`}</span>
            {activePane.status === "disconnected" && <span className="muted">Enter로 재접속</span>}
            <span className="sb-gap" />
            {activePane.cwd && <span className="mono muted" title="SFTP를 열면 이 경로에서 시작합니다">{plain(activePane.cwd)}</span>}
            <span className="mono">{activePane.term.cols}×{activePane.term.rows}</span>
            <span title="이 서버의 문자 인코딩. 한글이 깨지면 터미널의 오른쪽 클릭 메뉴나 세션 편집에서 바꿉니다">{activePane.encoding === "euc-kr" ? "EUC-KR" : "UTF-8"}</span>
          </>
        ) : (
          <>
            <span className="muted">{activeTab?.kind === "sftp" ? activeTab.custom ?? activeTab.title : "HackNyang TAC"}</span>
            <span className="sb-gap" />
          </>
        )}
        {info?.portable && <span className="badge">Portable</span>}
      </footer>
      )}
      {lecture && lectureHint && (
        <div className="lecture-hint" role="status">
          강의 모드 · 끄기: <kbd>Ctrl+Shift+M</kbd>
        </div>
      )}
      {lecture && activeTab?.kind === "term" && (() => {
        // "idle" (never connected, waiting for Enter) is not a lost connection
        const st = paneIds(activeTab.root).map((id) => getPane(id)?.status);
        const down = st.filter((x) => x === "disconnected").length;
        if (!down) return null;
        return (
          <div className="lecture-alert" role="alert">
            {down < st.length ? "일부 창의 연결이 끊겼습니다" : "연결이 끊겼습니다 · Enter를 누르면 다시 연결합니다"}
          </div>
        );
      })()}

      {sessionDlg && (
        <SessionDialog
          initial={sessionDlg.initial}
          defaultGroup={sessionDlg.group}
          groups={groups}
          secretsSupported={info?.secretsSupported ?? false}
          onClose={() => setSessionDlg(null)}
          onSaved={async (id, connect) => {
            setSessionDlg(null);
            const list = await reload();
            const s = list.find((x) => x.id === id);
            if (s && connect) connectSession(s);
          }}
        />
      )}
      {infoOpen && (
        <InfoDialog
          info={info}
          onClose={() => {
            setInfoOpen(false);
            activePane?.focus(); // typing goes back to the terminal
          }}
        />
      )}
      {settingsOpen && <SettingsDialog settings={settings} info={info} onClose={() => setSettingsOpen(false)} />}
      {importOpen && (
        <ImportDialog
          onClose={() => setImportOpen(false)}
          onDone={() => {
            setImportOpen(false);
            reload();
          }}
        />
      )}
      <DialogHost />
      <ContextMenuHost />
      <ToastHost />
    </div>
  );
}

// ---------------------------------------------------------------- pieces

function PaneHost({
  paneId,
  active,
  multi,
  onClose,
}: {
  paneId: string;
  active: boolean;
  multi: boolean;
  onClose: (id: string) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (ref.current) getPane(paneId)?.attach(ref.current);
  }, [paneId]);
  const p = getPane(paneId);
  // Every split pane is a full session of its own: own header with status, reconnect and close.
  return (
    <div className={"pane-wrap" + (multi ? " multi" : "") + (multi && active ? " active" : "")} onMouseDown={() => p?.focus()}>
      {multi && p && (
        <div
          className="pane-head"
          onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            p.focus();
            p.openMenu(e.clientX, e.clientY);
          }}
          onDoubleClick={() => p.requestRename()}
        >
          <span className={"dot " + p.status} />
          <span className="pane-title">{plain(p.label)}</span>
          <span className="pane-state">
            {p.status === "connected" ? "" : p.status === "connecting" ? "연결 중" : "Enter로 연결"}
          </span>
          <button
            className="pane-btn"
            title={p.status === "connected" ? "다시 연결 (Ctrl+Shift+R)" : "연결"}
            onMouseDown={(e) => e.stopPropagation()}
            onClick={() => {
              if (p.status === "connected") void p.disconnect(true);
              else p.connect();
              p.focus();
            }}
          >
            <Icon name="refresh" size={12} />
          </button>
          <button className="pane-btn close" title="이 창 닫기 (Ctrl+Shift+W)" onMouseDown={(e) => e.stopPropagation()} onClick={() => onClose(paneId)}>
            <Icon name="x" size={12} />
          </button>
        </div>
      )}
      <div ref={ref} className="pane" />
    </div>
  );
}

function LayoutView(props: {
  node: LayoutNode;
  activePane: string;
  multi: boolean;
  onRatio: (id: string, r: number) => void;
  onClosePane: (id: string) => void;
}) {
  const { node } = props;
  const ref = useRef<HTMLDivElement>(null);
  if (node.kind === "pane")
    return <PaneHost paneId={node.paneId} active={props.activePane === node.paneId} multi={props.multi} onClose={props.onClosePane} />;
  const row = node.dir === "row";
  const drag = (e: React.MouseEvent) => {
    e.preventDefault();
    const box = ref.current!.getBoundingClientRect();
    const move = (ev: MouseEvent) => {
      const r = row ? (ev.clientX - box.left) / box.width : (ev.clientY - box.top) / box.height;
      props.onRatio(node.id, Math.min(0.9, Math.max(0.1, r)));
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      document.body.classList.remove(row ? "resizing-x" : "resizing-y");
    };
    document.body.classList.add(row ? "resizing-x" : "resizing-y");
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };
  return (
    <div ref={ref} className={"split " + node.dir}>
      <div className="split-child" style={{ flex: `${node.ratio} 1 0` }}>
        <LayoutView {...props} node={node.a} />
      </div>
      <div className={"divider " + node.dir} onMouseDown={drag} onDoubleClick={() => props.onRatio(node.id, 0.5)} />
      <div className="split-child" style={{ flex: `${1 - node.ratio} 1 0` }}>
        <LayoutView {...props} node={node.b} />
      </div>
    </div>
  );
}

function SearchBar({ pane, onClose }: { pane: PaneController; onClose: () => void }) {
  const [q, setQ] = useState("");
  const opts = { decorations: { matchOverviewRuler: "#22d3ee", activeMatchColorOverviewRuler: "#facc15", matchBackground: "#22d3ee55", activeMatchBackground: "#facc1599" } };
  useEffect(() => () => pane.search.clearDecorations(), [pane]);
  return (
    <div className="searchbar">
      <Icon name="search" size={14} />
      <input
        autoFocus
        value={q}
        placeholder="터미널에서 찾기"
        onChange={(e) => {
          setQ(e.target.value);
          if (e.target.value) pane.search.findPrevious(e.target.value, { ...opts, incremental: true });
          else pane.search.clearDecorations();
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            if (e.shiftKey) pane.search.findNext(q, opts);
            else pane.search.findPrevious(q, opts);
          }
          if (e.key === "Escape") onClose();
        }}
        spellCheck={false}
      />
      <button className="icon-btn" title="이전 (Enter)" onClick={() => pane.search.findPrevious(q, opts)}>
        <Icon name="up" size={14} />
      </button>
      <button className="icon-btn flip" title="다음 (Shift+Enter)" onClick={() => pane.search.findNext(q, opts)}>
        <Icon name="up" size={14} />
      </button>
      <button className="icon-btn" title="닫기 (Esc)" onClick={onClose}>
        <Icon name="x" size={14} />
      </button>
    </div>
  );
}

// Quick Start page shown in an empty window and in every new tab (+): search + session tiles, most recent first.
function HomeView(props: {
  sessions: SessionInfo[];
  recent: Record<string, number>;
  onConnect: (s: SessionInfo) => void;
  onSftp: (s: SessionInfo) => void;
  onEdit: (s: SessionInfo) => void;
  onQuick: (text: string) => void;
  onNew: () => void;
  onImport: () => void;
}) {
  const [q, setQ] = useState("");
  const [sel, setSel] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    requestAnimationFrame(() => inputRef.current?.focus());
  }, []);
  const needle = q.trim().toLowerCase();
  const list = props.sessions
    .filter((s) => !needle || [s.name, s.host, s.username, s.group].some((v) => v?.toLowerCase().includes(needle)))
    .sort((a, b) => (props.recent[b.id] ?? 0) - (props.recent[a.id] ?? 0) || a.name.localeCompare(b.name, "ko"));
  const cur = Math.min(sel, Math.max(0, list.length - 1));
  // Enter: a matching saved session wins; "user@host" (or no match at all) is a direct connect
  const go = () => {
    if (list.length && !q.includes("@")) props.onConnect(list[cur]);
    else if (q.trim()) {
      props.onQuick(q.trim());
      if (hasPassword(q)) setQ("");
    }
  };
  const menu = (e: React.MouseEvent, s: SessionInfo) => {
    e.preventDefault();
    showMenu(e.clientX, e.clientY, [
      { label: "연결", onClick: () => props.onConnect(s) },
      { label: "SFTP 열기", onClick: () => props.onSftp(s) },
      "sep",
      { label: "세션 편집", onClick: () => props.onEdit(s) },
    ]);
  };
  return (
    <div className="home">
      <div className="home-inner">
        <div className="home-head">
          <img src="/mascot-face.png" alt="" width={34} />
          <h1>
            Quick <span>Start</span>
          </h1>
        </div>
        <div className="home-search">
          <Icon name="search" size={15} />
          <input
            ref={inputRef}
            value={q}
            placeholder="세션 이름, 호스트, IP 검색  ·  user@host 입력 후 Enter로 바로 접속"
            spellCheck={false}
            onChange={(e) => {
              setQ(e.target.value);
              setSel(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                go();
              } else if (e.key === "ArrowRight" || e.key === "ArrowDown") {
                if (list.length) {
                  e.preventDefault();
                  setSel(Math.min(list.length - 1, cur + 1));
                }
              } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
                if (list.length) {
                  e.preventDefault();
                  setSel(Math.max(0, cur - 1));
                }
              } else if (e.key === "Escape") setQ("");
            }}
          />
          <button className="icon-btn" title="새 세션 (Ctrl+Shift+N)" onClick={props.onNew}>
            <Icon name="plus" />
          </button>
          <button className="icon-btn" title="세션 가져오기 (Xshell / PuTTY / OpenSSH)" onClick={props.onImport}>
            <Icon name="import" />
          </button>
        </div>
        {props.sessions.length === 0 ? (
          <div className="home-empty">
            <p>저장된 세션이 없습니다. 위에 user@host를 입력해 바로 접속하거나 세션을 등록하세요.</p>
            <div className="empty-actions">
              <button className="btn primary" onClick={props.onNew}>새 세션</button>
              <button className="btn" onClick={props.onImport}>Xshell·OpenSSH 가져오기</button>
            </div>
          </div>
        ) : list.length === 0 ? (
          <div className="home-empty">
            <p>"{q}"와 맞는 세션이 없습니다. Enter를 누르면 이 주소로 바로 접속합니다.</p>
          </div>
        ) : (
          <div className="tiles">
            {list.map((s, i) => (
              <button
                key={s.id}
                className={"tile" + (i === cur ? " sel" : "")}
                title={`${s.username ? s.username + "@" : ""}${s.host}:${s.port}${s.group ? "  ·  " + s.group : ""}\n더블클릭하면 접속합니다`}
                onClick={() => setSel(i)}
                onDoubleClick={() => props.onConnect(s)}
                onContextMenu={(e) => menu(e, s)}
                onKeyDown={(e) => e.key === "Enter" && props.onConnect(s)}
              >
                <span className="tile-ico">
                  <Icon name="terminal" size={22} />
                </span>
                <span className="tile-name">{plain(s.name)}</span>
                <span className="tile-host">{s.host}</span>
              </button>
            ))}
          </div>
        )}
        <div className="keys">
          <span><kbd>Ctrl+Shift+T</kbd> 새 탭</span>
          <span><kbd>Ctrl+Shift+E</kbd> / <kbd>O</kbd> 분할</span>
          <span><kbd>Ctrl+Shift+W</kbd> 창 닫기</span>
          <span><kbd>Ctrl+Shift+D</kbd> 세션 복제</span>
          <span><kbd>Ctrl+Shift+S</kbd> SFTP</span>
          <span><kbd>Ctrl+Tab</kbd> 탭 이동</span>
        </div>
      </div>
    </div>
  );
}
