# HackNyang TAC — 테스트 매트릭스

상태: **PASS** / **FAIL** / **BLOCKED** / **NOT TESTED** (추정으로 PASS 처리 금지)
검증자: **자동** = Claude Code가 스크립트·빌드로 확인 · **강사님** = 사람이 실제 Windows 앱에서 확인

## Windows 경량화·안정화 확인 (2027-01-01, Codex 자동 시험)

v1.7.0 이후 main `cc36446`과 수정판 `fe15da2`를 같은 PC에서 비교했다. 값은 중앙값(최소–최대)이다. 설치 없이 별도 데스크톱과 임시 Portable 프로필을 썼다. SSH 접속은 매번 새로 띄운 저장소의 시험 서버(127.0.0.1)만 사용했다.

### Windows x64 실행 파일

기준판과 수정판을 교대로 실행했다. 새 WebView2 프로필은 버전별 3회, 재사용 프로필은 준비 실행 각 1회를 제외하고 버전별 5회다. OS 파일 캐시는 초기화하지 않았다. 창 표시는 프로세스 시작부터 TAC 메인 창이 보일 때까지, 입력은 빠른 접속란에 모의 문자를 넣고 확인할 때까지다. 입력 확인 시간에는 시험 도구 연결 시간도 포함된다.

| 항목 | 기존 | 수정 |
| --- | ---: | ---: |
| 새 프로필 창 표시(ms) | 370 (354–378) | 354 (353–399) |
| 새 프로필 입력 확인(ms) | 816 (790–896) | 844 (774–938) |
| 재사용 창 표시(ms) | 76 (75–93) | 76 (75–105) |
| 재사용 입력 확인(ms) | 773 (597–948) | 820 (663–931) |
| 재사용 유휴 CPU(코어 1개 기준 %) | 3.03 (2.33–5.43) | 4.88 (2.72–5.89) |
| 재사용 유휴 메모리(MiB) | 275.86 (271.98–277.12) | 278.06 (276.45–279.47) |
| 실행 파일(바이트) | 18,741,248 | 18,741,248 |
| NSIS 번들(바이트) | 5,625,064 | 5,622,681 |

- 기본 마스코트를 켜고 빈 창에서 입력 확인 후 8초 대기, 20초간 TAC와 하위 WebView2 프로세스의 CPU 시간과 마지막 private bytes 합계를 측정했다. 재사용 시 시스템 전체 CPU 표본은 40 (18–52) → 32 (7–61)%였다. 유휴 CPU와 메모리, 입력 가능 시간의 개선을 확인하지 못했다.
- 실제 루프백 SSH 탭 30개에 분할 2개를 추가하고 강의 모드로 전체 화면에 들어갔다가 나왔다. 연결 절차를 버전별 3회 반복했다. 시스템 CPU 29 (20–62) → 32 (15–51)%에서 32개 접속 상태의 메모리는 1,269.59 (1,259.41–1,274.73) → 928.46 (909.83–1,346.58)MiB였다. 숨은 GPU 렌더러는 최근 4개만 유지한다. 중앙값은 26.9% 줄었지만 최댓값은 높아졌다.
- 첫 연결을 복제해 30개 탭이 모두 연결되기까지 1,487 (1,479–1,631) → 1,977 (1,935–2,322)ms가 걸렸다. 마지막 탭이 화면에 보인 횟수는 0/3 → 3/3이었다. 재실행해 연결 32개를 복원하고 두 분할을 닫은 다음 탭 30개를 닫는 데 1,105 (1,092–1,129) → 1,071 (1,019–1,080)ms가 걸렸다. 저장된 탭과 서버 연결은 모두 0개였다.
- 전체 탭을 닫은 뒤 약 6초 시점에는 1,150.44 (1,101.93–1,190.94) → 1,099.36 (1,082.75–1,197.83)MiB가 남았다. 추가로 각 1회씩 10초 간격으로 30초 더 관찰했다. 연결 32개를 유지한 경우 기준판은 1,262 → 1,010 → 968 → 966MiB, 수정판은 903 → 652 → 614 → 610MiB였다. 재실행 후 모두 닫은 경우 기준판은 1,203 → 1,091 → 1,093 → 1,019MiB, 수정판은 1,225 → 1,107 → 1,107 → 366MiB였다.
- 보조 창에도 닫기 메시지를 보내던 초기 시험은 제외했다. TAC 메인 창에만 닫기를 요청한 시작·SSH 반복 시험 42회는 모두 정상 종료했다.

### Edge 합성 탭

실제 xterm과 모의 Tauri 채널을 썼다. 각 판에서 새 프로필 5회, 매회 1→5→12→20→30개 순으로 생성·분할·출력·전체 닫기를 반복했다. 두 판의 실행 순서를 번갈아 바꿨다. 생성과 닫기는 클릭마다 화면 갱신 세 프레임을 기다린 합계(ms)다. 첫 행에는 첫 터미널 초기화가 들어간다.

| 탭 수 | 생성 전 | 생성 후 | 닫기 전 | 닫기 후 |
| --- | ---: | ---: | ---: | ---: |
| 1 | 1022 (658–1191) | 805 (655–992) | 42 (35–52) | 39 (24–104) |
| 5 | 325 (323–342) | 331 (330–336) | 225 (223–239) | 227 (224–228) |
| 12 | 788 (765–806) | 793 (778–813) | 577 (576–590) | 578 (576–590) |
| 20 | 1323 (1294–1346) | 1366 (1347–1432) | 987 (978–988) | 977 (975–979) |
| 30 | 2006 (1984–2044) | 2068 (2001–2174) | 1489 (1474–1491) | 1478 (1475–1491) |

