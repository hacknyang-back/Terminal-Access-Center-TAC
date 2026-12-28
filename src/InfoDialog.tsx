import { useState } from "react";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import type { AppInfo } from "./api";
import { Modal } from "./Dialogs";
import { FEATURES, REPO_URL, SHORTCUTS, TRUST, WHATS_NEW } from "./helpText";
import { toast } from "./ui";

const TABS = ["정보", "단축키", "기능", "믿을 수 있는 이유"] as const;

// Only drawn while open. The address is shown as text with a copy button, not as a link:
// a link would load that page into this window and drop every open session.
export function InfoDialog(props: { info: AppInfo | null; onClose: () => void }) {
  const [tab, setTab] = useState<(typeof TABS)[number]>("정보");
  const copy = () => writeText(REPO_URL).then(() => toast("주소를 복사했습니다", "ok"), () => toast("복사하지 못했습니다", "error"));
  return (
    <Modal title="HackNyang TAC 정보" width={600} onClose={props.onClose} footer={<button type="button" className="btn primary" onClick={props.onClose}>닫기</button>}>
      <div className="seg" role="tablist">
        {TABS.map((t) => (
          <button key={t} type="button" role="tab" aria-selected={tab === t} className={tab === t ? "on" : ""} onClick={() => setTab(t)}>{t}</button>
        ))}
      </div>
      <div className="info-pane" role="tabpanel">
        {tab === "정보" && (
          <>
            <div><b>HackNyang TAC</b> {props.info?.version ?? WHATS_NEW.version} {props.info?.portable && <span className="badge">Portable</span>}</div>
            <div className="muted small">Terminal Access Center · Windows용 가벼운 SSH/SFTP 클라이언트</div>
            <h4>이번에 바뀐 점 (v{WHATS_NEW.version})</h4>
            <ul>{WHATS_NEW.items.map((x) => <li key={x}>{x}</li>)}</ul>
            <h4>저장소 주소</h4>
            <div className="row">
              <code className="info-url">{REPO_URL}</code>
              <button type="button" className="btn small" onClick={copy}>복사</button>
            </div>
          </>
        )}
        {tab === "단축키" &&
          SHORTCUTS.map((g) => (
            <div key={g.title}>
              <h4>{g.title}</h4>
              <div className="kv">
                {g.rows.map((r) => (
                  <div key={r.keys} style={{ display: "contents" }}>
                    <kbd>{r.keys}</kbd>
                    <span>{r.what}</span>
                  </div>
                ))}
              </div>
            </div>
          ))}
        {tab === "기능" && <ul>{FEATURES.map((x) => <li key={x}>{x}</li>)}</ul>}
        {tab === "믿을 수 있는 이유" &&
          TRUST.map((f) => (
            <div key={f.head}>
              <h4>{f.head}</h4>
              <p className="info-fact">{f.body}</p>
            </div>
          ))}
      </div>
    </Modal>
  );
}
