// Text of the info dialog. It lives in the program: nothing here is fetched.
// tests/info.test.mjs checks every shortcut below against the key handling in App.tsx, terminal.ts, SftpView.tsx, Sidebar.tsx.

export const REPO_URL = "https://github.com/hacknyang-back/Terminal-Access-Center-TAC";
export const LESSONS_URL = `${REPO_URL}/blob/main/docs/SECURITY_LESSONS.md`;
/** how many weaknesses are written up (fixed, or made to warn first when they cannot be stopped) in docs/SECURITY_LESSONS.md; tests/info.test.mjs counts them */
export const FIXED_WEAKNESSES = 36;

/** what changed in this version: keep it in step with the version in package.json (tests/info.test.mjs) */
export const WHATS_NEW = {
  version: "1.7.0",
  items: [
    "도구 줄의 빈 자리에서 액세스가 돌아다닙니다. 마우스와 입력을 막지 않고, TAC가 뒤에 있으면 앉아서 쉽니다. 설정에서 끌 수 있습니다.",
    "액세스가 나르는 상자는 놀이입니다. 파일 전송과 상관이 없고, 진짜 전송을 하는 동안에는 앉아만 있습니다.",
    "설치 파일로 업데이트해도 작업 표시줄에 옛 아이콘이 남던 것을 고쳤습니다. tac.exe만 바꿔 쓰는 경우는 해당하지 않습니다.",
    "접속, 전송, 비밀번호 저장은 바뀌지 않았습니다.",
  ],
};

export type Row = { keys: string; what: string };
export type Group = { title: string; rows: Row[] };

export const SHORTCUTS: Group[] = [
  {
    title: "어디서나 (터미널 안에서도)",
    rows: [
      { keys: "Ctrl+Shift+T", what: "새 탭 (빠른 시작)" },
      { keys: "Ctrl+Shift+N", what: "새 세션 등록" },
      { keys: "Ctrl+Shift+L", what: "빠른 연결 입력칸으로 이동" },
      { keys: "Ctrl+Tab / Ctrl+Shift+Tab", what: "다음 탭 / 이전 탭" },
      { keys: "Alt+1 ~ Alt+9", what: "그 번호의 탭으로 이동" },
      { keys: "Ctrl+Shift+B", what: "왼쪽 세션 목록 보이기/숨기기" },
      { keys: "Ctrl+Shift+M", what: "강의 모드 켜기/끄기 (터미널만 크게 전체 화면으로)" },
      { keys: "Ctrl+Shift+D", what: "세션 복제 (새 탭)" },
      { keys: "Ctrl+Shift+E", what: "오른쪽으로 분할" },
      { keys: "Ctrl+Shift+O", what: "아래로 분할" },
      { keys: "Ctrl+Shift+W", what: "분할된 창이면 그 창, 아니면 탭 닫기" },
      { keys: "Ctrl+Shift+S", what: "현재 서버의 SFTP 열기" },
      { keys: "Ctrl+Shift+R", what: "다시 연결" },
      { keys: "Ctrl+Shift+F", what: "터미널에서 찾기" },
    ],
  },
  {
    title: "터미널",
    rows: [
      { keys: "Ctrl+C", what: "항상 서버로 가는 중단 신호 (복사가 아닙니다)" },
      { keys: "Ctrl+Shift+C / Ctrl+Insert", what: "선택한 글 복사" },
      { keys: "Ctrl+Shift+V / Shift+Insert", what: "붙여넣기" },
      { keys: "Ctrl+마우스 휠", what: "글자 크기 조절" },
    ],
  },
  {
    title: "찾기 줄",
    rows: [
      { keys: "Enter / Shift+Enter", what: "이전 결과 / 다음 결과" },
      { keys: "Esc", what: "찾기 닫기" },
    ],
  },
  {
    title: "SFTP (파일 목록을 누른 뒤)",
    rows: [
      { keys: "Delete", what: "선택한 파일 삭제" },
      { keys: "F2", what: "이름 바꾸기 (하나만 선택했을 때)" },
      { keys: "F5", what: "목록 새로 읽기" },
      { keys: "Backspace", what: "위 폴더로" },
      { keys: "Ctrl+A", what: "모두 선택" },
    ],
  },
  {
    title: "세션 목록, 창",
    rows: [
      { keys: "Enter", what: "고른 세션에 접속" },
      { keys: "F2", what: "고른 세션 편집" },
      { keys: "Esc", what: "대화상자와 메뉴 닫기. 빠른 연결 입력칸에서는 터미널로 돌아가기" },
    ],
  },
];

