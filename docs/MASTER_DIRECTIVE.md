# HackNyang TAC — Terminal Access Center
## Master Development Directive v1.1 (최종본)

> Windows PC의 Claude Code에 이 저장소를 열고, 이 문서를 첫 지시로 전달한다.
> v1.0 대비 변경: 문서 4개로 축소 · 요구사항 MUST/LATER 분리 · 테스트 검증자 열 추가 · 기술 위험 2건과 대안 명시 · 시작 정보 섹션 추가 · 이미 구현된 코드 기준으로 최초 작업 지시 변경.

---

## 1. 제품 정의
- 제품: **HackNyang TAC** (Terminal Access Center) — Windows 11 x64용 독립 실행형 SSH/SFTP 데스크톱 클라이언트
- 슬로건: Connect Fast. Work Seamlessly.
- 참고 제품: Xshell, Xftp, Termius, WinSCP, VS Code(탭·분할)
- **성공 기준: Xshell과 Xftp를 지우고 TAC만 설치해도 매일의 운영·교육 업무에 불편이 없다.**
- 기존 HackNyang 제품과 달리 서버에 아무것도 설치하지 않는다. 관리 서버, 에이전트, 로그인, 라이선스 서버가 없다.
- 기능 100개 중 80개를 안 쓰는 제품이 아니라, 매일 쓰는 10개 기능이 완벽한 제품을 만든다.

## 2. 5대 원칙 (모든 결정에 우선)
1. **Lightweight** 2. **Fast** 3. **Reliable** 4. **Secure** 5. **Familiar**

기능을 추가하기 전에 묻는다: 자주 쓰는가? 기존 흐름이 더 편해지는가? 무거워지지 않는가? 유지보수가 늘지 않는가? 기존 기능의 안정성을 해치지 않는가? 하나라도 아니면 추가하지 않는다.

## 3. 절대 금지
- 웹 관리 플랫폼, Linux Controller, FastAPI/HTTP 백엔드, Docker
- 회원가입, 제품 로그인, 라이선스 서버, 클라우드 계정, 텔레메트리
- 모니터링 대시보드, 통계 카드, 그래프, AI 명령 생성, 자동화 워크플로, 플러그인 시스템
- RDP, VNC, X11 Server, Telnet, 다른 HackNyang 제품과의 강제 연동
- 로컬 리스닝 포트, 원격 출력이 로컬 명령 실행으로 이어지는 경로
- 큰 제목·버튼, 과도한 애니메이션, 네온·그라데이션, 터미널 공간을 차지하는 장식, 반복 확인 팝업
- Mock 데이터로 완료 주장, 동작하지 않는 버튼·메뉴
- **테스트하지 않은 항목을 PASS로 기록하는 것**

## 4. 문서 (4개만 유지)
| 파일 | 역할 |
|---|---|
| `CLAUDE.md` | 핵심 규칙·금지 사항. 매 세션 읽는다. 2쪽 이내 유지 |
| `docs/REQUIREMENTS.md` | 요구사항. **MUST(v1.0)** / **LATER** 구분 |
| `docs/TEST_MATRIX.md` | 테스트 현황. PASS / FAIL / BLOCKED / NOT TESTED + **검증자(자동 / 강사님)** |
| `docs/DECISIONS.md` | 기술 결정과 이유, 확정/잠정 상태 |

사용자 매뉴얼, 릴리스 노트, CHANGELOG는 Phase 06에서 만든다. 문서는 항상 실제 구현 상태와 일치해야 한다.

## 5. 범위
`docs/REQUIREMENTS.md`가 기준이다. 요약:

