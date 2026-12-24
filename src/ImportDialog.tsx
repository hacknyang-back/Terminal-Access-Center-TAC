import { useEffect, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { api, errMsg, plain, tildify, untildify, type ImportItem } from "./api";
import { Modal } from "./Dialogs";
import { toast } from "./ui";

type Kind = "xshell" | "putty" | "openssh";

export function ImportDialog(props: { onClose: () => void; onDone: () => void }) {
  const [kind, setKind] = useState<Kind>("xshell");
  const [path, setPath] = useState("");
  const [defaults, setDefaults] = useState<{ xshell: string[]; sshConfig?: string | null }>({ xshell: [] });
  const [items, setItems] = useState<ImportItem[] | null>(null);
  const [checked, setChecked] = useState<Set<number>>(new Set());
  const [warnings, setWarnings] = useState<string[]>([]);
  const [skipDup, setSkipDup] = useState(true);
  const [error, setError] = useState("");

  useEffect(() => {
    api.importDefaults().then((d) => {
      setDefaults(d);
      setPath(tildify(d.xshell[0] ?? ""));
    });
  }, []);

  const switchKind = (k: Kind) => {
    setKind(k);
    setItems(null);
    setError("");
    setPath(tildify({ xshell: defaults.xshell[0], openssh: defaults.sshConfig, putty: "" }[k] ?? ""));
  };

  const browse = async () => {
    const r = await openDialog({ directory: kind === "xshell", multiple: false, title: kind === "xshell" ? "Xshell Sessions 폴더" : "OpenSSH config 파일" });
    if (typeof r === "string") setPath(tildify(r));
  };

  const scan = async () => {
    setError("");
    try {
      const r = await api.importScan(kind, untildify(path.trim()));
      setItems(r.items);
      setWarnings(r.warnings.map(tildify));
      setChecked(new Set(r.items.map((_, i) => i)));
    } catch (e) {
      setError(errMsg(e));
      setItems(null);
    }
  };

  const apply = async () => {
    if (!items) return;
    try {
      const r = await api.importApply(items.filter((_, i) => checked.has(i)), skipDup);
      toast(`${r.added}개 가져옴${r.skipped ? `, 중복 ${r.skipped}개 건너뜀` : ""}`, "ok");
      if (r.failed.length) toast(`${r.failed.length}개는 가져오지 못했습니다 · ${r.failed.join(" · ")}`, "error");
      props.onDone();
    } catch (e) {
      setError(errMsg(e));
    }
  };

  return (
    <Modal
      title="세션 가져오기"
      width={720}
      onClose={props.onClose}
      onSubmit={items ? apply : scan}
      footer={
        <>
          <button type="button" className="btn" onClick={props.onClose}>닫기</button>
          {items ? (
            <button type="submit" className="btn primary" disabled={checked.size === 0}>{checked.size}개 가져오기</button>
          ) : (
            <button type="submit" className="btn primary" disabled={kind !== "putty" && !path.trim()}>미리보기</button>
          )}
        </>
      }
    >
      <div className="seg">
        <button type="button" className={kind === "xshell" ? "on" : ""} onClick={() => switchKind("xshell")}>Xshell (.xsh)</button>
        <button type="button" className={kind === "putty" ? "on" : ""} onClick={() => switchKind("putty")}>PuTTY</button>
        <button type="button" className={kind === "openssh" ? "on" : ""} onClick={() => switchKind("openssh")}>OpenSSH config</button>
      </div>
      {kind !== "putty" && (
        <label className="field">
          <span>{kind === "xshell" ? "Sessions 폴더" : "config 파일"}</span>
          <div className="row">
            <input
              value={path}
              onChange={(e) => {
                setPath(e.target.value);
                setItems(null);
              }}
              placeholder={kind === "xshell" ? "문서\\NetSarang Computer\\7\\Xshell\\Sessions" : "~/.ssh/config"}
              spellCheck={false}
            />
            <button type="button" className="btn" onClick={browse}>찾아보기</button>
          </div>
        </label>
      )}
      <div className="hint">
        {kind === "xshell"
          ? "이름, 호스트, 포트, 사용자, 폴더(그룹)를 가져옵니다. Xshell에 저장된 비밀번호와 키는 가져오지 않으며 첫 접속 때 다시 입력합니다."
          : kind === "putty"
            ? "이 PC의 PuTTY에 저장된 세션을 읽어 이름, 호스트, 포트, 사용자, 키 파일(.ppk) 위치, 문자 인코딩을 가져옵니다. PuTTY의 설정은 바꾸지 않습니다."
            : "Host, HostName, User, Port, IdentityFile을 가져옵니다. ProxyJump, ProxyCommand, Include, Match는 지원하지 않습니다."}
      </div>
      {error && <div className="form-error">{error}</div>}
      {items && (
        <>
          <div className="import-list">
            <div className="import-row header">
              <input
                type="checkbox"
                checked={checked.size === items.length && items.length > 0}
                onChange={(e) => setChecked(e.target.checked ? new Set(items.map((_, i) => i)) : new Set())}
              />
              <span>이름</span>
              <span>접속 대상</span>
              <span>그룹</span>
              <span>참고</span>
            </div>
            {items.length === 0 && <div className="file-empty">가져올 SSH 세션이 없습니다</div>}
            {items.map((it, i) => (
              <label key={i} className="import-row">
                <input
                  type="checkbox"
                  checked={checked.has(i)}
                  onChange={(e) => {
                    const n = new Set(checked);
                    if (e.target.checked) n.add(i);
                    else n.delete(i);
                    setChecked(n);
                  }}
                />
                <span>{plain(it.name)}</span>
                <span className="mono small" title={it.keyPath ? `키 파일: ${plain(tildify(it.keyPath))}` : undefined}>
                  {plain(`${it.username ? it.username + "@" : ""}${it.host}:${it.port}`)}
                  {it.keyPath && ` · 키 ${plain(tildify(it.keyPath))}`}
                </span>
                <span>{plain(it.group)}</span>
                <span className="muted small" title={plain(it.notes.join("\n"), true)}>{plain(it.notes.join(" · "))}</span>
              </label>
            ))}
          </div>
          {warnings.length > 0 && (
            <details className="hint">
              <summary>건너뛴 항목 {warnings.length}개</summary>
              {warnings.map((w, i) => (
                <div key={i}>{plain(w)}</div>
              ))}
            </details>
          )}
          <label className="check">
            <input type="checkbox" checked={skipDup} onChange={(e) => setSkipDup(e.target.checked)} />
            <span>이미 있는 세션(호스트·포트·사용자 동일)은 건너뛰기</span>
          </label>
        </>
      )}
    </Modal>
  );
}
