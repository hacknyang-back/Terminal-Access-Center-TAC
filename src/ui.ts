// Small promise-based bus so non-React code (terminal controllers) can ask the user things.
import { plain, tildify, type PaneEvent } from "./api";

export type HostKeyEvent = Extract<PaneEvent, { type: "hostKey" }>;

/** `id` keeps the state of one question (typed text) apart from the next one waiting in line */
export type DialogReq = { id: number } & DialogBody;

type DialogBody =
  | {
      kind: "password";
      title: string;
      detail: string;
      label: string;
      error?: string;
      allowSave: boolean;
      resolve: (v: { value: string; save: boolean } | null) => void;
    }
  | { kind: "text"; title: string; label: string; initial: string; okText?: string; resolve: (v: string | null) => void }
  | { kind: "hostkey"; ev: HostKeyEvent; resolve: (v: boolean) => void }
  | {
      kind: "confirm";
      title: string;
      body: string;
      okText: string;
      danger?: boolean;
      extra?: { label: string; value: string }[];
      /** which server it is about, and which file or folder there: a name that somebody else may have chosen, so it is kept apart */
      about?: { server: string; path: string };
      /** the core waits for the answer to this request */
      request?: string;
      /** comes on its own, not as the answer to a click: the user may be clicking something else at this moment */
      unexpected?: boolean;
      resolve: (v: string | null) => void;
    }
  | { kind: "paste"; text: string; dangerous: boolean; missing: string[]; resolve: (v: boolean) => void };

type Listener = (stack: DialogReq[]) => void;
let stack: DialogReq[] = [];
let dialogSeq = 0;
const listeners = new Set<Listener>();

function push(d: DialogBody) {
  stack = [...stack, { ...d, id: ++dialogSeq }];
  listeners.forEach((l) => l(stack));
}
export function popDialog(d: DialogReq) {
  stack = stack.filter((x) => x !== d);
  listeners.forEach((l) => l(stack));
}
export function onDialogs(l: Listener) {
  listeners.add(l);
  return () => listeners.delete(l);
}

export const ui = {
  askSecret(o: { title: string; detail: string; label: string; error?: string; allowSave: boolean }) {
    return new Promise<{ value: string; save: boolean } | null>((resolve) => push({ kind: "password", ...o, resolve }));
  },
  askText(title: string, label: string, initial = "", okText?: string) {
    return new Promise<string | null>((resolve) => push({ kind: "text", title, label, initial, okText, resolve }));
  },
  askHostKey(ev: HostKeyEvent) {
    return new Promise<boolean>((resolve) => push({ kind: "hostkey", ev, resolve }));
  },
  /** returns the chosen value ("ok" or one of extra[].value) or null if cancelled */
  confirm(o: { title: string; body: string; okText?: string; danger?: boolean; extra?: { label: string; value: string }[]; about?: { server: string; path: string }; request?: string; unexpected?: boolean }) {
    return new Promise<string | null>((resolve) =>
      push({ kind: "confirm", ...o, okText: o.okText ?? "확인", resolve }),
    );
  },
  /** Opening a file on another computer makes Windows log in there. Asked once per file. */
  async allowNetworkKey(path: string) {
    const body = `이 세션의 키 파일은 다른 컴퓨터에 있습니다.\n\n${plain(path)}\n\n이 파일을 열면 Windows가 그 컴퓨터에 내 계정으로 로그인을 시도합니다. 직접 지정한 경로가 아니면 취소하고 세션 편집에서 지우세요.`;
    return (await ui.confirm({ title: "다른 컴퓨터의 키 파일", body, okText: "이 파일 사용", danger: true })) === "ok";
  },
  /** What TAC cannot know or prevent on this server. Returns the answer for the core, "" if the user wants none of it. */
  async question(q: { requestId: string; topic: string; path: string }, server: string): Promise<string> {
    const o = { about: { server, path: q.path }, request: q.requestId, unexpected: true };
    const once = "계속하면 이 탭에서는 같은 것을 다시 묻지 않습니다.";
    if (q.topic === "folder" || q.topic === "folderUnknown") {
      const who =
        q.topic === "folder"
          ? "이 폴더는 서버의 다른 사용자도 바꿀 수 있습니다."
          : "이 서버는 폴더의 권한을 알려 주지 않아서, 다른 사용자도 이 폴더를 바꿀 수 있는지 알 수 없습니다.";
      const body = `${who} 보통은 TAC가 폴더를 붙잡아 두고 작업하지만, 이 서버에서는 그렇게 할 수 없습니다. 작업하는 사이에 누군가 폴더를 링크로 바꿔치기하면 다른 곳의 파일이 바뀌거나 지워질 수 있습니다.\n\n이 서버를 함께 쓰는 사람을 모두 믿을 수 있을 때만 계속하세요. ${once}`;
      return (await ui.confirm({ ...o, title: "바꿔치기를 막을 수 없는 폴더", body, okText: "계속", danger: true })) === "ok" ? "go" : "";
    }
    if (q.topic === "acl") {
      const body = `이 파일에 접근 제어 목록(ACL, 사용자마다 따로 정해 둔 권한)이 있는지 이 서버에서는 알 수 없습니다.\n\n• 권한 지키며 덮어쓰기: 지금 있는 파일에 새 내용을 씁니다. ACL이 있어도 그대로 남습니다. 대신 두 번 보내야 해서 시간이 두 배쯤 걸립니다.\n• 새 파일로 바꾸기: 빠르지만, ACL이 있었다면 사라집니다.\n\n${once}`;
      const r = await ui.confirm({ ...o, title: "권한 목록을 알 수 없는 서버", body, okText: "권한 지키며 덮어쓰기", extra: [{ label: "새 파일로 바꾸기", value: "replace" }] });
      return r === "ok" ? "keep" : (r ?? "");
    }
    return "";
  },
  /** The transfer was cancelled, or the tab is closed: a question that is still open goes away. */
  questionOver(requestId: string) {
    for (const d of stack) {
      if (d.kind === "confirm" && d.request === requestId) {
        popDialog(d);
        d.resolve(null);
      }
    }
  },
  /** `missing`: characters that the server's encoding does not have; `text` has "_" in their place */
  confirmPaste(text: string, dangerous: boolean, missing: string[] = []) {
    return new Promise<boolean>((resolve) => push({ kind: "paste", text, dangerous, missing, resolve }));
  },
};

// --- toasts (non-blocking notices)
export interface Toast {
  id: number;
  text: string;
  kind: "info" | "error" | "ok";
}
let toasts: Toast[] = [];
let toastSeq = 0;
const toastListeners = new Set<(t: Toast[]) => void>();
export function toast(text: string, kind: Toast["kind"] = "info") {
  const t = { id: ++toastSeq, text: plain(tildify(text), true), kind };
  toasts = [...toasts, t];
  toastListeners.forEach((l) => l(toasts));
  window.setTimeout(() => {
    toasts = toasts.filter((x) => x.id !== t.id);
    toastListeners.forEach((l) => l(toasts));
  }, kind === "error" ? 6000 : 3000);
}
export function onToasts(l: (t: Toast[]) => void) {
  toastListeners.add(l);
  return () => toastListeners.delete(l);
}
