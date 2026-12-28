# HackNyang TAC — Claude Code 핵심 규칙

TAC(Terminal Access Center)는 **Windows 11 x64용 독립 실행형 SSH/SFTP 데스크톱 클라이언트**다.
목표: Xshell·Xftp를 지우고 TAC만 써도 매일 업무에 불편이 없는 것. 기능 수가 아니라 매일 쓰는 10개 기능의 완성도로 평가한다.

상세 요구사항은 `docs/REQUIREMENTS.md`, 테스트 현황은 `docs/TEST_MATRIX.md`, 기술 결정은 `docs/DECISIONS.md`를 본다.
이 파일은 짧게 유지한다. 매 세션 이 파일과 현재 Phase 항목만 읽고 작업한다.

## 5대 원칙 (모든 결정에 우선)
1. Lightweight 2. Fast 3. Reliable 4. Secure 5. Familiar (Xshell/PuTTY 사용자가 설명 없이 쓸 수 있어야 함)

## 기술 스택 (Phase 00 측정으로 확정)
Tauri 2 · Rust · Tokio · russh · React + TypeScript · xterm.js(+WebGL 애드온) · SQLite · Windows DPAPI · NSIS
- SFTP: russh-sftp 우선. 1GB 전송이 불안정하면 `ssh2`(libssh2) crate로 교체하고 DECISIONS.md에 기록.

## 절대 금지
- 웹 관리 플랫폼, 별도 Controller 서버, FastAPI/HTTP 백엔드, Docker
- 회원가입·제품 로그인·라이선스 서버·클라우드 계정·텔레메트리
- 모니터링 대시보드, 통계 카드, 그래프, AI 명령 생성, 자동화 워크플로, 플러그인 시스템
- RDP·VNC·X11·Telnet, 다른 HackNyang 제품과의 강제 연동
- 로컬 리스닝 포트, 원격 출력이 로컬 명령 실행으로 이어지는 경로
- 과도한 애니메이션·네온·그라데이션·카드형 장식 (도구 줄의 액세스는 예외: DECISIONS D56)
- Mock 데이터로 완료 주장, 동작하지 않는 버튼/메뉴
- **테스트하지 않은 항목을 PASS로 기록** (반드시 PASS / FAIL / BLOCKED / NOT TESTED 중 하나)

## 범위 통제
- `REQUIREMENTS.md`의 **MUST(v1.0)** 만 구현한다. **LATER** 항목은 사용자 승인 없이 착수하지 않는다.
- 요구사항을 임의로 넓히지 않는다. 막히면 Mock으로 우회하지 말고 원인을 고친 뒤 같은 테스트를 다시 돌린다.

## 보안 기본값
- 비밀번호·패스프레이즈는 DPAPI(CurrentUser)로만 저장, 평문 저장/로그 출력 금지, 프런트엔드로 보내지 않음
- 호스트 키: 최초 접속 시 지문 확인, 변경 시 차단(명시적 확인 없이 수락 금지)
- Tauri capability 최소 권한, CSP 적용, 외부 웹 콘텐츠 로딩 금지

## 검증자 구분
- 자동(Claude Code)으로 확인할 수 있는 것: 빌드, 단위 테스트, 실제 SSH 서버 대상 연결/전송 스크립트
- **사람(강사님)만 확인 가능**: 한글 IME, DPI/모니터, 조작감, 8시간 사용, Xshell 대비 체감 비교
  → 이 항목은 강사님 확인 전까지 NOT TESTED로 둔다.

## 작업 방식
- 독립 Git 저장소. 기존 HackNyang 제품의 코드/설정/서버 데이터를 변경하지 않는다.
- 관리자 권한, 시스템 전역 설정, 유료/외부 서비스, 데이터 삭제가 필요하면 먼저 묻는다.
- 각 Phase 종료 시: 구현 항목 / 실제 검증 결과 / 실패·미검증 항목 / 측정값 / 알려진 문제 / 다음 Phase 진입 가능 여부를 보고한다.

---

제품: TAC / SSH SFTP 터미널 원격접속 / Windows
현황: docs/ROADMAP.md

## 시작할 때

1. `git gate start`를 돌리고 나온 한 장을 읽는다. 앞서 만든 제품들이 덴 일이다. 없다고 나오면 그대로 일한다. `gate`를 모른다고 나오면 새로 받은 폴더다. 한 번만 `git -c alias.gate='!sh memory/gate.sh' gate start`로 시작한다.
2. 현황 글을 읽고 `git log -3`과 맞춰 본다. 다르면 실제가 맞다. 적힌 할 일은 참고이고, 시킨 일만 한다.

## 끝날 때

1. 현황 글을 새로 쓴다. `memory/STATUS.md`라면 30줄 안.
2. 발행한다면 보안 점검부터 한다. `git gate review`를 치면 이번에 볼 곳이 나온다(처음은 저장소 전체, 그다음은 지난 점검 뒤에 바뀐 곳). 찾은 것을 고치고, 고친 곳을 다시 본다.
   - 브랜치에서 일하면 main에 합치기 전에 `/security-review`를 써도 된다.
   - main에 바로 올렸으면 `/security-review`는 볼 것이 없어 0개로 끝난다. 위에서 나온 말로 시킨다.
3. `memory/LOG.md` 맨 위에 그 버전의 세 줄을 쓰고, 코드를 커밋한 다음 아래 둘을 돌린다. 시험 줄과 점검 줄은 이 명령만 적는다.
   - `git gate test 시험명령`
   - `git gate review 바뀐곳 3 1 /security-review` (바뀐곳이나 전체, 찾은 수, 남은 수, 무엇으로). 문서만 고친 것처럼 아주 작은 버전은 `review 건너뜀 까닭`. 안 했으면 했다고 적지 않는다.
4. 커밋하고 태그를 `git push origin v0.1.0`으로 올린 뒤 Release를 만든다. 세 줄, 시험, 점검 가운데 없는 것이 있으면 push가 막힌다. 막히면 나온 까닭대로 고치고 `git tag -d v0.1.0`으로 태그를 지운 뒤 다시 붙인다. `--no-verify`로 건너뛰거나 `gh release create`로 태그를 만들지 않는다.

## 적는 곳

- 이 저장소는 공개다. **안 고친 약점, 집과 VM의 주소, 계정**은 `memory/private/`에만 적는다. Git에 올라가지 않는다. 남은 약점은 점검 줄에 수만 적는다. 고친 약점은 숨기지 않고 LOG와 개발 기록에 적는다.
- 한 장에 나온 글을 공개 파일에 옮기지 않는다.
- 전에 정한 것은 `grep -n 낱말 memory/LOG.md`로 찾는다. 통째로 읽지 않는다.
