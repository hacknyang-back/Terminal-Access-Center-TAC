# HackNyang TAC — 테스트 매트릭스

상태: **PASS** / **FAIL** / **BLOCKED** / **NOT TESTED** (추정으로 PASS 처리 금지)
검증자: **자동** = Claude Code가 스크립트·빌드로 확인 · **강사님** = 사람이 실제 Windows 앱에서 확인

## 현재 요약 (2026-12-10)
- **Linux 열**: 클라우드 Ubuntu 24.04에서 실제 OpenSSH 9.6 서버(loopback)를 대상으로 확인한 결과. 코어 로직과 UI 동작의 근거이지, Windows 품질의 근거가 아니다.
- **Windows 열**: 필수 시나리오(T01~T29)는 전부 NOT TESTED. 강사님 PC(Windows 11 Pro)에서 MSVC 네이티브 빌드, 단위 테스트 5개, 첫 실행(창 표시)만 확인했다. 아래 "Windows 네이티브 빌드 검증" 표 참고.
- Windows에서는 e2e 테스트를 돌리지 않았다(`TAC_E2E` 미설정 시 e2e 7개는 아무것도 하지 않고 통과로 표시되므로 PASS 근거가 아니다).
- 강사님의 VM 대상 테스트: 2026-12-10 강사님이 Windows 빌드로 VM 안 노드에 SSH 접속이 잘 된다고 알려 주심. 인증 방식·호스트 키 창·접속 경로는 아직 확인받지 못해 T01·T02·T05는 NOT TESTED로 둔다.

## v1.2.0 변경 확인 (초안 번호 0.1.1) (2026-12-11, Linux 앱 화면 + 실제 OpenSSH)
| 항목 | 검증자 | Linux | Windows | 근거 |
|---|---|---|---|---|
| 분할 창 3개가 각각 따로 입력·출력 | 자동 | PASS | NOT TESTED | 창마다 다른 명령 입력, 출력이 해당 창에만 나옴 |
| 창 머리줄 X로 그 창만 닫기 | 자동 | PASS | NOT TESTED | 나머지 창의 세션 유지 |
| Ctrl+Shift+W가 키를 누른 창만 닫기 | 자동 | PASS | NOT TESTED | 0.1.0 초안에서 다른 창이 닫히는 문제를 찾아 고친 뒤 재확인 |
| 복원된 분할 창: 한 창에서 Enter+비밀번호 한 번으로 전부 연결 | 자동 | PASS | NOT TESTED | 3개 창 모두 연결됨 |
| 탭 X로 연결된 창 2개 이상 닫을 때 확인 | 자동 | PASS | NOT TESTED | 확인 대화상자 표시 |
| 새 탭(+ / Ctrl+Shift+T) 빠른 시작, 최근 접속순 | 자동 | PASS | NOT TESTED | 방금 접속한 세션이 첫 타일 |
| 타일 더블클릭 시 새 탭 자리에서 접속 | 자동 | PASS | NOT TESTED | 0.1.1 초안에서 탭이 하나 더 생기던 문제를 고친 뒤 재확인 |
| 검색어로 타일 거르기 | 자동 | PASS | NOT TESTED | "web" 입력 시 web-01, web-02만 |
| 테마 전환 블랙 ↔ Dracula | 자동 | PASS | NOT TESTED | 설정에서 전환, ANSI 색 확인 |
| 0.1.0에서 하던 "4개 중 1개만 동작" 현상 | 강사님 | 재현 안 됨 | NOT TESTED | Linux에서는 0.1.0 코드로도 재현되지 않았다. Windows에서 다시 봐 주셔야 함 |

## 1.2.0 이후 개선 확인 (2026-12-23, 브랜치 `improvement/reliability`)
환경: Ubuntu 24.04, 실제 OpenSSH 9.6 (loopback), rustc 1.97.0, Node.js 22.24.0. "앱 화면"은 Linux 빌드를 Xvfb에서 실제 마우스·키보드 입력으로 조작한 것이다.
"1.2.0" 열은 같은 시험이나 조작을 v1.2.0에 했을 때의 결과다.

