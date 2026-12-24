import { useState } from "react";
import { open as openFile } from "@tauri-apps/plugin-dialog";
import { api, errMsg, tildify, untildify, type Encoding, type SessionInfo } from "./api";
import { Modal } from "./Dialogs";
import { toast } from "./ui";

export function SessionDialog(props: {
  initial?: SessionInfo | null;
  defaultGroup?: string;
  groups: string[];
  secretsSupported: boolean;
  onClose: () => void;
  onSaved: (id: string, connect: boolean) => void;
}) {
  const s = props.initial;
  const [name, setName] = useState(s?.name ?? "");
  const [host, setHost] = useState(s?.host ?? "");
  const [port, setPort] = useState(String(s?.port ?? 22));
  const [username, setUsername] = useState(s?.username ?? "");
  const [auth, setAuth] = useState<"password" | "key">(s?.auth ?? "password");
  const [password, setPassword] = useState("");
  const [savePw, setSavePw] = useState(s?.hasPassword ?? false);
  const [keyPath, setKeyPath] = useState(tildify(s?.keyPath ?? ""));
  const [passphrase, setPassphrase] = useState("");
  const [dropPassphrase, setDropPassphrase] = useState(false);
  const [group, setGroup] = useState(s?.group ?? props.defaultGroup ?? "");
  const [description, setDescription] = useState(s?.description ?? "");
  const [encoding, setEncoding] = useState<Encoding>(s?.encoding ?? "");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const save = async (connect: boolean) => {
    const p = Number(port);
    if (!host.trim()) return setError("호스트를 입력하세요");
    if (host.includes("@")) return setError("호스트에는 주소만 적으세요. 사용자 이름과 비밀번호는 아래에 따로 입력합니다");
    if (!(p > 0 && p < 65536)) return setError("포트 번호가 올바르지 않습니다");
    setBusy(true);
    try {
      // password: undefined = keep stored, "" = remove stored, value = store new
      let pw: string | null | undefined = undefined;
      if (auth === "password") {
        if (!savePw) pw = s?.hasPassword ? "" : undefined;
        else if (password) pw = password;
      } else if (s?.hasPassword) pw = "";
      let pp: string | undefined = undefined; // the same three meanings
      if (auth === "key" && passphrase) pp = passphrase;
      else if (s?.hasPassphrase && (auth !== "key" || dropPassphrase)) pp = "";
      const r = await api.sessionSave({
        id: s?.id,
        name: name.trim() || host.trim(),
        host: host.trim(),
        port: p,
        username: username.trim(),
        auth,
        keyPath: auth === "key" ? untildify(keyPath.trim()) || null : null,
        group: group.trim(),
        description,
        encoding,
        password: pw,
        passphrase: pp,
      });
      if (r.warning) toast(r.warning, "error");
      props.onSaved(r.id, connect);
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setBusy(false);
    }
  };

  const browse = async () => {
    const f = await openFile({ multiple: false, directory: false, title: "개인 키 파일 선택" });
    if (typeof f === "string") setKeyPath(f);
  };

  return (
    <Modal
      title={s ? "세션 편집" : "새 세션"}
      width={460}
      keepOnOutsideClick
      onClose={props.onClose}
      onSubmit={() => save(!s)}
      footer={
        <>
          <button type="button" className="btn" onClick={props.onClose}>취소</button>
          {s ? (
            <button type="submit" className="btn primary" disabled={busy}>저장</button>
          ) : (
            <>
              <button type="button" className="btn" disabled={busy} onClick={() => save(false)}>저장만</button>
              <button type="submit" className="btn primary" disabled={busy}>저장 후 연결</button>
            </>
          )}
        </>
      }
    >
      {error && <div className="form-error">{error}</div>}
      <div className="grid2">
        <label className="field span2">
          <span>호스트 *</span>
          <input autoFocus value={host} onChange={(e) => setHost(e.target.value)} placeholder="192.168.0.10 또는 server.example.com" />
        </label>
        <label className="field">
          <span>사용자</span>
          <input value={username} onChange={(e) => setUsername(e.target.value)} placeholder="root" />
        </label>
        <label className="field">
          <span>포트</span>
          <input value={port} onChange={(e) => setPort(e.target.value.replace(/\D/g, ""))} inputMode="numeric" />
        </label>
        <label className="field span2">
          <span>이름</span>
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder={host || "비우면 호스트 이름 사용"} />
        </label>
      </div>
      <div className="seg">
        <button type="button" className={auth === "password" ? "on" : ""} onClick={() => setAuth("password")}>비밀번호</button>
        <button type="button" className={auth === "key" ? "on" : ""} onClick={() => setAuth("key")}>SSH 키</button>
      </div>
      {auth === "password" ? (
        <>
          <label className="check">
            <input type="checkbox" checked={savePw} disabled={!props.secretsSupported} onChange={(e) => setSavePw(e.target.checked)} />
            <span>
              비밀번호 저장 (Windows DPAPI 암호화)
              {!props.secretsSupported && <em className="muted"> — 이 OS에서는 지원하지 않음</em>}
            </span>
          </label>
          {savePw && (
            <label className="field">
              <span>비밀번호</span>
              <input
                type="password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder={s?.hasPassword ? "저장된 비밀번호 유지 (바꾸려면 입력)" : ""}
                autoComplete="off"
              />
            </label>
          )}
          {!savePw && <div className="hint">접속할 때 비밀번호를 묻습니다.</div>}
        </>
      ) : (
        <>
          <label className="field">
            <span>개인 키 파일</span>
            <div className="row">
              <input value={keyPath} onChange={(e) => setKeyPath(e.target.value)} placeholder="비우면 ~/.ssh/id_ed25519, id_rsa 순서로 시도" />
              <button type="button" className="btn" onClick={browse}>찾아보기</button>
            </div>
          </label>
          {props.secretsSupported && (
            <label className="field">
              <span>키 암호 저장 (선택)</span>
              <input
                type="password"
                value={passphrase}
                onChange={(e) => setPassphrase(e.target.value)}
                placeholder={s?.hasPassphrase && !dropPassphrase ? "저장됨 (바꾸려면 입력)" : "암호 없는 키면 비워 두세요"}
                autoComplete="off"
              />
            </label>
          )}
          {s?.hasPassphrase && !passphrase && (
            <label className="check">
              <input type="checkbox" checked={dropPassphrase} onChange={(e) => setDropPassphrase(e.target.checked)} />
              <span>저장된 키 암호 삭제</span>
            </label>
          )}
        </>
      )}
      <div className="grid2">
        <label className="field">
          <span>그룹</span>
          <input list="tac-groups" value={group} onChange={(e) => setGroup(e.target.value)} placeholder="(없음)" />
          <datalist id="tac-groups">
            {props.groups.map((g) => (
              <option key={g} value={g} />
            ))}
          </datalist>
        </label>
        <label className="field">
          <span>메모</span>
          <input value={description} onChange={(e) => setDescription(e.target.value)} />
        </label>
        <div className="field span2">
          <span>서버의 문자 인코딩</span>
          <div className="seg">
            <button type="button" className={encoding === "" ? "on" : ""} onClick={() => setEncoding("")}>UTF-8 (기본)</button>
            <button type="button" className={encoding === "euc-kr" ? "on" : ""} onClick={() => setEncoding("euc-kr")}>EUC-KR (CP949)</button>
          </div>
          {encoding === "euc-kr" && <div className="hint">한글이 깨져 보이는 오래된 서버에 씁니다. 터미널과 SFTP 파일 이름에 함께 적용됩니다.</div>}
        </div>
      </div>
    </Modal>
  );
}
