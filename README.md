# HackNyang TAC · Access · 액세스

**여러 SSH 탭과 SFTP 전송을 한 작업 공간에서 관리합니다.**

[다운로드 v1.7.1](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/releases/tag/v1.7.1)　·　Windows 11 x64　·　[English](README.en.md)

**빠른 시작**　설치 프로그램과 단일 tac.exe 중 하나를 선택하세요.

실습 서버에 연결한 뒤 탭을 복제하고 포커스와 파일 전송 대상이 맞는지 확인하세요.

<p align="center"><img src="docs/screenshots/linux-tabs.png" width="620" alt="HackNyang TAC · Access · 액세스 — 여러 SSH 탭과 SFTP 전송을 한 작업 공간에서 관리합니다."></p>

<details>
<summary><strong>설치 파일과 SHA-256</strong></summary>

#### [v1.7.1](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/releases/tag/v1.7.1) · 2027-01-01 UTC

- [HackNyang.TAC_1.7.1_x64-setup.exe](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/releases/download/v1.7.1/HackNyang.TAC_1.7.1_x64-setup.exe)  
  SHA-256 `60a449ceafce28e7b629ed792212f70b993a38534d7904afb33e3886753ae74d`
- [tac.exe](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/releases/download/v1.7.1/tac.exe)  
  SHA-256 `880e7fc59e8f8705024a11c80cc802b9aafc73698d5d7c796c4366dd2e45ea35`

실행 전 받은 파일의 SHA-256을 위 값과 대조하세요.

</details>

<details>
<summary><strong>검증 결과와 한계 · 개발 기록</strong></summary>

루프백에서 30개 탭까지 복제한 세 번의 중앙값은 1,262→1,000ms였습니다. 대량 출력 중 입력 지연은 일관되게 줄지 않았습니다.

[설치·사용](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/blob/1ed689d47ebeeb4905b38feda2b18ad2d7eb7723/README.md) · [검증](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/blob/1ed689d47ebeeb4905b38feda2b18ad2d7eb7723/docs/TEST_MATRIX.md) · [개발 기록](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/blob/1ed689d47ebeeb4905b38feda2b18ad2d7eb7723/CHANGELOG.md) · [계획·남은 검증](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/blob/1ed689d47ebeeb4905b38feda2b18ad2d7eb7723/docs/ROADMAP.md)

</details>

---

> **상세 사용법과 개발 기록**

<p align="center">
  <img src="assets/mascot.png" width="140" alt="HackNyang TAC">
</p>

<h1 align="center">HackNyang TAC</h1>
<p align="center"><b>Terminal Access Center</b> — Windows용 가벼운 SSH/SFTP 데스크톱 클라이언트</p>
<p align="center">Tauri 2 · Rust (russh) · React · xterm.js · SQLite · Windows DPAPI</p>

<p align="center">
  <img src="docs/screenshots/linux-tabs.png" width="860" alt="탭으로 여러 서버에 접속한 화면">
</p>

Xshell·Xftp 없이 TAC 하나로 매일 하는 서버 작업을 하는 것이 목표입니다.
기능 수가 아니라 매일 쓰는 기능의 완성도를 기준으로 만듭니다. 설치 파일은 약 5.6MB입니다.

> **현재 버전 v1.7.1**
> SSH 탭을 연달아 복제할 때와 작업 공간을 복원할 때의 메모리 사용량을 줄였습니다. 탭을 바꾼 뒤 이전 창으로 늦게 붙여넣는 문제도 고쳤습니다. [변경 이력](CHANGELOG.md) · [성능 측정과 시험 범위](docs/TEST_MATRIX.md)
> 서버가 필요한 시험은 Linux에서 자동으로 하고, Windows에서 사람이 확인할 것은 [`docs/TO_VERIFY.md`](docs/TO_VERIFY.md)에 적어 둡니다.

## 화면

| 화면 분할 | SFTP 파일 전송 |
|---|---|
| ![터미널을 오른쪽·아래로 분할한 화면](docs/screenshots/linux-split.png) | ![로컬과 원격을 나란히 보는 SFTP 화면](docs/screenshots/linux-sftp.png) |
| 한 탭 안에서 오른쪽·아래로 나눠 씁니다 | 터미널의 현재 폴더에서 바로 열립니다 |

| htop · vim · tmux | Windows 11 첫 실행 |
|---|---|
| ![htop 실행 화면](docs/screenshots/linux-htop.png) | ![Windows 11에서 새 세션 대화상자가 열린 화면](docs/windows-first-run.png) |
| 전체 화면 프로그램도 그대로 동작합니다 | 새 세션 등록 대화상자 |

![도구 줄에서 상자를 내려놓고 만세를 부르는 액세스](docs/screenshots/cat/black.png)