| 항목 | 1.2.0 | 지금 (Linux) | Windows | 근거 |
|---|---|---|---|---|
| 빠르게 친 글자의 순서 유지 (CPU 부하 중 36자 × 120줄) | FAIL (31줄 뒤바뀜) | PASS | NOT TESTED | 앱 화면, `tests/terminal.test.mjs` |
| 느린 망에서 전송 (내려받기 8Mbps 18MB, 올리기 1.2Mbps 3.5MB) | FAIL (10초 뒤 Timeout) | PASS | NOT TESTED | e2e_12 |
| 세션 목록에서 세션 우클릭 메뉴 | FAIL (빈 곳 메뉴가 뜸) | PASS | NOT TESTED | 앱 화면, `tests/ui.test.mjs` |
| 사용자 이름 없이 저장된 세션 접속·SFTP | FAIL (이름을 계속 다시 물음) | PASS | NOT TESTED | 앱 화면, e2e_08, 화면 시험 |
| SFTP 연결이 끊긴 뒤 다시 연결 (보던 폴더로) | FAIL (버튼 없음) | PASS | NOT TESTED | 앱 화면, e2e_11, 화면 시험 |
| 입력 중 다른 접속이 비밀번호를 물어도 입력 유지 | FAIL (지워짐) | PASS | NOT TESTED | 앱 화면(1.2.0), 화면 시험 |
| 연결 중 탭 닫기·다시 연결 | FAIL (닫은 탭의 연결이 살아남음) | PASS | NOT TESTED | e2e_10 |
| SSH 응답이 없는 서버 | FAIL (30초 넘게 연결 중) | PASS (20초 뒤 실패 표시) | NOT TESTED | silent_server_times_out |
| 전송 중 탭·앱 닫기: 확인하고 `.tacpart`를 남기지 않음 | FAIL | PASS | NOT TESTED | 앱 화면, e2e_13 |
| 같은 이름의 폴더 위에 파일 덮어쓰기: 거부하고 `.tacpart`를 남기지 않음 | FAIL | PASS | NOT TESTED | e2e_13 |
| 느린 망에서 올리기를 취소하고 다른 탭에서 같은 파일을 다시 올려도 내용이 섞이지 않음 | FAIL (1,000바이트 파일이 2.3MB가 됨) | PASS | NOT TESTED | e2e_17 |
| 느린 망(1.2Mbps)에서 올리기 취소가 바로 표시되고, 이어서 탭이나 앱을 닫아도 `.tacpart`가 남지 않음 | FAIL | PASS | NOT TESTED | e2e_16 |
| "다른 탭 모두 닫기": 모두 닫힘, 전송 중이면 한 번 확인 | FAIL (죽은 탭이 남고, 묻지 않고 취소됨) | PASS | NOT TESTED | 화면 시험 |
| 폴더 전송 중 읽을 수 없는 파일이 있어도 나머지 전송 | FAIL (거기서 멈춤) | PASS | NOT TESTED | e2e_15 |
| 삭제한 세션의 열린 탭에서 다시 연결 | FAIL | PASS | NOT TESTED | e2e_09 |
| 저장된 비밀번호가 옛것일 때 새로 입력한 값을 계속 사용 | FAIL | PASS | NOT TESTED | 단위 시험, e2e_14, e2e_18 |
| Ctrl+휠 글자 크기가 다른 설정을 바꿔도 유지 | FAIL | PASS | NOT TESTED | 앱 화면, 화면 시험 |
| 상태 표시줄의 터미널 크기 | FAIL (옛 크기) | PASS | NOT TESTED | 앱 화면, 화면 시험 |
| 연결하는 동안 바뀐 창 크기 반영 | FAIL | PASS | NOT TESTED | 화면 시험 |
| ssh config: BOM·UTF-16, 줄 끝 주석, `Host *` 기본값 | FAIL | PASS | NOT TESTED | 앱 화면(BOM·주석), 단위 시험 |
| 가져오기에서 잘못된 항목 하나가 나머지를 막지 않음 | FAIL | PASS | NOT TESTED | 앱 화면, 단위 시험 |
| 그룹 이름 바꾸기·삭제 (하위 그룹, 같은 이름, `/`로 시작하는 이름) | FAIL | PASS | NOT TESTED | 단위 시험 |
| Esc는 맨 위 창만 닫음, 세션 창 바깥을 눌러도 입력 유지 | FAIL | PASS | NOT TESTED | 화면 시험 |
| 기존 자동 시험 (단위 5, e2e_01~07) | PASS | PASS | NOT TESTED | 고친 기존 시험 없음 |