export const FEATURES: string[] = [
  "SSH 터미널: 탭, 화면 분할(창마다 독립 세션), 세션 복제, 끊기면 Enter로 다시 연결",
  "빠른 시작: 새 탭에 검색창과 세션 타일, 최근 접속순",
  "강의 모드: 단추 하나로 터미널(분할한 그대로)만 크게 전체 화면으로. 끄면 모두 원래대로. 끄는 키는 Ctrl+Shift+M이고 Esc는 쓰지 않습니다",
  "SFTP: 로컬·원격 2단 보기, 폴더째 전송, 충돌 시 건너뛰기/덮어쓰기, 취소·재시도",
  "인증: 비밀번호, SSH 키(ed25519, RSA, PuTTY의 .ppk, 암호가 걸린 키)",
  "가져오기: Xshell 세션(.xsh), PuTTY, OpenSSH config",
  "한글: UTF-8, 그리고 오래된 서버의 EUC-KR(CP949)",
  "테마: 블랙(기본), Dracula, 화이트",
  "마지막에 열었던 탭을 시작할 때 다시 엽니다 (설정에서 끌 수 있음)",
  "액세스: 도구 줄에서 저절로 돌아다니는 고양이. 하는 일은 없습니다 (설정에서 끌 수 있음)",
];

export type Fact = { head: string; body: string };

export const TRUST: Fact[] = [
  {
    head: "비밀번호는 어디에 어떻게 저장되나",
    body: "저장을 고른 비밀번호와 키의 암호는 Windows DPAPI(지금 로그인한 계정만 풀 수 있는 방식)로 암호화한 것만 내 PC의 TAC 데이터 폴더에 남습니다. 평문으로 저장하지 않고, 로그에 쓰지 않고, 화면 쪽으로 되돌려 보내지도 않습니다.",
  },
  {
    head: "밖으로 보내는 것이 있나",
    body: "내가 접속하려고 고른 SSH 서버 말고는 어디에도 연결하지 않습니다. 텔레메트리, 계정, 자동 업데이트 확인이 없고 내 PC에서 포트를 열어 두지도 않습니다. 이 창의 글도 프로그램 안에 들어 있습니다. 한 가지: 설치 파일은 PC에 WebView2가 없으면 Microsoft에서 내려받습니다(Windows 11에는 기본으로 있습니다).",
  },
  {
    head: "서버가 진짜인지 어떻게 확인하나",
    body: "처음 접속하는 서버는 호스트 키의 지문(SHA-256)을 보여 주고, 내가 허락해야 접속하고 저장합니다. 저장한 뒤 지문이 달라지면 이전 지문과 새 지문을 보여 주며 경고하고, 내가 직접 허락하지 않으면 접속하지 않습니다. 저장된 지문은 설정에서 보고 지울 수 있습니다.",
  },
  {
    head: "지금까지 고친 약점",
    body: `점검에서 찾아 고쳤거나, 막을 수 없는 것은 미리 알리도록 바꾼 약점이 ${FIXED_WEAKNESSES}개입니다. 언제, 어떻게 찾았고 어떻게 다뤘는지는 공개 기록에 있습니다: ${LESSONS_URL}`,
  },
  {
    head: "코드 서명",
    body: "설치 파일과 tac.exe에는 코드 서명이 없습니다. 그래서 처음 실행할 때 Windows SmartScreen이나 백신 경고가 뜰 수 있습니다. 받은 파일이 맞는지는 릴리스 글에 적어 둔 SHA-256 값과 견주어 확인하세요. 배포 파일은 개인 PC가 아니라 GitHub Actions에서만 만듭니다.",
  },
  {
    head: "아직 확인하지 못한 것",
    body: "Windows에서 사람이 직접 확인해야 하는 것(한글 입력기, 모니터 배율, 오래 쓰기, 다른 PC에서 Portable 쓰기)은 아직 확인하지 않았습니다. 확인할 목록은 저장소의 docs/TO_VERIFY.md에 있습니다.",
  },
];
