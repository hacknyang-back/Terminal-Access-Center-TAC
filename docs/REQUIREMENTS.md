# HackNyang TAC — 요구사항

표기: **MUST** = v1.0 필수 · **LATER** = v1.0 이후 (사용자 승인 없이 착수 금지)

## 1. SSH 터미널 (가장 중요)
| 항목 | 구분 |
|---|---|
| SSH-2 연결, IPv4·호스트명 접속 | MUST |
| 비밀번호 인증 | MUST |
| Private Key 인증 (OpenSSH/PEM, 암호화된 키 포함) | MUST |
| PTY 할당, 창 크기 변경 반영 (xterm-256color) | MUST |
| ANSI/UTF-8/한글 출력, 스크롤백, 터미널 내 검색 | MUST |
| EUC-KR(CP949) 서버: 출력, 입력, SFTP 파일 이름 | v1.4.0 (승인 2026-12-25) |
| 마우스 선택, 클립보드 복사·붙여넣기 | MUST |
| 글꼴·글자 크기 변경 (Ctrl+마우스 휠) | MUST |
| 연결 종료 감지, Keepalive, 끊긴 탭에서 Enter로 재접속 | MUST |
| vim, nano, top, htop, less, man, sudo, tmux, Ctrl+C/D/Z, Tab, 방향키·F키 정상 동작 | MUST |
| IPv6 | LATER |
| Keyboard-interactive 인증 | LATER |
| 시리얼(COM) 연결 | 하지 않음 (2026-12-26, D46) |

## 2. 세션 관리
| 항목 | 구분 |
|---|---|
| 세션 생성·수정·삭제, 세션 복제 | MUST |
| 그룹 생성·이동 | MUST |
| 이름·IP·그룹 즉시 검색 | MUST |
| 더블클릭 접속, 우클릭 메뉴 | MUST |
| Quick Connect (`user@host:port`) | MUST |
| 즐겨찾기 | LATER |
| 최근 접속 목록 | LATER |
| 세션 내보내기 | LATER |

세션 필드: 이름, 호스트, 포트, 사용자, 인증 방식, 저장된 인증정보 참조, 키 경로, 그룹, 설명(선택)

## 3. 멀티탭 작업 공간
| 항목 | 구분 |
|---|---|
| 여러 SSH 세션 동시 실행 (10개 이상) | MUST |
| 탭 생성·닫기·순서 변경·이름 변경 | MUST |
| 탭 복제 (Ctrl+Shift+D, 탭 우클릭) — 접속 정보로 **새 연결** 생성, 화면/프로세스 복제 아님 | MUST |
| 좌우·상하 분할, 패널 크기 조절 | MUST |
| 연결 상태 표시, 끊긴 탭 유지 | MUST |
| 세션 독립성: 한 세션이 멈추거나 끊겨도 다른 세션·UI 영향 없음 | MUST |
| 마지막 작업 공간 복원 | MUST |
| 터미널 전체 화면 | LATER |

## 4. 터미널 조작 디테일 (설정으로 켜고 끔)
| 항목 | 구분 |
|---|---|
| 선택 즉시 복사, 우클릭 붙여넣기 (PuTTY 방식) | MUST |
| 여러 줄 붙여넣기 확인, 제어문자 포함 붙여넣기 경고 | MUST |
| Ctrl+Shift+C/V, Ctrl+Shift+F(검색), Ctrl+Tab(탭 이동) | MUST |
| Ctrl+C는 항상 원격 인터럽트 | MUST |
| 원격 출력(OSC 52)으로 클립보드 자동 변경 금지 | MUST |

## 5. SFTP
| 항목 | 구분 |
|---|---|
| 현재 SSH 탭에서 버튼 한 번으로 열기 (독립 작업 탭) | MUST |
| 시작 경로: OSC 7로 받은 현재 디렉터리, 없으면 홈. 터미널에 명령 주입 금지 | MUST |
| 좌(로컬)·우(원격) 패널, 폴더 이동, 숨김 파일 표시 | MUST |
| 업로드·다운로드 (파일·디렉터리), 드래그 앤 드롭, 다중 선택 | MUST |
| 새 폴더, 이름 변경, 삭제(확인) | MUST |
| 크기·수정 시간 표시, 진행률·속도, 취소, 재시도 | MUST |
| 충돌 처리(덮어쓰기/건너뛰기), 권한 오류 표시 | MUST |
| 전송 중에도 터미널 정상 사용 | MUST |
| 1GB 이상 전송 + SHA-256 일치 | MUST |

## 6. 가져오기
| 항목 | 구분 |
|---|---|
| Xshell `.xsh` (이름, 호스트, 포트, 사용자, 폴더→그룹). 암호화된 비밀번호는 가져오지 않고 재입력 안내 | MUST |
| OpenSSH config (Host, HostName, User, Port, IdentityFile). ProxyJump/ProxyCommand/Include/Match는 "미지원"으로 명시 | MUST |
| PuTTY 세션(레지스트리, 읽기만) | v1.4.0 (승인 2026-12-25) |
| 가져오기 전 미리보기, 중복 처리 선택 | MUST |

## 7. 보안
| 항목 | 구분 |
|---|---|
| DPAPI(CurrentUser) 인증정보 보호, 저장 여부 사용자 선택 | MUST |
| 평문 저장·로그 출력 금지, 프런트엔드에 비밀값 전달 금지 | MUST |
| 호스트 키 최초 확인, 변경 시 차단·경고 | MUST |
| Tauri capability 최소 권한, CSP, 외부 콘텐츠 금지 | MUST |
| SFTP 경로 탈출 방지, Windows 예약 파일명 처리, 취소 시 부분 파일 정리 | MUST |

## 8. 배포
| 항목 | 구분 |
|---|---|
| NSIS Setup.exe | MUST |
| Portable (exe 옆 `portable.flag` 있으면 데이터를 exe 폴더에 저장). 다른 PC/계정에서는 DPAPI 특성상 저장 비밀번호 복호화 불가 → 재입력 안내 | MUST |
| 코드 서명 없으면 "미서명, SmartScreen 경고 가능"을 명시 | MUST |
| 업그레이드 검증 | LATER |

## 9. 성능 목표 (Phase 00에서 실측 후 조정)
| 항목 | 목표 |
|---|---|
| Cold start / Warm start | 2초 / 1초 이내 |
| Idle 메모리 (WebView2 프로세스 포함) | 150MB 이하 |
| 동시 세션 | 10개 이상 |
| 대량 출력 (`yes`, 로그 tail) 시 UI 응답 | 끊김 없음 (WebGL 렌더러 측정) |
| 1GB SFTP 전송 | Xshell/Xftp와 비교 기록 |

## 10. 화면/DPI
| 항목 | 구분 |
|---|---|
| 1920×1080, 2560×1440, DPI 100/125/150% | MUST |
| 3840×2160, DPI 200%, 다중 모니터 | LATER |
| 테마 2종: 블랙(기본, 검은 배경 흰 글씨) / Dracula. 밝은 테마 없음 (0.1.0 피드백) | MUST |
| 도구 줄에서 돌아다니는 액세스. 처음부터 켜져 있고 설정에서 끈다. 누르는 것과 적는 것을 막지 않고, 창이 앞에 없으면 멈춘다 (울타리: [DECISIONS](DECISIONS.md) D56) | v1.7.0 (승인 2026-12-28) |