### Windows에서만 확인할 수 있는 것 — 전부 NOT RUN
| 할 일 | 나와야 하는 결과 |
|---|---|
| 브랜치를 받아 `npm ci`, `npm test`, `npm run build`, `cd src-tauri; cargo test` | 화면 시험 27개, Rust 시험이 모두 ok (e2e는 `TAC_E2E` 없이는 건너뜀) |
| `$env:TAC_E2E=1; cargo test e2e -- --nocapture --test-threads=1 --skip e2e_05` (VM 대상, 환경 변수는 `src/e2e.rs` 위쪽) | 모두 ok. e2e_05는 `kill` 명령이 필요해 Windows에서는 뺀다. e2e_15는 Linux에서만 돈다 |
| 한글로 `안녕하세요`를 치고 바로 Enter를 여러 번 빠르게 | 글자가 빠지거나 Enter보다 뒤로 밀리지 않음 |
| 세션 목록에서 세션을 우클릭 | "연결, SFTP 열기, 편집…, 세션 복제, 그룹 이동…, 삭제" 메뉴 (저장된 비밀번호가 있으면 "저장된 비밀번호 삭제"도) |
| 비밀번호를 저장한 세션에서 서버 비밀번호를 바꾼 뒤 접속, 새 비밀번호를 저장하지 않고 입력 → Ctrl+Shift+S | SFTP가 비밀번호를 다시 묻지 않고 열림 (DPAPI 저장값 대신 방금 입력한 값) |
| SFTP 탭을 연 채 VM을 일시정지하고 1분 뒤 새로 고침, VM을 켠 뒤 "다시 연결" | 끊김 표시와 버튼이 나오고, 보던 폴더로 돌아옴 |
| 실제 느린 망(VPN·휴대폰 테더링)에서 50MB 이상 내려받기 | Timeout 없이 끝남 |
| 큰 파일을 올리는 중에 앱의 X를 누름 | "전송 1개가 진행 중입니다" 창. "취소하고 종료"를 누르면 창이 바로 사라지고, 30초 뒤 서버에 `.tacpart` 파일과 작업 관리자에 TAC가 없음 |
| 내려받을 파일을 다른 프로그램(Excel 등)에서 열어 둔 채 덮어쓰기 | 실패로 표시되고 원래 파일이 그대로이며 `.tacpart`가 없음 |
| 읽기 전용 속성인 파일 위에 내려받아 덮어쓰기 | 덮어써지거나 실패로 표시됨. 실패면 원래 파일이 그대로이고 `.tacpart`가 없음 |
| Ctrl+휠로 글자 크기를 바꾸고 앱을 다시 켬 | 화면 전체 확대가 아니라 터미널 글자만 바뀌고, 바꾼 크기가 유지됨 |
| 메모장에서 "UTF-8(BOM)"으로 저장한 ssh config 가져오기 | 첫 번째 Host도 목록에 나옴 |

자동 테스트 실행: `npm test`, 그리고 `cd src-tauri && TAC_E2E=1 cargo test e2e -- --nocapture --test-threads=1` (환경 변수는 `src/e2e.rs` 상단 참고)

