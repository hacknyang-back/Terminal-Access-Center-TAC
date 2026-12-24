import { useEffect, useRef, useState, type ReactNode } from "react";
import { onDialogs, onToasts, popDialog, type DialogReq, type Toast } from "./ui";
import { Icon } from "./icons";
import { plain } from "./api";

// open modals, oldest first: Esc only closes the one on top
const openModals: symbol[] = [];

export function Modal(props: {
  title: string;
  children: ReactNode;
  footer: ReactNode;
  onClose: () => void;
  width?: number;
  onSubmit?: () => void;
  /** a form with typed text: a stray click beside it must not throw that away */
  keepOnOutsideClick?: boolean;
}) {
  const id = useRef(Symbol("modal")).current;
  useEffect(() => {
    openModals.push(id);
    return () => {
      openModals.splice(openModals.indexOf(id), 1);
    };
  }, [id]);
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (e.key === "Escape" && openModals.at(-1) === id) {
        e.stopPropagation();
        props.onClose();
      }
    };
    window.addEventListener("keydown", k, true);
    return () => window.removeEventListener("keydown", k, true);
  }, [props.onClose, id]);
  return (
    <div className="modal-back" onMouseDown={(e) => e.target === e.currentTarget && !props.keepOnOutsideClick && props.onClose()}>
      <form
        className="modal"
        style={{ width: props.width ?? 420 }}
        onSubmit={(e) => {
          e.preventDefault();
          props.onSubmit?.();
        }}
        role="dialog"
        aria-label={props.title}
      >
        <div className="modal-head">
          <span>{props.title}</span>
          <button type="button" className="icon-btn" onClick={props.onClose} aria-label="닫기">
            <Icon name="x" />
          </button>
        </div>
        <div className="modal-body">{props.children}</div>
        <div className="modal-foot">{props.footer}</div>
      </form>
    </div>
  );
}

function PasswordDialog({ d }: { d: Extract<DialogReq, { kind: "password" }> }) {
  const [v, setV] = useState("");
  const [save, setSave] = useState(false);
  const done = (r: { value: string; save: boolean } | null) => {
    popDialog(d);
    d.resolve(r);
  };
  return (
    <Modal title={d.title} onClose={() => done(null)} onSubmit={() => v && done({ value: v, save })} footer={
      <>
        <button type="button" className="btn" onClick={() => done(null)}>취소</button>
        <button type="submit" className="btn primary" disabled={!v}>연결</button>
      </>
    }>
      <div className="muted mono">{d.detail}</div>
      {d.error && <div className="form-error">{d.error}</div>}
      <label className="field">
        <span>{d.label}</span>
        <input type="password" autoFocus value={v} onChange={(e) => setV(e.target.value)} autoComplete="off" />
      </label>
      {d.allowSave && (
        <label className="check">
          <input type="checkbox" checked={save} onChange={(e) => setSave(e.target.checked)} />
          <span>이 PC에 저장 (Windows 계정으로 암호화)</span>
        </label>
      )}
    </Modal>
  );
}

function TextDialog({ d }: { d: Extract<DialogReq, { kind: "text" }> }) {
  const [v, setV] = useState(d.initial);
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => {
    ref.current?.select();
  }, []);
  const done = (r: string | null) => {
    popDialog(d);
    d.resolve(r);
  };
  return (
    <Modal title={d.title} onClose={() => done(null)} onSubmit={() => v.trim() && done(v)} footer={
      <>
        <button type="button" className="btn" onClick={() => done(null)}>취소</button>
        <button type="submit" className="btn primary" disabled={!v.trim()}>{d.okText ?? "확인"}</button>
      </>
    }>
      <label className="field">
        <span>{d.label}</span>
        <input ref={ref} autoFocus value={v} onChange={(e) => setV(e.target.value)} />
      </label>
    </Modal>
  );
}

/** Questions can come at any moment or wait in line: the second half of a double click must not answer the next one. */
function useReady(at: boolean) {
  const [ready, setReady] = useState(at);
  useEffect(() => {
    const t = setTimeout(() => setReady(true), 600);
    return () => clearTimeout(t);
  }, []);
  return ready;
}

function HostKeyDialog({ d }: { d: Extract<DialogReq, { kind: "hostkey" }> }) {
  const ev = d.ev;
  const changed = ev.status === "changed";
  const ready = useReady(false);
  const done = (ok: boolean) => {
    popDialog(d);
    d.resolve(ok);
  };
  return (
    <Modal
      title={changed ? "경고: 호스트 키가 변경되었습니다" : "처음 접속하는 서버"}
      width={520}
      onClose={() => done(false)}
      footer={
        <>
          <button type="button" className="btn" autoFocus onClick={() => done(false)}>
            {changed ? "연결 차단" : "취소"}
          </button>
          <button type="button" className={"btn " + (changed ? "danger" : "primary")} disabled={!ready} onClick={() => done(true)}>
            {changed ? "새 키로 교체하고 연결" : "신뢰하고 연결"}
          </button>
        </>
      }
    >
      <div className="mono">{ev.host}:{ev.port}</div>
      {changed ? (
        <div className="form-error">
          저장된 키와 서버가 보낸 키가 다릅니다. 서버를 다시 설치했거나 VM을 복제했다면 정상일 수 있지만,
          중간자 공격일 수도 있습니다. 확실하지 않으면 연결하지 마세요.
        </div>
      ) : (
        <p className="muted">이 서버의 호스트 키를 아직 신뢰하지 않았습니다. 지문이 서버 관리자가 알려준 값과 같은지 확인하세요.</p>
      )}
      <div className="kv">
        <span>알고리즘</span>
        <code>{ev.algorithm}</code>
        {changed && (
          <>
            <span>이전 지문</span>
            <code>{ev.oldFingerprint}</code>
          </>
        )}
        <span>{changed ? "새 지문" : "지문"}</span>
        <code className="strong">{ev.fingerprint}</code>
      </div>
    </Modal>
  );
}