| 영역 | MUST (v1.0) | LATER |
|---|---|---|
| SSH | 비밀번호·키(암호화 키 포함) 인증, PTY, xterm-256color, 한글, 검색, 복사·붙여넣기, Keepalive | IPv6, keyboard-interactive(다단계) |
| 세션 | 등록·수정·삭제·복제, 그룹, 검색, 더블클릭 접속, Quick Connect | 즐겨찾기, 최근 접속, 내보내기 |
| 멀티탭 | 생성·이동·복제·닫기·이름 변경, 좌우·상하 분할, 끊긴 탭 유지, Enter 재접속, 마지막 작업 공간 복원 | 전체 화면, 탭 드래그 분할 |
| SFTP | 좌우 패널, 패널 간 드래그, 폴더 전송, 진행률·속도·취소·재시도, 충돌 처리, 1GB+SHA-256 | 탐색기에서 직접 드롭 |
| 가져오기 | Xshell .xsh, OpenSSH config, 미리보기, 중복 처리 | — |
| 보안 | DPAPI, 호스트 키 확인·변경 차단, CSP, 최소 capability | known_hosts 공유 |
| 배포 | Setup.exe(NSIS), Portable | 업그레이드 검증, 코드 서명 |
| 화면 | 1080p·1440p, DPI 100/125/150%, Dark/Light | 4K, DPI 200%, 다중 모니터 |

LATER 항목은 사용자 승인 없이 착수하지 않는다.