## 필수 시나리오
| ID | 검증 내용 | 검증자 | Linux | Windows | 근거 / 비고 |
|---|---|---|---|---|---|
| T01 | 등록된 서버 더블클릭 접속 | 자동+강사님 | PASS | NOT TESTED | 앱 화면: 세션 등록 → 더블클릭 → 비밀번호 입력 → 접속 (`screenshots/linux-tabs.png`) |
| T02 | 비밀번호 인증 | 자동 | PASS | NOT TESTED | e2e_01, 앱 화면에서도 확인 |
| T03 | SSH 키 인증 (ed25519, RSA, 암호화된 키) | 자동 | PASS | NOT TESTED | e2e_03 |
| T04 | 잘못된 인증정보 처리 | 자동 | PASS | NOT TESTED | e2e_02: 틀린 비밀번호, 비밀번호 없음, 틀린 키 암호, 미등록 키, 닫힌 포트 |
| T05 | 최초 호스트 키 확인 | 자동 | PASS | NOT TESTED | e2e_01·04, 앱 화면에서 지문 대화상자 확인 |
| T06 | 호스트 키 변경 차단 | 자동 | PASS | NOT TESTED | e2e_04: 저장된 지문과 다르면 "changed" 알림 후 차단, 자동 교체 없음. 변경 경고 대화상자 화면은 미확인 |
| T07 | 10개 이상 동시 세션 | 자동 | PASS | NOT TESTED | e2e_05: 12세션 + 복제 1 (코어). 앱 화면에서 탭 10개는 미확인 |
| T08 | 현재 세션 복제 | 자동 | PASS | NOT TESTED | e2e_05: 비밀번호 재입력 없이 새 연결. 앱 화면에서 Ctrl+Shift+D로 새 탭 확인 |
| T09 | 터미널 화면 분할 | 자동 | PASS | NOT TESTED | 앱 화면: 오른쪽·아래 분할 후 각 패널 입력 (`screenshots/linux-split.png`) |
| T10 | vim, htop 정상 동작 | 자동 | PASS | NOT TESTED | 앱 화면: htop, vim(한글 입력·저장), tmux 분할 (`screenshots/linux-htop.png`) |
| T11 | UTF-8 한글 출력 | 자동 | PASS | NOT TESTED | e2e_01, 앱 화면 |
| T11b | **한글 IME 조합 입력** | 강사님 | NOT TESTED | NOT TESTED | 자동화 불가. 조합 중 글자 깨짐·중복 입력 여부 확인 필요 |
| T12 | 복사·붙여넣기 (선택 복사, 우클릭, Ctrl+Shift+C/V) | 강사님 | NOT TESTED | NOT TESTED | 코드 구현됨, 화면에서 미확인 |
| T13 | 여러 줄 붙여넣기 확인, 제어문자 경고 | 강사님 | NOT TESTED | NOT TESTED | 코드 구현됨, 화면에서 미확인 |
| T14 | 연결 끊김 감지 후 Enter 재접속 | 자동 | PASS | NOT TESTED | e2e_05: sshd KILL 즉시 감지, 정지(SIGSTOP)는 keepalive로 59초에 감지. 앱 화면에서 Enter 재접속 확인. 실제 네트워크 단절(랜선·VM 일시정지)은 미확인 |
| T15 | 특정 탭 장애 시 다른 탭 정상 | 자동 | PASS | NOT TESTED | e2e_05: 1개 정지·1개 종료 상태에서 나머지 10개 1초 내 응답 |
| T16 | SFTP 업로드 | 자동 | PASS | NOT TESTED | e2e_07 (코어). 화면에서는 다운로드만 확인 |
| T17 | SFTP 다운로드 | 자동 | PASS | NOT TESTED | e2e_07, 앱 화면에서 더블클릭 다운로드 후 원본과 일치 (`screenshots/linux-sftp.png`) |
| T18 | 1GB 전송 + SHA-256 비교 | 자동 | PASS | NOT TESTED | e2e_07: 1024MB 업로드·다운로드 모두 SHA-256 일치 |
| T19 | 파일 전송 중 터미널 사용 | 자동 | PASS | NOT TESTED | e2e_07: 1GB 업로드 중 명령 왕복 최악 10ms |
| T20 | 파일 충돌, 권한 오류 처리 | 자동 | PASS | NOT TESTED | e2e_07: 건너뛰기/덮어쓰기, `/root` 업로드 시 PERMISSION_DENIED. 충돌 대화상자 화면은 미확인 |
| T21 | 전송 취소, 재시도 | 자동 | PASS | NOT TESTED | e2e_07: 취소 후 반쪽 파일 없음, 재시도 성공. 화면 버튼은 미확인 |
| T22 | Xshell 세션 가져오기 | 자동+강사님 | NOT TESTED | NOT TESTED | 파서 단위 테스트만 통과(직접 만든 UTF-16 샘플). **실제 Xshell이 만든 .xsh 파일로는 한 번도 확인하지 않음** |
| T23 | OpenSSH config 가져오기 | 자동 | NOT TESTED | NOT TESTED | 파서 단위 테스트만 통과. 화면 흐름 미확인 |
| T24 | 인증정보 평문 저장 여부 | 자동 | BLOCKED | NOT TESTED | DPAPI는 Windows 전용. Linux 빌드는 저장 자체를 거부함. Windows에서 저장 후 `tac.db`를 열어 확인 필요 |
| T25 | 종료 후 재실행 (작업 공간 복원) | 자동+강사님 | PASS | NOT TESTED | 앱 화면: 재실행 시 분할 배치까지 복원, 비밀번호가 필요한 탭은 Enter 대기 |
| T26 | DPI 100/125/150%, 창 크기 변경 | 강사님 | NOT TESTED | NOT TESTED | |
| T27 | 8시간 사용, 메모리 | 강사님 | NOT TESTED | NOT TESTED | |
| T28 | Windows 설치·제거 | 강사님 | — | NOT TESTED | |
| T29 | Portable 실행, 다른 PC에서 인증정보 복호화 불가 | 강사님 | — | NOT TESTED | `portable.flag` 로직은 코드 구현됨 |
| T30 | 기존 버전에서 업그레이드 | — | — | — | LATER |