function ConfirmDialog({ d }: { d: Extract<DialogReq, { kind: "confirm" }> }) {
  const ready = useReady(!d.unexpected);
  const done = (v: string | null) => {
    popDialog(d);
    d.resolve(v);
  };
  return (
    <Modal title={d.title} width={d.unexpected ? 520 : undefined} onClose={() => done(null)} onSubmit={() => ready && done("ok")} footer={
      <>
        <button type="button" className="btn" autoFocus={d.unexpected} onClick={() => done(null)}>취소</button>
        {d.extra?.map((x) => (
          <button key={x.value} type="button" className="btn" disabled={!ready} onClick={() => done(x.value)}>{x.label}</button>
        ))}
        <button type="submit" autoFocus={!d.unexpected} disabled={!ready} className={"btn " + (d.danger ? "danger" : "primary")}>{d.okText}</button>
      </>
    }>
      <p className="pre">{d.body}</p>
      {d.about && (
        <div className="kv about">
          <span>서버</span>
          <code>{plain(d.about.server)}</code>
          <span>위치</span>
          <code>{plain(d.about.path)}</code>
        </div>
      )}
    </Modal>
  );
}

/** A character that can be seen is shown, any other one by its number. */
const seen = (c: string) => (/^[\p{L}\p{N}\p{P}\p{S}]$/u.test(c) && plain(c) === c ? c : `U+${c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}`);

function PasteDialog({ d }: { d: Extract<DialogReq, { kind: "paste" }> }) {
  const lines = d.text.split(/\r\n|\r|\n/);
  const done = (ok: boolean) => {
    popDialog(d);
    d.resolve(ok);
  };
  const careful = d.dangerous || d.missing.length > 0;
  const shown = plain(d.text.replace(/\r\n?/g, "\n").replace(/\x1b/g, "␛"), true);
  return (
    <Modal title="붙여넣기 확인" width={560} onClose={() => done(false)} onSubmit={() => done(true)} footer={
      <>
        <button type="button" className="btn" autoFocus={careful} onClick={() => done(false)}>취소</button>
        <button type="submit" autoFocus={!careful} className={"btn " + (careful ? "danger" : "primary")}>붙여넣기</button>
      </>
    }>
      {d.dangerous && <div className="form-error">제어 문자(ESC 등)가 포함되어 있습니다. 출처를 확인하세요.</div>}
      {d.missing.length > 0 && (
        <div className="form-error">
          이 창의 문자 인코딩(EUC-KR)에 없는 글자가 있어 _로 바꿔 보냅니다: {d.missing.slice(0, 10).map(seen).join(", ")}
          {d.missing.length > 10 && ` 외 ${d.missing.length - 10}가지`}. 파일 이름이나 명령이 달라질 수 있습니다.
        </div>
      )}
      <div className="muted">{lines.length}줄을 터미널에 붙여넣습니다. 줄바꿈마다 명령이 실행될 수 있습니다.</div>
      <pre className="paste-preview">{shown.length > 4000 ? `${shown.slice(0, 4000)}\n… (뒤에 ${shown.length - 4000}자가 더 있습니다)` : shown}</pre>
    </Modal>
  );
}

export function DialogHost() {
  const [stack, setStack] = useState<DialogReq[]>([]);
  useEffect(() => {
    const off = onDialogs(setStack);
    return () => {
      off();
    };
  }, []);
  const d = stack[0];
  if (!d) return null;
  switch (d.kind) {
    case "password":
      return <PasswordDialog key={d.id} d={d} />;
    case "text":
      return <TextDialog key={d.id} d={d} />;
    case "hostkey":
      return <HostKeyDialog key={d.id} d={d} />;
    case "confirm":
      return <ConfirmDialog key={d.id} d={d} />;
    case "paste":
      return <PasteDialog key={d.id} d={d} />;
  }
}

export function ToastHost() {
  const [t, setT] = useState<Toast[]>([]);
  useEffect(() => {
    const off = onToasts(setT);
    return () => {
      off();
    };
  }, []);
  return (
    <div className="toasts">
      {t.map((x) => (
        <div key={x.id} className={"toast " + x.kind}>{x.text}</div>
      ))}
    </div>
  );
}
