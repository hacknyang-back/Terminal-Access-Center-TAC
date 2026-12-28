# 로드맵

2026-12-28 기준. 개발 단계의 원래 정의는 [MASTER_DIRECTIVE](MASTER_DIRECTIVE.md) 9절, 요구사항은 [REQUIREMENTS](REQUIREMENTS.md)에 있다. 이 문서는 **지금 어디까지 왔고 다음에 무엇을 하나**만 적는다.

## 지금

| 단계 | 상태 | 남은 것 |
|---|---|---|
| 00 환경, 벤치마크 | 일부 | Windows에서 Xshell·Xftp와 비교한 숫자 |
| 01 터미널, 탭 | 구현, Linux에서 확인 | Windows 확인(한글 입력기 포함) |
| 02 세션, 인증정보 | 구현, Linux에서 확인. DPAPI 저장과 DB는 Windows에서 확인(12-24), 저장한 비밀번호로 시험용 서버에 접속(12-25) | Windows에서 실제 서버에 접속 |
| 03 SFTP, 가져오기 | 구현, Linux에서 확인 | 실제 Xshell 파일과 실제 PuTTY 세션으로 가져오기 |
| 04 화면 다듬기 | 진행 중 | DPI, 모니터, 단축키 충돌 |
| 05 보안 점검, 회귀 시험 | 1차(12-23)부터 5차(12-27)까지 점검 끝. 서버 시험은 GitHub에서 자동 | 8시간 사용, 메모리, Windows 확인 |
| 06 설치 파일, Portable | 설치 파일 배포 중 | 다른 PC에서 Portable. 설치, 올리기, 제거는 GitHub의 일회용 Windows에서 자동으로 확인(12-27) |

## 끝난 것

| 버전 | 무엇을 | 왜 |
|---|---|---|
| v1.6.0 (12-28) | 정보 창(? 단추), 화이트 테마, 강의 모드(Ctrl+Shift+M), 위험 단추의 글자색, GitHub 액션 Node.js 24 | 매일 쓰는 사람이 단축키와 믿을 근거를 프로그램 안에서 보고, 밝은 화면을 좋아하는 사람은 고를 수 있게: [DECISIONS](DECISIONS.md) D17(이어서), D53~D55 |
| v1.5.0 (12-28) | 전송, 덮어쓰기, 세션 저장, 입력에서 "안 된 것을 됐다고 하던" 결함 열 가지. 정답지 채점, 겹친 장애로 깨 보기, 안전장치 빼 보기 | 전송이 어디서 끊겨도 "완료"를 믿을 수 있게: [RULES](RULES.md), [채점표](SCORECARD.md), [SECURITY_LESSONS](SECURITY_LESSONS.md) 27~36번 |
| v1.4.2 (12-26) | 아무 말 없이 틀리던 약점 세 개: 비밀번호 저장 실패, 이름이 같아지는 파일, `/` 링크 | 되지 않은 일을 된 것으로 알면 자료를 잃고도 모른다: [SECURITY_LESSONS](SECURITY_LESSONS.md) 24~26번 |
| v1.4.1 (12-26) | 마스코트를 홈페이지 카드의 액세스 그림으로 | 홈페이지와 제품에서 같은 고양이가 보이게: [brand/PROVENANCE.md](brand/PROVENANCE.md) |
| v1.4.1 (12-26) | 라이선스 Apache-2.0, 부품 338개의 라이선스 글, 발행 문(`git gate`) | 누구나 마음 놓고 쓰고 고치게 하고, 기록이나 점검이 빠진 버전이 나가지 않게 하려고: [DECISIONS](DECISIONS.md) D44, D45 |
| v1.4.0 (12-25) | EUC-KR 서버, PuTTY 세션 가져오기 | 오래된 한글 서버를 쓰는 사람과 PuTTY에서 옮겨 오는 사람이 바로 쓰게 하려고 |
| v1.4.0 (12-25) | v1.3.0에 남겨 둔 약점 여섯 개 | 자료를 잃을 수 있는 것부터 고치고, 막을 수 없는 것은 미리 알리게 함: [SECURITY_LESSONS](SECURITY_LESSONS.md) 18~23번 |
| v1.4.0 (12-25) | 실제 SSH 서버 시험과 화면 시험을 GitHub Actions에서 | 사람이 서버를 준비하지 않아도 고칠 때마다 모두 돌게 함 |
| v1.3.0 (12-24) | 2차 보안 점검에서 찾은 약점 17개 | [SECURITY_LESSONS](SECURITY_LESSONS.md) 1~17번 |
| v1.2.1 (12-23) | 1차 보안 점검과 결함 수정 | [CHANGELOG](../CHANGELOG.md) |

## 다음 할 것
1. [TO_VERIFY](TO_VERIFY.md)의 0번(이번에 바뀐 것)부터 나머지까지, 그리고 TEST_MATRIX의 필수 시나리오를 Windows에서 확인
2. Windows 벤치마크를 재고 스택(D01)과 SFTP 엔진(D05)을 확정
3. v1.6.0의 화이트 테마를 Windows에서 오래 써 보고(눈이 덜 아픈지), ? 단추와 정보 창이 배율 100~150%에서 잘 보이는지, 강의 모드가 실제 창에서 전체 화면이 되고 돌아오는지 본다([TO_VERIFY](TO_VERIFY.md))
4. v1.4.1 이후 판을 설치한 폴더에 라이선스 글 세 개가 있는지, 업데이트한 PC의 작업 표시줄과 시작 메뉴 아이콘이 바뀌는지 본다([TO_VERIFY](TO_VERIFY.md))
5. 사용량 제한(쿼터)이 빠듯한 서버에서 접근 제어 목록이 있는 파일을 덮어쓸 때, 원래 내용의 복사본 없이 한 번 더 해 볼지 정하기([RULES](RULES.md)의 "막지 못하는 것")
6. 보안 점검을 큰 변경 뒤마다 되풀이하고 SECURITY_LESSONS에 이어 적기

LATER 항목(IPv6, 다단계 인증, 탐색기에서 바로 끌어 놓기 등)은 [REQUIREMENTS](REQUIREMENTS.md)에 있고, 승인 없이 시작하지 않는다.