## 추가 자동 검증 (Linux)
| 항목 | 결과 | 근거 |
|---|---|---|
| PTY 크기 변경 반영 (100×30 → 132×43) | PASS | e2e_01 `stty size` |
| Ctrl+C로 실행 중 명령 중단 (exit 130) | PASS | e2e_01 |
| 셸 종료 시 종료 코드 전달, 탭은 유지 | PASS | e2e_01 |
| 실패한 비밀번호가 다음 시도에 재사용되지 않음 | PASS | e2e_02 |
| 거부한 호스트 키가 저장되지 않음 | PASS | e2e_04 |
| SFTP 시작 경로 = 터미널 현재 디렉터리, 없는 경로면 홈 | PASS | e2e_07, 앱 화면(`/var/log`에서 열림) |
| 폴더 재귀 전송(한글 이름), 심볼릭 링크 폴더 미추적 | PASS | e2e_07 |
| 원격 mkdir, 이름 변경(중복 거부), 재귀 삭제 | PASS | e2e_07 |
| 안전하지 않은 파일 이름·Windows 예약 이름 처리 | PASS | 단위 테스트 `sftp::tests::names` |
| 세션·그룹 CRUD, 복제, 호스트 키 저장 | PASS | 단위 테스트 `store::tests` |
| 프런트엔드 타입 검사·빌드 | PASS | `npm run build` |
| Windows 타깃 컴파일 (DPAPI 코드 포함) | PASS | `x86_64-pc-windows-gnu` 교차 컴파일. MSVC 네이티브 빌드는 아래 표 참고. DPAPI 동작(T24)은 NOT TESTED |

## Windows 네이티브 빌드 검증 (2026-12-10, 강사님 PC, 자동)
환경: Windows 11 Pro 10.0.26300 · rustc 1.100.1 (x86_64-pc-windows-msvc) · Node.js 22.24.0 · VS 2022 Build Tools 17.14 + Windows SDK 10.0.26100 · WebView2 158.0.4370.61

| 항목 | 결과 | 근거 |
|---|---|---|
| 프런트엔드 타입 검사·빌드 | PASS | `npm ci`, `npm run build` |
| MSVC release 빌드 (`npm run tauri build`) | PASS | 8분 36초. `target\release\tac.exe` 17,051,648바이트. NASM이 없어 1차 실패 → `src-tauri/.cargo/config.toml`에 `AWS_LC_SYS_PREBUILT_NASM=1` 추가 후 성공 |
| NSIS 설치 파일 생성 | PASS | `bundle\nsis\HackNyang TAC_0.1.0_x64-setup.exe` 4,964,961바이트. **설치 실행은 NOT TESTED** (T28) |
| 단위 테스트 (`cargo test`) | PASS | 실제로 검증한 것은 5개: `import::tests` 3개, `sftp::tests::names`, `store::tests::crud_and_groups`. e2e 7개는 건너뜀 |
| 첫 실행: 창 표시·화면 렌더링 | PASS | `tac.exe` 실행 → 창 제목 "HackNyang TAC", 응답 상태, 세션 목록·새 세션 대화상자 렌더링을 창 캡처로 확인 |
| AhnLab V3 차단 여부 | 차단 없음 | 설치·빌드·실행 중 차단 메시지를 보지 못함. V3 설정은 변경하지 않음. V3 로그를 직접 열어 본 것은 아님 |
| e2e (실제 SSH 서버 대상) | NOT TESTED | Windows에서 접속할 테스트 서버 정보(TAC_E2E_*)가 없어 실행하지 않음 |

