import { useMemo, useState, type DragEvent } from "react";
import { api, errMsg, plain, type SessionInfo } from "./api";
import { Icon } from "./icons";
import { showMenu } from "./ContextMenu";
import { toast, ui } from "./ui";

interface GroupNode {
  name: string;
  path: string;
  children: GroupNode[];
  sessions: SessionInfo[];
}

function buildTree(sessions: SessionInfo[], groups: string[]): GroupNode {
  const root: GroupNode = { name: "", path: "", children: [], sessions: [] };
  const ensure = (path: string): GroupNode => {
    if (!path) return root;
    let node = root;
    let acc = "";
    for (const part of path.split("/").filter(Boolean)) {
      acc = acc ? `${acc}/${part}` : part;
      let c = node.children.find((x) => x.name === part);
      if (!c) {
        c = { name: part, path: acc, children: [], sessions: [] };
        node.children.push(c);
      }
      node = c;
    }
    return node;
  };
  groups.forEach((g) => ensure(g));
  sessions.forEach((s) => ensure(s.group).sessions.push(s));
  const sort = (n: GroupNode) => {
    n.children.sort((a, b) => a.name.localeCompare(b.name, "ko"));
    n.children.forEach(sort);
  };
  sort(root);
  return root;
}

export function Sidebar(props: {
  sessions: SessionInfo[];
  groups: string[];
  width: number;
  activeSessionIds: Set<string>;
  onConnect: (s: SessionInfo) => void;
  onSftp: (s: SessionInfo) => void;
  onEdit: (s: SessionInfo) => void;
  onNew: (group: string) => void;
  onImport: () => void;
  reload: () => void;
}) {
  const [q, setQ] = useState("");
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [selected, setSelected] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<string | null>(null);

  const query = q.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      query
        ? props.sessions.filter((s) =>
            [s.name, s.host, s.username, s.group, s.description].some((v) => v?.toLowerCase().includes(query)),
          )
        : props.sessions,
    [props.sessions, query],
  );
  const tree = useMemo(() => buildTree(filtered, query ? [] : props.groups), [filtered, props.groups, query]);

  const act = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
    } catch (e) {
      toast(errMsg(e), "error");
    }
    props.reload();
  };

  const sessionMenu = (e: React.MouseEvent, s: SessionInfo) => {
    e.preventDefault();
    e.stopPropagation(); // otherwise the menu of the empty area replaces this one
    setSelected(s.id);
    showMenu(e.clientX, e.clientY, [
      { label: "연결", shortcut: "Enter", onClick: () => props.onConnect(s) },
      { label: "SFTP 열기", onClick: () => props.onSftp(s) },
      "sep",
      { label: "편집…", onClick: () => props.onEdit(s) },
      { label: "세션 복제", onClick: () => act(() => api.sessionDuplicate(s.id)) },
      {
        label: "그룹 이동…",
        onClick: async () => {
          const g = await ui.askText("그룹 이동", "그룹 이름 (비우면 최상위, 하위는 / 로 구분)", s.group, "이동");
          if (g !== null) act(() => api.sessionMove(s.id, g));
        },
      },
      ...(s.hasPassword
        ? [{ label: "저장된 비밀번호 삭제", onClick: () => act(() => api.sessionForgetPassword(s.id)) } as const]
        : []),
      ...(s.hasPassphrase
        ? [{ label: "저장된 키 암호 삭제", onClick: () => act(() => api.sessionForgetPassphrase(s.id)) } as const]
        : []),
      "sep",
      {
        label: "삭제",
        danger: true,
        onClick: async () => {
          const ok = await ui.confirm({ title: "세션 삭제", body: `"${s.name}" 세션을 삭제할까요?`, okText: "삭제", danger: true });
          if (ok) act(() => api.sessionDelete(s.id));
        },
      },
    ]);
  };

  const groupMenu = (e: React.MouseEvent, g: GroupNode) => {
    e.preventDefault();
    e.stopPropagation();
    showMenu(e.clientX, e.clientY, [
      { label: "이 그룹에 새 세션…", onClick: () => props.onNew(g.path) },
      {
        label: "하위 그룹 만들기…",
        onClick: async () => {
          const n = await ui.askText("하위 그룹", "그룹 이름", "", "만들기");
          if (n) act(() => api.groupCreate(`${g.path}/${n.trim()}`));
        },
      },
      {
        label: "이름 바꾸기…",
        onClick: async () => {
          const n = await ui.askText("그룹 이름 바꾸기", "새 이름", g.path, "변경");
          if (n && n !== g.path) {
            act(() => api.groupRename(g.path, n)); // sub-groups move along
          }
        },
      },
      "sep",
      {
        label: "그룹 삭제 (세션은 유지)",
        danger: true,
        onClick: async () => {
          const ok = await ui.confirm({
            title: "그룹 삭제",
            body: `"${g.path}" 그룹을 삭제할까요? 안의 세션은 삭제되지 않고 최상위로 이동합니다.`,
            okText: "삭제",
            danger: true,
          });
          if (ok) act(() => api.groupDelete(g.path)); // sub-groups too
        },
      },
    ]);
  };

  const backgroundMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    showMenu(e.clientX, e.clientY, [
      { label: "새 세션…", onClick: () => props.onNew("") },
      {
        label: "새 그룹…",
        onClick: async () => {
          const n = await ui.askText("새 그룹", "그룹 이름 (하위 그룹은 / 로 구분)", "", "만들기");
          if (n) act(() => api.groupCreate(n));
        },
      },
      "sep",
      { label: "가져오기 (Xshell / PuTTY / OpenSSH)…", onClick: props.onImport },
    ]);
  };

  const onDrop = (e: DragEvent, group: string) => {
    e.preventDefault();
    e.stopPropagation();
    setDropTarget(null);
    const id = e.dataTransfer.getData("application/x-tac-session");
    if (id) act(() => api.sessionMove(id, group));
  };
  const dragOver = (e: DragEvent, group: string) => {
    if (!e.dataTransfer.types.includes("application/x-tac-session")) return;
    e.preventDefault();
    e.stopPropagation();
    setDropTarget(group);
  };

  const renderSession = (s: SessionInfo, depth: number) => (
    <div
      key={s.id}
      className={"tree-row session" + (selected === s.id ? " sel" : "")}
      style={{ paddingLeft: 10 + depth * 14 }}
      tabIndex={0}
      draggable
      onDragStart={(e) => {
        e.dataTransfer.setData("application/x-tac-session", s.id);
        e.dataTransfer.effectAllowed = "move";
      }}
      onClick={() => setSelected(s.id)}
      onDoubleClick={() => props.onConnect(s)}
      onKeyDown={(e) => {
        if (e.key === "Enter") props.onConnect(s);
        if (e.key === "F2") props.onEdit(s);
      }}
      onContextMenu={(e) => sessionMenu(e, s)}
      title={`${s.username ? s.username + "@" : ""}${s.host}:${s.port}${s.description ? "\n" + s.description : ""}`}
    >
      <span className={"dot" + (props.activeSessionIds.has(s.id) ? " on" : "")} />
      <span className="tree-name">{plain(s.name)}</span>
      <span className="tree-sub">{plain(s.host)}</span>
      {s.auth === "key" && <Icon name="key" size={12} className="tree-flag" />}
    </div>
  );

  const renderGroup = (g: GroupNode, depth: number): React.ReactNode => {
    const isCollapsed = !query && collapsed.has(g.path);
    return (
      <div key={g.path}>
        <div
          className={"tree-row group" + (dropTarget === g.path ? " drop" : "")}
          style={{ paddingLeft: 6 + depth * 14 }}
          onClick={() =>
            setCollapsed((c) => {
              const n = new Set(c);
              if (n.has(g.path)) n.delete(g.path);
              else n.add(g.path);
              return n;
            })
          }
          onContextMenu={(e) => groupMenu(e, g)}
          onDragOver={(e) => dragOver(e, g.path)}
          onDragLeave={() => setDropTarget(null)}
          onDrop={(e) => onDrop(e, g.path)}
        >
          <Icon name="chevron" size={12} className={"chev" + (isCollapsed ? "" : " open")} />
          <Icon name={isCollapsed ? "folder" : "folderOpen"} size={14} className="folder-ico" />
          <span className="tree-name">{plain(g.name)}</span>
          <span className="tree-count">{countSessions(g)}</span>
        </div>
        {!isCollapsed && (
          <>
            {g.children.map((c) => renderGroup(c, depth + 1))}
            {g.sessions.map((s) => renderSession(s, depth + 1))}
          </>
        )}
      </div>
    );
  };

  return (
    <aside className="sidebar" style={{ width: props.width }}>
      <div className="side-search">
        <Icon name="search" size={14} />
        <input
          value={q}
          onChange={(e) => setQ(e.target.value)}
          placeholder="이름, IP, 그룹 검색"
          onKeyDown={(e) => {
            if (e.key === "Escape") setQ("");
            if (e.key === "Enter" && filtered.length === 1) props.onConnect(filtered[0]);
          }}
          spellCheck={false}
        />
      </div>
      <div
        className={"tree" + (dropTarget === "" ? " drop" : "")}
        onContextMenu={backgroundMenu}
        onDragOver={(e) => dragOver(e, "")}
        onDragLeave={() => setDropTarget(null)}
        onDrop={(e) => onDrop(e, "")}
      >
        {tree.children.map((g) => renderGroup(g, 0))}
        {tree.sessions.map((s) => renderSession(s, 0))}
        {props.sessions.length === 0 && (
          <div className="side-empty">
            <p>등록된 세션이 없습니다.</p>
            <button className="btn small" onClick={() => props.onNew("")}>새 세션</button>
            <button className="btn small" onClick={props.onImport}>Xshell·OpenSSH 가져오기</button>
          </div>
        )}
        {props.sessions.length > 0 && filtered.length === 0 && <div className="side-empty">검색 결과 없음</div>}
      </div>
    </aside>
  );
}

function countSessions(g: GroupNode): number {
  return g.sessions.length + g.children.reduce((a, c) => a + countSessions(c), 0);
}