- 전체 25회에서 분할 생성은 66.7 (66.4–632.3) → 82.5 (66.3–928.5)ms, 분할 닫기는 49.8 (39.1–312.7) → 49.8 (38.1–50.1)ms였다. 탭 수가 많을 때 생성 지연이 늘었다.
- 9,500줄을 4,093바이트 단위로 보낸 뒤 쓰기 완료와 두 프레임까지 174.8 (142–286.1) → 159.5 (143.6–257.2)ms, Ctrl+C 예약부터 모의 채널까지 13.9 (13–16.7) → 13.9 (12.9–16.7)ms였다. 측정 중 시스템 전체 CPU는 88 (78–97) → 85 (72–97)%로 빌드 등 다른 작업의 영향을 받았다.
- 마지막 닫기 뒤 강제 GC를 거친 JS 힙은 17.16 (17.08–17.18) → 8.80 (8.77–8.80)MiB였다. 작업 경로가 바뀌지 않은 제목 40회에 따른 App 추가 렌더는 40 → 0회였다. 탭 20개에서 사이드바 너비 100회 갱신 시 동기 처리 시간은 첫 회 제외 5회 기준 7.4 (5.4–8.0) → 0.7 (0.5–1.2)ms였다.
- 활성·숨은 탭에 각각 104,912,000바이트씩 3회 보냈다. 매회 1,328,000줄의 순번과 한글·이모지를 전부 대조했다. 활성 탭은 9.45 (9.42–9.48) → 9.63 (9.32–10.23)초, 숨은 탭은 9.46 (9.25–10.01) → 9.53 (8.94–9.86)초였고 숨은 탭의 화면 갱신은 두 판 모두 0회였다. 활성 탭에서 30ms 간격으로 예약한 입력 타이머의 회차별 최대 간격은 82 (63–123) → 106 (71–255)ms였다. 같은 스레드의 시험 데이터 생성·전수 대조 시간도 포함하므로 실제 키 입력 지연과 구분한다.
- 100MiB 스트림을 미리 준비하고 전수 대조를 측정 구간에서 뺀 별도 시험 3회에서 타이머 간격의 95백분위는 42.4 (41.8–42.7) → 41.0 (40.3–42.0)ms였다. 두 판 모두 모의 키 이벤트 전달부터 채널 호출까지의 중앙값은 0.2ms였다. 첫 회에 최대 간격 207.8 → 103.8ms가 관측되어 간헐적 지연은 남는다.
- 연속 시험은 8초 휴식과 GC를 사이에 두고 같은 작업을 반복했다. 커서 타이머 수정 직후(`ce8c9e9`) 60분 11초 동안 329회, 분할 포함 4,787개 생성·종료, 3,125,500줄을 확인했다. 10분 구간별 휴식 후 힙 중앙값은 9.45 → 10.02 → 10.04 → 10.09 → 10.09 → 10.15MiB였다. 첫 10분 뒤 DOM 노드 177개·이벤트 리스너 187개로 유지됐고 종료 직후의 일시 증가분은 휴식 뒤 회수됐다. 최종판은 별도 10분 7초 동안 55회, 803개, 522,500줄을 확인했다. 마지막 힙은 10.05MiB, 노드 177개·리스너 189개였다. 전체 프로세스의 장기 누수 여부는 이 표본만으로 단정하지 않는다.

### 회귀 범위

- PASS — 모의 한글 조합·탭 전환·분할 사이 지연 붙여넣기, 복사·우클릭(시험용 클립보드), 탭 순서 변경, 이전 연결의 이벤트와 재접속 취소. 배율 100·125·150·175·200·250%를 화면 크기 3종씩 모의해 중첩 분할, 글꼴 크기, 마지막 한글 칸·커서, 툴바, 강의 모드 전환을 확인했다. 스크롤 중 15,000줄 뒤 추가 출력에도 맨 위 줄을 유지했다.
- PASS — 실제 독립 Portable 창 두 개에서 SSH 1개씩 접속한 뒤 한쪽을 최소화·복귀·종료했다. 최소화 중 3.5초간 마스코트 속성 변경은 0회였다. 다른 창의 연결을 유지한 채 복제하고 종료했다. 서버의 연결 수는 2 → 1 → 2 → 0이었다. Edge에서 동적으로 모션 감소를 켰을 때 3.2초간 마스코트 속성 변경은 29 → 0회였다.
- PASS — 루프백 SSH 1·5·12·20·30개 각 5회. 디버그 빌드에서 순차 접속에 각각 64 (60–93), 146 (145–155), 352 (346–381), 599 (588–627), 905 (875–920)ms가 걸렸다. 한 셸 종료 후 나머지 셸의 한글 응답과 크기 변경, 전부 닫은 뒤 서버 연결 0개, 응답이 없는 연결 취소 후 같은 창 재사용을 확인했다.
- PASS — SFTP 전송 중단·취소와 부분 파일 처리, 긴 경로, 같은 이름, Windows 파일 잠금으로 교체 실패 시 원본 보존 및 실패 표시, 잠금 해제 후 재시도. 별도 `cargo test --locked --lib chaos::roundtrip::gigabyte_sha256 -- --ignored`에서 빈 파일·1,048,577바이트·1GiB를 업로드하고 다시 내려받아 원본·서버·결과 바이트와 원본·결과 SHA-256을 대조했다.
- PASS — npm 시험 123개, Rust 기본 시험 집계 128개 성공·1개 제외. 이 중 외부 서버 26개와 점수 시험 1개는 환경 변수 미설정으로 본문을 건너뛰었다. Clippy 경고 13개. Windows x64 실행 파일과 NSIS 빌드를 확인했다.
- NOT TESTED — 실제 Windows IME·클립보드·물리 모니터 전환, 외부 OpenSSH/VM, 8시간 연속 실행과 설치·업데이트.

## 현재 요약 (2026-12-10)
- **2026-12-25 추가**: v1.4.0에서 바뀐 것은 아래 "v1.4.0 변경 확인" 표에 있다. 실제 SSH 서버 시험은 이제 GitHub Actions에서 자동으로 돈다.
- **2026-12-24 추가**: v1.3.0 빌드를 Windows에서 Portable로 켜서 확인한 것은 아래 "v1.3.0 Windows 확인" 표에 있다. 그 표에 없는 Windows 항목은 여전히 확인하지 않았다.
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

## v1.2.1 변경 확인 (2026-12-23)
환경: Ubuntu 24.04, 실제 OpenSSH 9.6 (loopback), rustc 1.97.0, Node.js 22.24.0. "앱 화면"은 Linux 빌드를 Xvfb에서 실제 마우스·키보드 입력으로 조작한 것이다.
"1.2.0" 열은 같은 시험이나 조작을 v1.2.0에 했을 때의 결과다.

