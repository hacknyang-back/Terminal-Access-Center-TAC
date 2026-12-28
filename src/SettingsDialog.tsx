import { useEffect, useState } from "react";
import { api, type AppInfo } from "./api";
import { Modal } from "./Dialogs";
import { DEFAULT_FONT, updateSettings, type Settings } from "./settings";

export function SettingsDialog(props: { settings: Settings; info: AppInfo | null; onClose: () => void }) {
  const s = props.settings;
  const [hosts, setHosts] = useState<{ host: string; port: number; algorithm: string; fingerprint: string }[]>([]);
  const loadHosts = () => api.knownHosts().then(setHosts).catch(() => {});
  useEffect(() => {
    loadHosts();
  }, []);
  const Check = (p: { k: keyof Settings; label: string }) => (
    <label className="check">
      <input type="checkbox" checked={s[p.k] as boolean} onChange={(e) => updateSettings({ [p.k]: e.target.checked })} />
      <span>{p.label}</span>
    </label>
  );
  return (
    <Modal title="설정" width={520} onClose={props.onClose} footer={<button type="button" className="btn primary" onClick={props.onClose}>닫기</button>}>
      <h4>화면</h4>
      <div className="seg">
        <button type="button" className={s.theme === "black" ? "on" : ""} onClick={() => updateSettings({ theme: "black" })}>블랙 (기본)</button>
        <button type="button" className={s.theme === "dracula" ? "on" : ""} onClick={() => updateSettings({ theme: "dracula" })}>Dracula</button>
        <button type="button" className={s.theme === "white" ? "on" : ""} onClick={() => updateSettings({ theme: "white" })}>화이트</button>
      </div>
      <div className="grid2">
        <label className="field span2">
          <span>터미널 글꼴</span>
          <div className="row">
            <input value={s.fontFamily} onChange={(e) => updateSettings({ fontFamily: e.target.value })} spellCheck={false} />
            <button type="button" className="btn" onClick={() => updateSettings({ fontFamily: DEFAULT_FONT })}>기본값</button>
          </div>
        </label>
        <label className="field">
          <span>글자 크기 (Ctrl+휠로도 조절)</span>
          <input type="number" min={7} max={40} value={s.fontSize} onChange={(e) => updateSettings({ fontSize: Math.min(40, Math.max(7, Number(e.target.value) || 14)) })} />
        </label>
        <label className="field">
          <span>스크롤백 줄 수</span>
          <input type="number" min={500} max={200000} step={500} value={s.scrollback} onChange={(e) => updateSettings({ scrollback: Math.min(200000, Math.max(500, Number(e.target.value) || 10000)) })} />
        </label>
      </div>
      <Check k="cat" label="도구 줄에서 돌아다니는 액세스 보기" />
      <h4>터미널 조작</h4>
      <Check k="copyOnSelect" label="드래그로 선택하면 바로 복사" />
      <Check k="rightClickPaste" label="우클릭으로 붙여넣기 (끄면 우클릭 메뉴, 켠 상태에서는 Shift+우클릭이 메뉴)" />
      <Check k="confirmMultilinePaste" label="여러 줄 붙여넣기 전에 확인" />
      <Check k="cursorBlink" label="커서 깜박임" />
      <Check k="gpuRenderer" label="GPU 렌더러 사용 (WebGL, 출력이 많을 때 더 부드러움)" />
      <Check k="restoreWorkspace" label="시작할 때 마지막 탭 다시 열기" />
      <h4>신뢰한 호스트 키</h4>
      <div className="known-hosts">
        {hosts.length === 0 && <div className="muted small">아직 없습니다</div>}
        {hosts.map((h) => (
          <div key={h.host + h.port} className="known-row">
            <span className="mono small">{h.host}:{h.port}</span>
            <span className="mono small muted" title={h.fingerprint}>{h.algorithm} {h.fingerprint}</span>
            <button type="button" className="btn small ghost" onClick={() => api.knownHostForget(h.host, h.port).then(loadHosts)}>삭제</button>
          </div>
        ))}
      </div>
      {props.info && (
        <div className="about">
          <img src="/mascot.png" alt="" />
          <div>
            <div><b>HackNyang TAC</b> {props.info.version} {props.info.portable && <span className="badge">Portable</span>}</div>
            <div className="muted small">Terminal Access Center · Connect Fast. Work Seamlessly.</div>
            {/* the data folder path contains the Windows account name: never print it, only open it */}
            <button type="button" className="btn small" onClick={() => api.openDataDir().catch(() => {})}>데이터 폴더 열기</button>
          </div>
        </div>
      )}
    </Modal>
  );
}