도구 줄의 액세스입니다. v1.7.0을 GitHub의 Windows에서 진짜 `tac.exe`로 켜고 찍었습니다([Dracula](docs/screenshots/cat/dracula.png), [화이트](docs/screenshots/cat/white.png)). 냥이의 상자와 만세는 장식이고, 파일 전송의 결과가 아닙니다. 전송하는 동안에는 앉아 있습니다.

세 가지 테마(블랙, Dracula, 화이트)로 같은 화면을 찍은 것은 [`docs/screenshots/themes/`](docs/screenshots/themes)에 있습니다. v1.6.0의 화면 코드를 브라우저에서 열고 Rust 쪽 자리에 가짜 답을 넣어 찍었으므로, 색과 글자를 보는 용도입니다.

| 블랙 (기본) | Dracula | 화이트 |
|---|---|---|
| ![블랙 테마의 터미널](docs/screenshots/themes/black-01-terminal.png) | ![Dracula 테마의 터미널](docs/screenshots/themes/dracula-01-terminal.png) | ![화이트 테마의 터미널](docs/screenshots/themes/white-01-terminal.png) |

탭·분할·SFTP·htop 화면은 v0.1.0의 Linux 빌드에서, Windows 11의 새 세션 화면은 v1.4.1의 Windows 빌드(Portable)에서 찍었습니다.

## 주요 기능
- **SSH 터미널**: 탭, 화면 분할(창마다 독립 세션, 하나씩 닫기), 세션 복제, 끊기면 Enter로 다시 연결
- **빠른 시작**: 새 탭에 검색창과 세션 타일, 최근 접속순
- **테마**: 블랙(기본) / Dracula / 화이트
- **강의 모드**: 도구 줄의 단추나 Ctrl+Shift+M. 터미널(분할한 그대로)만 크게 전체 화면으로, 끄면 모두 원래대로. 저장하지 않으므로 켠 채 끄고 다시 켜도 보통 모드로 시작합니다
- **액세스**: 도구 줄에서 돌아다니는 마스코트. 설정에서 끕니다
- **정보 창**: 버전과 바뀐 점, 단축키, 기능 소개, 믿을 수 있는 이유(비밀번호 저장, 서버 확인, 코드 서명 없음 등)를 프로그램 안에서 봅니다. 인터넷에서 불러오지 않습니다
- **SFTP**: 로컬·원격 2단 보기, 폴더째 전송, 충돌 시 건너뛰기/덮어쓰기, 취소·재시도
- **인증**: 비밀번호, SSH 키(ed25519, RSA, PuTTY의 .ppk, 암호가 걸린 키)
- **보안**: 비밀번호는 Windows DPAPI로만 저장, 호스트 키가 바뀌면 접속 차단, 서버 파일을 덮어써도 권한과 ACL 유지, 내려받은 파일에 인터넷 표시
- **한글**: UTF-8, 그리고 오래된 서버의 EUC-KR(CP949)
- **가져오기**: Xshell 세션(.xsh), PuTTY, OpenSSH config
- **하지 않는 것**: 회원가입, 클라우드 계정, 텔레메트리, 로컬 리스닝 포트

## 내려받기
Windows 11 x64용 [v1.7.1 설치 파일과 단일 실행 파일](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/releases/tag/v1.7.1)은 같은 페이지의 SHA-256으로 확인할 수 있습니다.
버전 태그(`v*`)를 push하면 GitHub Actions가 Windows에서 빌드해 Releases에 붙입니다. `main`에 push할 때마다 만든 빌드는 Actions 탭의 Artifacts에서 받을 수 있습니다.

| 파일 | 용도 |
|---|---|
| `HackNyang.TAC_1.7.1_x64-setup.exe` | 설치 파일. 시작 메뉴와 제거 항목이 생깁니다 |
| `tac.exe` | 설치 없이 바로 실행하는 단일 파일 |

WebView2 Runtime이 필요합니다(Windows 11은 기본 포함). 코드 서명이 없어서 처음 실행할 때 Windows SmartScreen이나 백신 경고가 뜰 수 있습니다.
업데이트할 때는 TAC를 끄고 새 설치 파일을 실행하거나 `tac.exe`를 새 파일로 바꿉니다. 세션과 저장된 비밀번호는 그대로 남습니다. 작업 표시줄에 고정해 두었다면 설치 화면에서 "제거하지 않기"를 고르세요. "설치하기 전에 제거하기"로 올리면 고정이 풀립니다.
배포용 exe는 개인 PC가 아니라 GitHub Actions에서만 만듭니다. 개인 PC에서 빌드하면 빌드 폴더 경로(사용자 이름 포함)가 exe 안에 들어가기 때문입니다.