| 항목 | 1.2.0 | 1.2.1 (Linux) | Windows | 근거 |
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
| 서버 파일을 덮어써도 권한·그룹·심볼릭 링크 유지, 올리는 동안에도 비공개 | FAIL (600이 664가 됨) | PASS | NOT TESTED | e2e_20, 단위 시험 |
| 임시 파일 자리에 미리 놓인 파일이나 링크에는 쓰지 않음 | FAIL (링크 대상에 씀) | PASS | NOT TESTED | e2e_20 |
| 권한 변경을 거부하는 서버에서도 덮어쓰기 | PASS (권한은 풀림) | PASS (권한 유지) | NOT TESTED | e2e_22 |
| 올리는 동안 임시 파일을 링크로 바꿔치기해도 다른 파일의 권한이 바뀌지 않음 | — (1.2.0은 권한을 맞추지 않음) | PASS | NOT TESTED | e2e_23 |
| 다른 사용자가 만든 링크는 따라가지 않음 (파일, 폴더) | FAIL (폴더 링크를 따라감) | PASS (흉내 낸 서버) | NOT TESTED | 단위 시험 `other_servers` |
| OpenSSH와 다르게 답하는 서버(LSTAT·FSTAT 없음 등)에서 올리기 | — | PASS (흉내 낸 서버) | NOT TESTED | 단위 시험 `other_servers` |
| 저장된 호스트 키를 읽지 못하면 연결 중단 | FAIL (처음 보는 서버로 표시) | PASS | NOT TESTED | e2e_21 |
| 호스트 키 창 더블클릭이 다음 창을 승인하지 않음 | FAIL | PASS | NOT TESTED | 화면 시험 |
| `cargo audit` 취약점 | 1건 (CVE-2026-119375) | 0건 | — | rusqlite 0.41.1, SQLite 3.54.1 |
| v1.2.0에서 만든 데이터를 그대로 열기 | — | PASS | NOT TESTED | 앱 화면: 세션, 그룹, 호스트 키, 열린 탭 |
| 기존 자동 시험 (단위 5, e2e_01~07) | PASS | PASS | NOT TESTED | 고친 기존 시험 없음 |

Windows에서 직접 확인할 것은 [`TO_VERIFY.md`](TO_VERIFY.md)에 있다. 전부 NOT RUN이다.

## v1.3.0 변경 확인: 2차 보안 점검 (2026-12-24)
환경은 위와 같다(Ubuntu 24.04, OpenSSH 9.6 loopback, rustc 1.97.0, Node.js 22.24.0). "1.2.1" 열은 같은 시험을 v1.2.1에 했을 때의 결과다. 약점의 설명은 [`SECURITY_LESSONS.md`](SECURITY_LESSONS.md)에 있다.