## 6. 구현 디테일 (어기면 안 되는 것)
- **탭 복제**: 접속 정보로 새 SSH 연결을 만든다. 화면이나 원격 프로세스를 복제한다고 표시하지 않는다.
- **세션 독립성**: 패널마다 독립 TCP 연결과 독립 태스크. 한 서버가 멈춰도 다른 패널과 UI는 정상.
- **SFTP 시작 경로**: OSC 7 → 창 제목(`user@host: 경로`) → 홈. 터미널에 명령을 주입하지 않는다.
- **SFTP는 터미널과 별도 연결**: 전송 중에도 터미널 입력이 밀리지 않는다.
- **전송 안전성**: 임시 파일에 쓰고 완료 후 이름 변경. 취소·실패 시 반쪽 파일 삭제. 심볼릭 링크 폴더는 따라가지 않는다. 원격 파일 이름이 로컬 폴더를 벗어나지 못하게 하고 Windows 예약 이름을 처리한다.
- **Xshell 가져오기**: 이름·호스트·포트·사용자·폴더(그룹)만. 암호화된 비밀번호를 복호화하지 않고 재입력을 안내한다.
- **OpenSSH 가져오기**: Host·HostName·User·Port·IdentityFile. ProxyJump/ProxyCommand/Include/Match는 "미지원"으로 표시한다.
- **인증정보**: DPAPI(CurrentUser)로만 저장. 평문 금지, 로그 금지, 프런트엔드 전달 금지. 저장 여부는 사용자가 선택한다.
- **Portable**: exe 옆 `portable.flag`가 있으면 exe 폴더의 `data\`에 저장. 다른 PC에서는 저장된 비밀번호가 복호화되지 않으며 다시 묻는다.
- **호스트 키**: 최초 접속 시 지문 확인. 변경되면 기본 동작은 차단이고, 사용자가 직접 교체를 선택해야만 연결한다. 검증을 끄는 옵션은 만들지 않는다.
- **터미널 조작**: 선택 즉시 복사, 우클릭 붙여넣기(설정), 여러 줄 붙여넣기 확인, 제어문자 경고, Ctrl+Shift+C/V/F/D, Ctrl+휠 글자 크기. **Ctrl+C는 항상 원격 인터럽트.** OSC 52(원격의 클립보드 쓰기)는 지원하지 않는다.

## 7. UI/UX
- 화면 구성: 타이틀 바 / 컴팩트 툴바 / 세션 사이드바(크기 조절·숨김) / 탭 바 / 터미널 작업 공간 / 최소 상태 표시줄. SFTP는 필요할 때만 탭으로 열린다. **터미널이 가장 넓은 공간을 차지한다.**
- 디자인 방향: Termius의 정돈된 디자인 + Xshell의 익숙한 조작 + Xftp의 직관성. 브랜드 색은 네이비 배경 + 시안 포인트(그때의 브랜드 시트 `assets/brand-reference.png`는 옛 마스코트가 있어 v1.4.1에서 지웠다).
- 자주 쓰는 기능을 메뉴 깊이 숨기지 않는다.

| 작업 | 목표 조작 |
|---|---|
| 서버 접속 | 세션 더블클릭 |
| 세션 복제 | Ctrl+Shift+D 또는 탭 우클릭 |
| SFTP | 현재 탭에서 버튼 한 번 (Ctrl+Shift+S) |
| 재접속 | 끊긴 탭에서 Enter |
| 서버 검색 | 검색창에 바로 입력 |
| 분할 | Ctrl+Shift+E / O 또는 우클릭 |
| 글자 크기 | Ctrl+마우스 휠 |

- "예쁘게"가 아니라 **실제 Windows 앱에서 마우스·키보드로 써 보고** 고친다. 브라우저 화면만 보고 UI 검증을 끝내지 않는다.
- 색상·레이아웃의 최종 확정은 Phase 04에서 시안 2~3개를 강사님이 비교한 뒤에 한다. 현재 구현은 1차 시안이다.

## 8. 기술 스택과 위험
| 영역 | 선택 | 비고 |
|---|---|---|
| 프레임워크 | Tauri 2 | WebView2 포함 메모리는 실측 전까지 미확정 |
| 코어 | Rust + Tokio + russh | |
| SFTP | russh-sftp | **위험 1**: 1GB 전송이 불안정하거나 Xftp보다 현저히 느리면 `ssh2`(libssh2)로 교체. 교체 범위는 `sftp.rs` 한 파일 |
| UI | React + TypeScript + xterm.js | **위험 2**: 대량 출력 시 WebGL 렌더러 필수. `yes`·로그 tail에서 FPS·CPU 측정 |
| 저장 | SQLite, Windows DPAPI | |
| 설치 | NSIS Setup.exe + Portable zip | 미서명이면 SmartScreen 경고를 문서에 명시 |

Python, FastAPI, Docker는 쓰지 않는다. 스택은 Phase 00 실측 결과로 확정한다(`DECISIONS.md` D01).

## 9. 개발 단계 (7단계)
지금 상태와 다음 할 일은 [`ROADMAP.md`](ROADMAP.md)에 있다.

| Phase | 내용 | 종료 조건 |
|---|---|---|
| 00 | Windows 개발 환경, SSH 엔진 검증, **벤치마크** | cold start·idle 메모리·타이핑 지연·1GB 전송을 Xshell/Xftp와 숫자로 비교, 스택 확정 |
| 01 | SSH 터미널, 멀티탭 | vim/htop/tmux/한글이 실제 Windows 앱에서 정상 |
| 02 | 세션 관리, 인증정보 보호 | DPAPI 저장·복원, 호스트 키, DB에 평문 없음 확인 |
| 03 | SFTP, 가져오기 | 실제 Xshell 세션 폴더 가져오기, 1GB SHA-256 |
| 04 | UI/UX 최적화 | 시안 비교 후 확정, DPI·IME·단축키 충돌 검증(강사님) |
| 05 | 보안 검증, 리그레션 | 8시간 사용, 메모리 누수, 전체 TEST_MATRIX 재실행 |
| 06 | Setup.exe, Portable 패키징 | 깨끗한 Windows에서 설치·제거, Portable 다른 PC 테스트 |

각 Phase 종료 시 보고: 구현 항목 / 실제 검증 결과 / 실패·미검증 항목 / 측정값 / 알려진 문제 / 다음 Phase 진입 가능 여부.

## 10. 테스트 규칙
- 상태는 PASS / FAIL / BLOCKED / NOT TESTED 넷 중 하나. 추정값으로 PASS 처리하지 않는다.
- 모든 항목에 **검증자**를 적는다.
  - **자동**: Claude Code가 빌드·스크립트로 확인 (`TAC_E2E=1 cargo test e2e`는 실제 sshd 대상 테스트다)
  - **강사님**: 한글 IME, DPI·모니터, 조작감, 8시간 사용, Xshell 대비 체감, 깨끗한 PC 설치
- 강사님 항목은 강사님이 확인하기 전까지 NOT TESTED다. Claude Code는 확인 절차만 준비한다.
- 메모리는 TAC 프로세스와 WebView2 프로세스를 합쳐서 기록한다.
- 파일 전송·삭제 테스트는 전용 테스트 폴더에서만 한다. 기존 HackNyang 서버의 서비스와 데이터를 건드리지 않는다.

## 11. 작업 통제
- 독립 Git 저장소에서 작업한다. 기존 HackNyang 제품의 코드·설정을 바꾸지 않는다.
- 관리자 권한, 시스템 전역 설정, 외부·유료 서비스, 데이터 삭제가 필요하면 먼저 알리고 승인받는다.
- 문제가 생기면 Mock이나 검증 생략으로 우회하지 않는다. 원인을 고치고 같은 테스트를 다시 돌린다.

## 12. 최초 작업 지시 (Windows Claude Code)
이 저장소에는 Phase 00~03 범위의 실제 동작 코드가 이미 있다(Linux에서 실제 sshd로 검증됨, `TEST_MATRIX.md` 참고). **처음부터 다시 만들지 말고 이어서 검증한다.**

1. `CLAUDE.md`, `docs/TEST_MATRIX.md`, `docs/DECISIONS.md`를 읽는다.
2. 개발 도구 확인: Rust(stable, MSVC), Node.js 22+, Visual Studio C++ Build Tools, WebView2 Runtime.
3. `npm install` → `npm run tauri dev`로 실행해 본다.
4. 13절의 테스트 서버 정보로 `TAC_E2E` 자동 테스트를 Windows에서 실행한다.
5. `npm run tauri build`로 Setup.exe를 만들고, Portable zip을 만든다.
6. TEST_MATRIX의 "Windows" 열을 채운다. 자동 항목은 직접, 강사님 항목은 확인 절차를 정리해 강사님에게 요청한다.
7. Phase 00 벤치마크(Xshell/Xftp 비교)를 측정해 기록하고 스택 확정 여부를 보고한다.
8. 보고 후 승인된 범위에서만 다음 Phase로 진행한다.

## 13. 시작 정보 (강사님이 채워 주세요)
비밀번호는 이 파일에 적지 않는다. 실행 시 입력하거나 환경 변수로 준다.

| 항목 | 값 |
|---|---|
| 테스트 VM 주소 (VMware Ubuntu 22.04) | `______` (예: 192.168.___.___) |
| SSH 포트 | `22` |
| 테스트 계정 | `______` |
| 인증 방식 | 비밀번호 / 키 |
| 테스트용 개인 키 경로 | `C:\Users\______\.ssh\______` |
| 전송 테스트 전용 폴더 (서버) | `~/tac_test` |
| Xshell 세션 폴더 | `%USERPROFILE%\Documents\NetSarang Computer\7\Xshell\Sessions` (버전에 따라 `8`, `6`) |
| OpenSSH config | `%USERPROFILE%\.ssh\config` |
| 비교 대상 | Xshell 버전 `____`, Xftp 버전 `____` |
| 코드 서명 인증서 | 없음(미서명 배포) / 있음 |

자동 테스트 실행 예 (PowerShell):
```powershell
$env:TAC_E2E=1; $env:TAC_E2E_HOST="192.168.x.x"; $env:TAC_E2E_PORT="22"
$env:TAC_E2E_USER="계정"; $env:TAC_E2E_PASS="비밀번호"; $env:TAC_E2E_KEYS="C:\tac-test-keys"
cd src-tauri; cargo test e2e -- --nocapture --test-threads=1
```

---
Quality over quantity. Usability over complexity. Real functionality over visual demonstrations.
TAC는 작게 만들되, 완성도까지 작아서는 안 된다.