## 문서
- 규칙: [`CLAUDE.md`](CLAUDE.md) · 지시문 최종본: [`docs/MASTER_DIRECTIVE.md`](docs/MASTER_DIRECTIVE.md)
- 요구사항: [`docs/REQUIREMENTS.md`](docs/REQUIREMENTS.md) · 테스트 현황: [`docs/TEST_MATRIX.md`](docs/TEST_MATRIX.md) · 결정 기록: [`docs/DECISIONS.md`](docs/DECISIONS.md)
- 보안 점검 기록(학습용): [`docs/SECURITY_LESSONS.md`](docs/SECURITY_LESSONS.md) · 지키는 규칙: [`docs/RULES.md`](docs/RULES.md) · 채점표: [`docs/SCORECARD.md`](docs/SCORECARD.md) · 로드맵: [`docs/ROADMAP.md`](docs/ROADMAP.md)
- 변경 이력: [`CHANGELOG.md`](CHANGELOG.md) · 직접 확인할 항목: [`docs/TO_VERIFY.md`](docs/TO_VERIFY.md)

## Windows에서 빌드
준비물: Rust(stable, MSVC), Node.js 22.22.2 이상(24는 24.15.0 이상), Visual Studio C++ Build Tools("C++를 사용한 데스크톱 개발"), WebView2 Runtime(Windows 11은 기본 포함).
NASM은 없어도 됩니다(`src-tauri/.cargo/config.toml`에서 미리 어셈블된 오브젝트를 쓰도록 설정).

```powershell
npm install
npm run tauri dev      # 개발 실행
npm run tauri build    # src-tauri\target\release\bundle\nsis\ 에 Setup.exe 생성
```

Portable: `src-tauri\target\release\tac.exe`를 폴더에 복사하고 같은 폴더에 빈 파일 `portable.flag`를 만든다. 데이터는 그 폴더의 `data\`에 저장된다.

## 테스트
```powershell
npm test                                     # 화면 쪽 시험 (jsdom, 실제 소스 + 가짜 코어)
node tests/response.mjs                      # Windows Edge 격리 프로필에서 모의 에코 지연 측정
cd src-tauri
cargo test --locked                          # 단위 테스트와 격리된 루프백 SSH·SFTP 시험
$env:TAC_E2E=1; cargo test --locked e2e -- --include-ignored --nocapture --test-threads=1   # 폐기 가능한 OpenSSH 시험 환경 전용 (src\e2e.rs 참고)
```
기본 실행에서는 전용 환경과 대용량 파일이 필요한 시험을 `ignored`로 표시합니다. 실제 SSH 서버로 하는 시험은 `main`에 올릴 때마다 GitHub Actions가 일회용 Ubuntu에서 모두 돌립니다(`tests/sshd.sh`, `.github/workflows/linux-tests.yml`).

## 구조
```
src/                 React UI (App.tsx 탭·분할, terminal.ts 터미널 컨트롤러, SftpView.tsx, Sidebar.tsx)
tests/               화면 쪽 시험 (npm test)
src-tauri/src/
  ssh.rs             연결·인증·호스트 키·터미널 패널
  sftp.rs            SFTP 파일 관리·전송
  remote.rs          SFTP 요청, 바꿔치기할 수 없게 폴더 붙잡기
  store.rs           SQLite (세션, 그룹, 호스트 키, 설정)
  secret.rs          Windows DPAPI
  charset.rs         UTF-8과 EUC-KR
  import.rs          Xshell .xsh / PuTTY / OpenSSH config 가져오기
  e2e.rs             실제 sshd 대상 테스트
  testserver.rs      시험할 때만 쓰는 작은 SSH 서버
```

## 단축키
| 키 | 동작 |
|---|---|
| Ctrl+Shift+D | 세션 복제 (새 탭) |
| Ctrl+Shift+S | 현재 서버 SFTP |
| Ctrl+Shift+E / O | 오른쪽 / 아래 분할 |
| Ctrl+Shift+C / V | 복사 / 붙여넣기 (Ctrl+Insert / Shift+Insert도 가능) |
| Ctrl+Shift+F | 터미널에서 찾기 |
| Ctrl+Tab, Alt+1~9 | 탭 이동 |
| Ctrl+Shift+T | 새 탭 (빠른 시작) |
| Ctrl+Shift+W | 분할된 탭에서는 포커스된 창 하나만, 아니면 탭 닫기 |
| Ctrl+Shift+R | 다시 연결 (끊긴 탭에서는 Enter) |
| Ctrl+Shift+N / L / B | 새 세션 / 빠른 연결 / 세션 목록 숨기기 |
| Ctrl+마우스 휠 | 글자 크기 |

## 라이선스
[Apache License 2.0](LICENSE)입니다. 누구나 무료로 쓰고, 고치고, 나눠 줄 수 있습니다. 나눠 줄 때는 `LICENSE`와 [NOTICE](NOTICE)를 함께 넣고, 고친 파일에는 고쳤다고 적어 주세요. 프로그램에 들어 있는 다른 사람의 부품은 자기 라이선스를 그대로 따릅니다([THIRD-PARTY.txt](THIRD-PARTY.txt)). HackNyang 이름과 고양이 그림은 이 라이선스에 들어 있지 않습니다([이름과 그림](BRAND.md)).