| 항목 | 1.2.1 | 1.3.0 (Linux) | Windows | 근거 |
|---|---|---|---|---|
| ACL이 있는 파일을 덮어써도 ACL·권한·소유자·하드 링크 유지 (`copy-data`가 있는 서버와 없는 서버) | FAIL | PASS | NOT TESTED | e2e_24 |
| 읽기 전용 파일의 ACL, 폴더의 기본 ACL, 셸이 실행할 만한 파일 이름 | FAIL | PASS | NOT TESTED | e2e_29, `ssh::lister_tests` |
| 올리는 동안 바꾼 권한 유지 | FAIL (600으로 바꿔도 644가 됨) | PASS | NOT TESTED | e2e_24 |
| 올리기·이름 바꾸기·새 폴더 중 폴더를 링크로 바꿔치기 | FAIL (링크 너머 파일을 덮어씀) | PASS (12초 동안 계속 바꿔도 안전) | NOT TESTED | e2e_25 |
| 폴더 삭제 중 바꿔치기 | FAIL (링크 너머 300개 모두 삭제) | PASS (300개 모두 남음) | NOT TESTED | e2e_26 |
| 그룹이 쓸 수 있는 폴더에서 평소 작업: 올리는 중 다른 작업, 링크, 실행 중인 프로그램, 취소 뒤 재시도, 폴더 300개 | PASS | PASS | NOT TESTED | e2e_27 |
| 마지막 쓰기 중 파일이 교체되면 알리고 새 내용을 남김 | FAIL (ACL이 사라짐) | PASS | NOT TESTED | e2e_28 |
| 내 링크가 가리키는 길에 놓인 남의 링크, 목록을 볼 수 없는 제출용 폴더 | FAIL (남의 링크를 따라감) | PASS | NOT TESTED | e2e_30 |
| 공유 폴더에서 남의 파일을 덮어쓰지 않음 | — | PASS (흉내 낸 서버) | NOT TESTED | 단위 시험 `other_servers` |
| 비정상적인 목록과 아주 긴 링크에 꺼지지 않음 | FAIL (스택이 넘쳐 꺼짐) | PASS (흉내 낸 서버) | NOT TESTED | 단위 시험 `other_servers` |
| 저장된 키 암호만 삭제 | FAIL (기능 없음) | PASS | PASS (삭제까지. 지운 뒤의 접속은 NOT TESTED) | 화면 시험, 단위 시험, Windows 앱 화면 |
| 지운 비밀이 메모리와 디스크에 남지 않음 | FAIL | PASS (암호문 자리에 넣은 시험 자료) | PASS (앱에서는 진짜 DPAPI 암호문이 `tac.db`에서 사라짐. 메모리는 단위 시험만) | 단위 시험 `store`, `tests`, Windows 앱 화면 |
| 주소 칸의 비밀번호 거절, 예전에 저장된 것 제거 | FAIL | PASS | NOT TESTED | 화면 시험, 앱 화면 |
| 한 줄 붙여넣기가 저절로 실행되지 않음, 숨긴 표시 제거, 브라우저 붙여넣기 | FAIL | PASS | NOT TESTED | 화면 시험, 앱 화면 |
| 확인 창에 보인 파일만 덮어쓰기, 이름 속이기, 바깥에서 끌어다 놓기 | FAIL | PASS | NOT TESTED | 화면 시험, 앱 화면(패널 사이 끌기) |
| 다른 컴퓨터의 키 파일을 가져오지 않고, 열기 전에 물음 | FAIL | PASS | PASS (가져오기. 열기 전에 묻는 창은 앱에서 NOT TESTED) | 단위 시험, 화면 시험, Windows 앱 화면 |
| 내려받는 동안 같은 이름으로 생긴 파일을 덮어쓰지 않음 | — (고치기 전 코드에서 FAIL) | NOT TESTED | PASS (단위 시험) | `other_servers::a_file_that_turns_up_during_a_download_is_left_alone` |
| 워크플로: 커밋 고정, 쓰기 권한 분리 | FAIL | PASS (설정 파일 검사) | — | `tests/workflow.test.mjs`. 태그를 올렸을 때의 publish 작업은 NOT TESTED |
| `cargo audit`, `npm audit` 취약점 | 0건 | 0건 | — | 2026-12-24 |
| Windows 빌드와 단위 시험 (GitHub Actions, `v*` 태그 없이) | — | — | PASS (`cargo test --locked`와 `npm run tauri build`. 서버가 필요한 시험은 건너뜀, 화면은 띄우지 않음) | 2026-12-24 [실행 51491585688](https://github.com/hacknyang-back/terminal-access-center-tac/actions/runs/51491585688) |
| 전체 자동 시험 | — | PASS (화면 52, Rust 69, 건너뛴 것 없음, 1GB 전송 SHA-256 일치 포함) | 화면 52개와 서버가 필요 없는 Rust 40개 PASS. 서버가 필요한 e2e 22개는 NOT TESTED | 2026-12-24 한 번. Linux에서 돌린 것은 내려받기 수정(바로 위)이 들어가기 전의 코드다 |

### v1.3.0 Windows 확인 (2026-12-24, 강사님 PC, 자동)
환경: Windows 11 Pro 10.0.26300, Node.js 26.15.1, rustc 1.100.1. 앱은 GitHub Actions가 만든 `tac.exe`([실행 51495719588](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/51495719588), 커밋 `faebd29`, SHA-256 `1160697205e634defc04a442fa11f91c1061c7f6ab3d145d4da500ee9a7fcf57`)를 새 폴더에 `portable.flag`와 함께 두고 켰다. 화면은 WebView2 원격 디버깅으로 읽고 눌렀다. 실제 마우스·키보드·클립보드와 서버는 쓰지 않았고, 설치 파일은 실행하지 않았다. 세션은 모두 가짜(192.0.2.x)다.

| 항목 | 결과 | 근거 |
|---|---|---|
| `npm ci`, `npm test`, `npm run build` | PASS | 화면 시험 52개. 처음에는 51개였다. git이 워크플로 파일을 CRLF로 풀어 놓아 시험의 정규식이 맞지 않은 것이라, 시험이 줄바꿈을 LF로 바꿔 읽게 고쳤다 |
| Windows 빌드, `cargo test --locked` | PASS | [실행 51495719588](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/51495719588). "ok" 62개 가운데 e2e 22개는 서버가 없어 건너뛴 것이다 |
| 새로 고침 없이 세션 목록과 터미널이 보이고 화면 오류가 없음 | PASS | 화면 캡처, 콘솔 오류 0건. 터미널은 아무도 듣지 않는 내 PC의 포트에 연결해 거절 안내가 나오는 것까지 보았다 |
| 창이 TAC가 아닌 주소로 가지 않음 | PASS | 페이지에서 `location.href`를 바꿔도 그대로. 탐색기에서 실제로 끌어다 놓는 것은 NOT TESTED |
| 자료가 exe 옆 `data\`에 생김 | PASS | `tac.db`와 WebView2 폴더가 모두 `data` 안. exe 옆에 다른 파일이 생기지 않음. 설치된 TAC의 자료를 건드리지 않으려고 `%APPDATA%`는 열어 보지 않았다 |
| v1.2.1의 Portable 폴더에서 exe만 바꿔 열기 | PASS | 세션 3개, 그룹 3개, 화면 설정, 저장된 비밀번호(DPAPI로 풀어 같은 값)가 그대로. 호스트 키, 열려 있던 탭, 저장된 비밀번호로 하는 접속은 NOT TESTED |
| `IdentityFile \\localhost\c$\id`가 든 config 미리보기와 가져오기 | PASS | 키 경로 없이 나오고 참고 칸에 이유가 있음. 칸이 좁아 이유의 앞부분만 보이고 나머지는 마우스를 올리면 나온다. 저장된 세션에도 키 경로가 없음 |
| 저장된 키 암호만 삭제 | PASS | 우클릭 메뉴로 지운 뒤, 그리고 다시 켠 뒤에도 세션과 나머지가 그대로. 세션 편집에도 항목이 있음 |
| 새로 저장한 비밀번호와 키 암호가 평문으로 남지 않음 | PASS | `data` 폴더의 파일 191개에서 찾지 못함(UTF-8, UTF-16) |
| 창을 닫으면 끝남 | PASS | 4번 모두 `tac.exe`와 그 WebView2 프로세스가 남지 않음 |

자동 테스트 실행: `npm test`, 그리고 `cd src-tauri && TAC_E2E=1 cargo test e2e -- --nocapture --test-threads=1` (환경 변수는 `src/e2e.rs` 상단 참고)

## v1.7.0 변경 확인 (2026-12-28): 도구 줄의 액세스, 작업 표시줄의 아이콘

Windows는 GitHub의 일회용 Windows Server 2025다. Windows 11 PC에서 본 것은 아직 없다.

| 확인한 것 | 결과 | 어떻게 |
|---|---|---|
| 화면 시험 112개(이전 98개 + 새 14개) | PASS | `npm test`. 냥이 13개, 정보 창 1개가 새것 |
| 냥이의 안전장치 18개를 하나씩 빼면 시험이 알아챔 | PASS (18/18) | `tests/safeguards.py --only 냥이` |
| 진짜 `tac.exe` 창: 냥이 위를 눌러도 빠른 연결 칸이 눌림, 글을 적으면 비킴, 도구 줄의 높이 그대로 | PASS (Windows) | `tests/cat-window.mjs`. 세 테마를 찍어 정해 둔 모습과 눈으로 견줌 |
| 새로 설치, v1.6.0에서 올리기, v1.4.0에서 올리기, 지우기, 화면의 단추를 눌러 설치하고 올리기 | PASS (Windows) | `tests/install.mjs`. 세션과 저장된 비밀번호가 남고, 더해진 파일은 `tac-2.ico`뿐(v1.4.0에서는 라이선스 글 셋도) |
| 우리 것이 아닌 바로 가기와, 고정한 바로 가기에 직접 고른 그림은 그대로, 이름과 인자와 AppUserModelID도 그대로 | PASS (Windows) | 같은 시험 |
| 고정한 작업 표시줄: v1.4.0에서 올리면 탐색기를 다시 켜지 않아도 새 그림 | 첫 고침 FAIL (8대 중 5대), 두 번째 PASS (조용한 설치 `/S`로 11대 중 11대) | `tests/taskbar.ps1`이 화면을 찍어 셈. [D57](DECISIONS.md) |
| 설치 화면에서 "제거하지 않기"를 고르고 올리면 고정이 남고 새 그림 | PASS (3대 중 3대) | 발행한 v1.7.0 설치 파일로 단추를 눌러 올리고 화면을 찍음 |
| 설치 화면의 기본 선택("설치하기 전에 제거하기")으로 올리면 고정이 남는가 | 남지 않음 (2대 모두 풀림). 전부터 그랬음 | 단추를 눌러 올리고 화면을 찍음. 안내를 적음 |
| 냥이를 켠 것과 끈 것의 CPU, 메모리, 큰 출력 | PASS (Windows, 한계 안). 평소 CPU +0.16%포인트, 메모리 +6~7MB, 시작과 100MB 출력은 차이를 못 봄. [표](../CHANGELOG.md) | `tests/measure/measure.mjs --screen` |
| 옛 아이콘이 남아 있던 실제 PC에서 올리기 | NOT RUN | [TO_VERIFY](TO_VERIFY.md) 0번 |
| 배율 100~150%, 모니터 둘, 배터리, 하루 쓰기 | NOT RUN | [TO_VERIFY](TO_VERIFY.md) 0번 |
| `tac.exe`만 바꿔 쓸 때의 아이콘, v1.7.0에서 v1.6.0으로 되돌리기 | NOT RUN | 코드로만 읽음. D57의 "남은 것" |

## v1.6.0 변경 확인 (2026-12-28): 정보 창, 화이트 테마, 강의 모드

Windows 열의 "화면의 글과 색", "전체 화면"은 **NOT TESTED**다. 아래는 모두 Linux(GitHub Actions와 이 PC의 브라우저)에서 확인한 것이다.

| 확인한 것 | 결과 | 어떻게 |
|---|---|---|
| 화면 시험 98개(이전 69개 + 새 29개) | PASS | `npm test`. 정보 창 10개, 테마 9개, 강의 모드 10개가 새것 |
| 정보 창의 단축키 목록이 키 처리 코드와 같음 | PASS | 목록에서 하나를 틀리게 바꾸면 시험이 실패함을 확인 |
| 정보 창의 "36개", 버전, 주소, "밖으로 보내는 것 없음"이 기록과 설정에 맞음 | PASS | `tests/info.test.mjs`가 SECURITY_LESSONS, package.json, Cargo.toml, CSP와 맞대 봄 |
| 화이트의 터미널 16색과 창 글자의 밝기 비 4.5 이상 | PASS | `tests/theme.test.mjs`가 계산. 처음 정한 색 넷이 4.5에 못 미쳐 어둡게 고침 |
| 세 테마로 화면 54장을 찍어 눈으로 봄 | PASS (Linux 브라우저) | 위험 단추의 흰 글자가 블랙과 Dracula에서 흐린 것을 찾아 고침(D54). 블랙과 Dracula에서 ANSI 검정이 검정 바탕에 안 보이는 것은 터미널의 원래 모습이라 그대로 둠 |
| 강의 모드: 도구 줄, 세션 목록, 탭, 상태 줄이 사라지고 켜고 끄면 원래대로 | PASS | `tests/lecture.test.mjs` |
| 강의 모드: 켠 채 끄고 다시 켜면 보통 모드, 디스크에는 원래 글자 크기 | PASS | 같은 시험. 큰 글자(24)가 설정 파일에 한 번도 안 쓰임 |
| 강의 모드: 접속이 끊기지 않고, 바뀐 창 크기가 서버에 감 | PASS | 시험과 진짜 브라우저(153×28 → 190×32 → 153×28이 `ssh_resize`로 감) |
| 강의 모드: 연결이 끊기면 표시, 호스트 키 경고는 그대로 | PASS | 시험과 브라우저 |
| 강의 모드에서 Esc로 꺼지지 않음 | PASS | 시험 |
| Windows에서 전체 화면, 원래 크기로 돌아옴, 모니터 둘 | NOT TESTED | [TO_VERIFY](TO_VERIFY.md) 0번 |
| Windows 실제 창(WebView2)에서의 색, 화이트를 오래 써서 눈이 덜 아픈지 | NOT TESTED | [TO_VERIFY](TO_VERIFY.md) 0번 |
| GitHub 액션 여섯 개를 Node.js 24용으로 올린 뒤 모든 워크플로 | 아래 "액션" 참고 | |

## v1.5.0 변경 확인 (2026-12-28): "완료"는 확인된 파일에만

숫자는 [채점표](SCORECARD.md)에, 규칙은 [RULES](RULES.md)에 있다. 모두 GitHub Actions에서 돌렸다.

| 확인한 것 | 결과 | 어떻게 |
|---|---|---|
| 정답지 채점, 씨앗 셋, 두 버전에 같은 자료 (진짜 OpenSSH) | PASS | Linux와 Windows에서 "완료"인데 틀린 것 0, 원래 파일이 상한 것 0. v1.4.2는 둘 다 있었음. [실행 52163978640](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/52163978640) |
| 겹친 장애로 깨 보기, 40분씩 | PASS | Linux 24,889개, Windows 12,463개의 이야기에서 어긴 규칙 0. 그 앞의 긴 판들이 찾은 셋은 고쳤음(SECURITY_LESSONS 36번). [실행 52163973072](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/52163973072) |
| 안전장치 35개를 하나씩 빼기 | PASS | 35개 모두 시험이 알아챔. [실행 52164907177](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/52164907177) |
| 새로 설치, v1.4.2에서 올리기, 지우기 (일회용 Windows) | PASS | 세션, 저장된 비밀번호, 호스트 키가 남고 그것으로 접속됨. 비밀번호가 파일에 그대로 없음. 설치된 파일 목록이 v1.4.2와 같음. 지워도 자료는 남음. [실행 52163984461](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/52163984461) |
| 전체 자동 시험 (Linux) | PASS | 화면 69개, Rust 131개, 그 밖에 진짜 서버로 e2e 34개. 건너뛴 것 없음 |
| Windows의 Rust 시험과 빌드 | PASS | Rust 125개와 설치 파일 빌드. Linux에만 있는 것은 빼고 센 수. [실행 52165914254](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/52165914254) |
| UTF-8이 아닌 이름, 접근 제어 목록이 있는 파일을 Windows의 TAC로 옮기기 | NOT RUN | GitHub의 WSL 1이 담지 못한다. Linux에서는 PASS |
| Windows 채점이 한 번 멈춤(12-27, 실행 52130070337) | 까닭 모름 | 내려받기 하나가 끝난 뒤 27분 동안 아무 말이 없어 손으로 멈췄다. 그 뒤 같은 조건과 다른 씨앗으로 20대에서 되풀이했지만 다시 나오지 않았다. 제품인지 시험 환경(WSL 1)인지 가리지 못했다. 이제 7분 넘게 멈추면 어느 단계인지 스스로 말하고 끝난다 |
| 네트워크 드라이브, 가상 머신의 공유 폴더, 느린 USB로 내려받기 | NOT RUN | 그런 드라이브가 없다. [TO_VERIFY](TO_VERIFY.md) 0번 |
| macOS와 Windows가 서버일 때 | NOT RUN | 이름의 대소문자를 가리지 않는 디스크(FAT)를 붙인 Linux 서버와 흉내 낸 서버로만 PASS |
| PC의 전원이 나가는 것 | NOT RUN | 해 볼 방법이 없다. 디스크에 쓰인 뒤에 이름을 주는 순서만 코드로 확인 |
| 사람의 눈으로 새 문구 보기 | NOT TESTED | [TO_VERIFY](TO_VERIFY.md) 0번 |

## v1.4.2 변경 확인 (2026-12-26): 저장 실패, 이름이 같아지는 파일, "/" 링크

| 확인한 것 | 결과 | 어떻게 |
|---|---|---|
| 비밀번호를 저장하지 못하면 알림 (데이터베이스 오류, 그사이 삭제된 세션) | PASS | `a_password_that_was_not_stored_is_told`, 화면 시험 2개. 고치기 전에는 실패 |
| 대소문자만 다른 파일이 서로 덮어쓰지 않고, 받지 않은 것을 알림 | PASS | Windows: `a_download_does_not_replace_its_own_files`, `folders_that_become_one_are_told`. 고치기 전에는 실패 |
| `/`로 가는 링크에 올리면 홈이 아니라 `/`로 감 | PASS | `a_link_to_the_top_leads_there_and_not_home`. 고치기 전에는 홈으로 감 |
| 서버 폴더가 열리기 전의 올리기를 거절 | PASS | 화면 시험. 고치기 전에는 홈으로 감 |
| 위의 세 가지를 실제 OpenSSH로 | PASS | GitHub Actions: `e2e_34_same_names_and_a_link_to_the_top` |
| 전체 자동 시험 (Linux) | PASS | 화면 67개, Rust 109개. 그중 e2e 34개는 실제 서버로, 건너뛴 것 없음. [실행 51958526392](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/51958526392) |
| Windows의 Rust 시험과 빌드 | PASS | Rust 101개(서버가 필요한 것은 NOT TESTED), 설치 파일과 단일 실행 파일. [실행 51958531522](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/51958531522) |
| Windows에서 앱 창을 켜서 보기, 설치해서 업데이트 | NOT TESTED | [TO_VERIFY](TO_VERIFY.md) 0번 |

## v1.4.1 변경 확인 (2026-12-26): 마스코트 교체

| 확인한 것 | 결과 | 어떻게 |
|---|---|---|
| 화면 시험, Rust 시험, 실제 SSH 서버 시험 (Linux) | PASS | GitHub Actions: 화면 64개, Rust 102개, 서버 시험 33개 |
| Windows의 Rust 시험과 빌드 | PASS | GitHub Actions: 94개, 설치 파일과 단일 실행 파일 |
| 창의 제목 줄 아이콘, 빠른 시작, 설정의 정보 | PASS | 빌드한 `tac.exe`를 별도 폴더에서 Portable로 켜서 창을 찍음 |
| 실행 파일의 아이콘 | PASS | 실행 파일에 든 아이콘 6개가 `icon.ico`와 바이트까지 같음 |
| 설치해서 업데이트, 작업 표시줄·시작 메뉴에서 눈으로 보기 | NOT TESTED | 이 PC에는 설치하지 않았다: [TO_VERIFY](TO_VERIFY.md) |

## v1.4.0 변경 확인 (2026-12-25)
"흉내 낸 서버"는 시험 코드 안에서 도는 작은 SFTP·SSH 서버다. 일부러 답을 늦추거나 연결을 끊을 수 있어서 진짜 서버로는 만들기 어려운 순간을 시험한다. 이 PC(Windows 11)에서 돌렸다. "실제 OpenSSH"는 GitHub Actions의 일회용 Ubuntu 24.04다(`tests/sshd.sh`). 약점의 설명은 [`SECURITY_LESSONS.md`](SECURITY_LESSONS.md) 18~23번에 있다.

| 항목 | 흉내 낸 서버 (Windows) | 실제 OpenSSH (Linux) | Windows 앱에서 사람이 | 근거 |
|---|---|---|---|---|
| 올리는 중 어느 순간에 답이 없거나 끊겨도 옛 내용이나 새 내용이 온전히 남음 | PASS (서버 종류 6가지) | NOT TESTED | NOT TESTED | `no_answer_at_any_moment_never_loses_both_files`, `a_refused_step_leaves_the_old_file` |
| 파일을 닫을 때에야 디스크가 찼다고 말하는 서버에서 옛 파일을 잃지 않음 | PASS | NOT TESTED | NOT TESTED | `a_full_disk_that_shows_late_does_not_cost_the_old_file` |
| 끝나는 순간에 건 ACL과 권한이 사라지지 않음 | PASS (하드 링크가 되는 서버). 안 되는 서버의 틈은 시험에 적어 둠 | NOT TESTED | NOT TESTED | `a_list_or_mode_that_comes_at_the_last_moment_is_not_lost` |
| ACL을 알 수 없으면 묻고, 고른 대로 함 | PASS | NOT TESTED | NOT TESTED | `the_user_decides_about_a_list_that_may_be_there` |
| `ls`와 `df`에게 묻는 명령, 오래된 `df` | NOT TESTED (Linux에서만 도는 시험) | PASS | — | `ssh::lister_tests` |
| 올리는 사이에 바뀐 권한이나 ACL을 놓쳤을 때 아무 말 없이 넘어가지 않음 | PASS (서버 종류 6가지, 메시지마다 늦추고 끊음) | NOT TESTED | NOT TESTED | `no_answer_at_any_moment_never_hides_that_rights_were_lost` |
| 막을 수 없는 폴더에서는 먼저 묻고, "아니요"면 아무것도 바뀌지 않음 | PASS | NOT TESTED | NOT TESTED | `the_user_decides_about_folders_that_others_can_exchange`, `no_means_that_nothing_is_deleted` |
| 묻는 동안 바꿔치기된 폴더를 건드리지 않음 | PASS | NOT TESTED | NOT TESTED | `a_folder_exchanged_while_the_question_is_open_is_left_alone` |
| 내려받은 파일에 인터넷 표시 | PASS (표시가 붙는 것까지) | — | NOT TESTED (SmartScreen, Office의 제한된 보기) | `a_file_that_turns_up_during_a_download_is_left_alone` |
| 끝없는 출력, 1바이트씩 오는 출력이 화면을 기다림 | PASS | PASS | NOT TESTED (작업 관리자로 본 메모리) | `flow_tests`, e2e_32 |
| 창을 내려 두고 32MB 넘게 출력할 때 서버가 연결을 끊지 않음 | NOT TESTED | NOT TESTED | NOT TESTED | TO_VERIFY 0번 |
| EUC-KR 서버: 출력, 입력, 파일 이름, 쪼개져 온 글자 | PASS | PASS | NOT TESTED (한글 입력기) | `charset`, `korean_on_a_server_with_euc_kr`, `file_names_of_a_server_with_euc_kr`, e2e_31 |
| EUC-KR에 없는 글자를 붙여넣기 전에 보여 줌 | PASS (화면 시험) | — | NOT TESTED | `tests/terminal.test.mjs` |
| PuTTY 세션 가져오기 | PASS (시험용 레지스트리 키) | — | NOT TESTED (실제 PuTTY) | `import::putty_sessions_from_a_registry` |
| 암호가 걸린 `.ppk` 키로 접속 | PASS (키 읽기) | PASS | NOT TESTED | `keys_of_putty_are_opened_and_ask_for_their_passphrase`, e2e_33 |
| v1.3.0의 자료를 그대로 열기 | PASS (DB 단위 시험) | — | NOT TESTED (자동으로 켜 본 것은 아래 표) | `a_database_without_encodings_goes_on_working_in_both_versions` |
| 전체 자동 시험 | PASS (화면 64, Rust 69. 서버가 필요한 25개는 NOT TESTED) | PASS (화면 64, Rust 102. 그중 e2e 33개는 실제 서버로, 건너뛴 것 없음) [실행 51678922000](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/51678922000) | — | 2026-12-25 |

### v1.4.0 Windows 확인 (2026-12-25, 자동)
환경: Windows 11 Home 10.0.26300. 앱은 GitHub Actions가 만든 `tac.exe`([실행 51678200773](https://github.com/hacknyang-back/Terminal-Access-Center-TAC/actions/runs/51678200773), 커밋 `3497790`, SHA-256 `6254d977d3a10d13872059cd688fc884bdf5abaa85b3c249291d536ac271e096`)를 새 폴더에 `portable.flag`와 함께 두고 켰다. 그 뒤에 바뀐 것은 시험 코드와 문서뿐이다. 화면은 WebView2 원격 디버깅으로 읽고 눌렀다. 서버는 같은 PC 안에서만 듣는 시험용 SSH 서버이고, 파일 전송은 Git for Windows에 든 OpenSSH의 `sftp-server`가 맡았다. 실제 마우스·키보드·한글 입력기와 진짜 서버는 쓰지 않았고, 설치 파일은 실행하지 않았다.

| 항목 | 결과 | 근거 |
|---|---|---|
| v1.3.0으로 만든 폴더에서 exe만 바꿔 열기 | PASS | 세션 2개, 그룹, 열려 있던 탭이 그대로. 저장된 비밀번호와 호스트 키로 묻지 않고 접속됨 |
| 서버의 호스트 키가 바뀌면 막음 | PASS | v1.3.0이 저장한 키와 다르다는 경고 창이 뜨고, 누르기 전에는 접속하지 않음(하루 중 먼저 만든 빌드, 커밋 `229a735`에서) |
| 우클릭 메뉴로 EUC-KR로 바꾸기 | PASS | "가"가 `ea b0 80` 대신 `b0 a1`로 나가고, 서버의 EUC-KR 한글이 바로 보임. 앱을 다시 켜도 EUC-KR |
| EUC-KR에 없는 글자 붙여넣기 | PASS | 고양이 이모지가 `_`로 바뀐다고 묻고 "취소"가 먼저 선택됨. 붙여넣으면 창에서 본 그대로 감. 모양이 같은 한자 두 개(金)는 다른 글자로 남음 |
| 끝없는 출력 56초(2.2GB) | PASS | WebView2까지 더한 메모리가 390~504MB 사이에서 오르내림. 같은 방법으로 v1.3.0은 몇 초 만에 393MB에서 1,655MB로 늘어 시험을 중단했다. Ctrl+C는 1.5초 안에 들음 |
| 창을 최소화하고 끝없는 출력 20초 | PASS | 메모리 443~503MB. 되돌린 뒤 계속 쓸 수 있음 |
| 내려받은 파일의 인터넷 표시 | PASS | 파일과 폴더 안의 `.exe` 모두 `Zone.Identifier`에 `ZoneId=3`. SmartScreen과 Office의 반응은 NOT TESTED |
| 올리기(덮어쓰기), 서버 폴더 삭제 | PASS | 서버에 새 내용만 있고 임시 파일이 남지 않음 |
| 저장한 비밀번호가 평문으로 남지 않음 | PASS | `data` 폴더의 파일 228개에서 찾지 못함(UTF-8, UTF-16) |
| 창을 닫으면 끝남 | PASS | 1초 안팎. `tac.exe`와 그 WebView2 프로세스가 남지 않음. 화면 오류 0건 |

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
| T13 | 여러 줄 붙여넣기 확인, 제어문자 경고 | 자동+강사님 | PASS | NOT TESTED | 2026-12-24 앱 화면: 여러 줄과 ESC가 든 글에서 확인 창, 취소와 붙여넣기 |
| T14 | 연결 끊김 감지 후 Enter 재접속 | 자동 | PASS | NOT TESTED | e2e_05: sshd KILL 즉시 감지, 정지(SIGSTOP)는 keepalive로 59초에 감지. 앱 화면에서 Enter 재접속 확인. 실제 네트워크 단절(랜선·VM 일시정지)은 미확인 |
| T15 | 특정 탭 장애 시 다른 탭 정상 | 자동 | PASS | NOT TESTED | e2e_05: 1개 정지·1개 종료 상태에서 나머지 10개 1초 내 응답 |
| T16 | SFTP 업로드 | 자동 | PASS | NOT TESTED | e2e_07 (코어). 화면에서는 다운로드만 확인 |
| T17 | SFTP 다운로드 | 자동 | PASS | NOT TESTED | e2e_07, 앱 화면에서 더블클릭 다운로드 후 원본과 일치 (`screenshots/linux-sftp.png`) |
| T18 | 1GB 전송 + SHA-256 비교 | 자동 | PASS | NOT TESTED | e2e_07: 1024MB 업로드·다운로드 모두 SHA-256 일치 |
| T19 | 파일 전송 중 터미널 사용 | 자동 | PASS | NOT TESTED | e2e_07: 1GB 업로드 중 명령 왕복 최악 10ms |
| T20 | 파일 충돌, 권한 오류 처리 | 자동 | PASS | NOT TESTED | e2e_07: 건너뛰기/덮어쓰기, `/root` 업로드 시 PERMISSION_DENIED. 충돌 대화상자 화면은 미확인 |
| T21 | 전송 취소, 재시도 | 자동 | PASS | NOT TESTED | e2e_07: 취소 후 반쪽 파일 없음, 재시도 성공. 화면 버튼은 미확인 |
| T22 | Xshell 세션 가져오기 | 자동+강사님 | NOT TESTED | NOT TESTED | 파서 단위 테스트만 통과(직접 만든 UTF-16 샘플). **실제 Xshell이 만든 .xsh 파일로는 한 번도 확인하지 않음** |
| T23 | OpenSSH config 가져오기 | 자동 | NOT TESTED | PASS | 2026-12-24 v1.3.0 앱 화면: 직접 만든 config를 미리보고 세션 2개를 가져옴 |
| T24 | 인증정보 평문 저장 여부 | 자동 | BLOCKED | PASS | DPAPI는 Windows 전용. Linux 빌드는 저장 자체를 거부함. 2026-12-24 v1.3.0: 저장 뒤 `data` 폴더 전체에 평문 없음 |
| T25 | 종료 후 재실행 (작업 공간 복원) | 자동+강사님 | PASS | NOT TESTED | 앱 화면: 재실행 시 분할 배치까지 복원, 비밀번호가 필요한 탭은 Enter 대기 |
| T26 | DPI 100/125/150%, 창 크기 변경 | 강사님 | NOT TESTED | NOT TESTED | |
| T27 | 8시간 사용, 메모리 | 강사님 | NOT TESTED | NOT TESTED | |
| T28 | Windows 설치·제거 | 강사님 | — | NOT TESTED | |
| T29 | Portable 실행, 다른 PC에서 인증정보 복호화 불가 | 강사님 | — | NOT TESTED | Portable 실행은 2026-12-24 확인(위 표). 다른 PC에서 풀리지 않는 것은 아직 |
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
- `.ppk` 키의 설명 글이 EUC-KR로 적혀 있으면(오래된 PuTTYgen) 읽을 수 없는 키라고 나온다. PuTTYgen으로 열어 설명을 영문으로 바꿔 저장하면 된다.
- 폴더 삭제는 도중에 취소할 수 없고, 끝없이 깊은 폴더를 보여 주는 악의적인 서버에서는 끝나지 않을 수 있다. 탭을 닫으면 멈춘다.
- 누구로 접속했는지 알려 주지 않는 서버에서는 빈 파일(`.tac.….tacpart`)을 하나 만들어 소유자를 보고 바로 지운다. 서버가 삭제를 거절하면 그 파일이 남는다.
- 소유자도, 파일 크기를 바꾸는 요청도 모르는 드문 서버에서는 맨 위 폴더(`/`)에 바로 있는 파일을 더 짧은 파일로 덮어쓰지 못할 수 있다. 지우고 다시 올리면 된다.
- 로그인 도중 답을 멈춘 서버를 끊는 전체 시간 제한은 없다(첫 응답을 기다리는 20초는 있다). 탭을 닫으면 끝난다.
- 아주 오래된 마우스 신호 방식을 쓰는 프로그램에서는 95번째 칸보다 오른쪽의 클릭이 전달되지 않는다. vim, tmux, htop 같은 요즘 프로그램이 쓰는 방식(SGR)은 해당하지 않는다.