## 측정값 (참고용, Linux loopback, 디버그 빌드)
Windows·실제 네트워크 수치가 아니다. Xshell/Xftp 비교는 아직 없다.

| 항목 | 값 | 조건 |
|---|---|---|
| 접속+인증+셸 시작 | 232 ms | 비밀번호 인증, loopback |
| 키 입력 에코 왕복 | 중앙값 2.0 ms, 최대 3.2 ms | 코어만, 화면 렌더링 제외 |
| 12세션 순차 접속 | 1.6 s | |
| 대량 출력 처리 | 33.5 MB/s | 코어만, 화면 렌더링 제외 |
| SFTP 업로드 1GB | 8.0 s (128 MB/s) | russh-sftp 4.0, loopback |
| SFTP 다운로드 1GB | 14.5 s (70 MB/s) | |
| 정지된 서버 감지 | 59 s | keepalive 15초 × 3 |

## Phase 00 벤치마크 (Windows, 강사님 PC) — 설치 파일 크기 외 전부 NOT TESTED
| 항목 | 목표 | TAC | Xshell / Xftp |
|---|---|---|---|
| Cold start | 2초 이내 | | |
| Warm start | 1초 이내 | | |
| Idle 메모리 (TAC + WebView2 합계) | 150MB 이하 | | |
| 탭 10개 메모리 | — | | |
| 타이핑 체감 지연 | 차이 없음 | | |
| `yes` 10초 출력 시 UI 응답·CPU | 끊김 없음 | | |
| 1GB 업로드 / 다운로드 (VMware VM) | Xftp와 비슷 | | |
| 설치 파일 크기 | — | 4.73 MiB (setup.exe), tac.exe 16.3 MiB | |

## 알려진 문제·미구현
- Windows에서는 첫 실행(창 표시)과 강사님의 VM 접속 1회만 있었다. 필수 시나리오는 아직 Windows에서 검증하지 않았다.
- Windows(MSVC) 빌드에는 NASM 또는 `AWS_LC_SYS_PREBUILT_NASM=1`이 필요하다(`src-tauri/.cargo/config.toml`에 설정해 둠).
- `cargo test`는 `TAC_E2E` 없이 돌리면 e2e 테스트가 건너뛰어졌는데도 "ok"로 표시된다. 결과를 읽을 때 주의.
- 탐색기에서 TAC로 파일 직접 드롭, 탭을 끌어서 분할: 미구현(LATER).
- Tauri `freezePrototype` 보안 옵션은 UI 라이브러리와 충돌해 껐다. CSP와 최소 capability는 적용 중.
- 탭 순서 드래그와 설정 화면의 나머지 항목은 코드만 있고 화면 확인을 하지 않았다. OpenSSH 가져오기, 우클릭 메뉴, 터미널 검색은 2026-12-23 Linux 앱 화면에서 확인했다.
- SFTP 전송은 파일의 수정 시각을 유지하지 않는다(받은 시각이 된다).
- 세션을 편집해도 이미 열려 있는 탭의 이름과 주소 표시는 바뀌지 않는다. 다시 연결하면 새 주소로 접속한다.
- Windows에서 확인이 필요한 후보(코드로만 봄): 내 PC에서 대소문자만 바꾸는 이름 변경(`Readme` → `README`)이 "같은 이름이 이미 있습니다"로 거부될 수 있고, 폴더를 가리키는 링크·정션 삭제가 실패할 수 있다.
