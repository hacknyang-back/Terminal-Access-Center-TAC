# 로드맵

2026-12-24 기준. 개발 단계의 원래 정의는 [MASTER_DIRECTIVE](MASTER_DIRECTIVE.md) 9절, 요구사항은 [REQUIREMENTS](REQUIREMENTS.md)에 있다. 이 문서는 **지금 어디까지 왔고 다음에 무엇을 하나**만 적는다.

## 지금

| 단계 | 상태 | 남은 것 |
|---|---|---|
| 00 환경, 벤치마크 | 일부 | Windows에서 Xshell·Xftp와 비교한 숫자 |
| 01 터미널, 탭 | 구현, Linux에서 확인 | Windows 확인(한글 입력기 포함) |
| 02 세션, 인증정보 | 구현, Linux에서 확인 | Windows에서 DPAPI 저장과 DB 확인 |
| 03 SFTP, 가져오기 | 구현, Linux에서 확인 | 실제 Xshell 파일로 가져오기 |
| 04 화면 다듬기 | 진행 중 | DPI, 모니터, 단축키 충돌 |
| 05 보안 점검, 회귀 시험 | 1차(12-23), 2차(12-24) 점검 끝 | 8시간 사용, 메모리, Windows 확인 |
| 06 설치 파일, Portable | 설치 파일 배포 중 | 깨끗한 PC에서 설치·제거, 다른 PC에서 Portable |

## 다음 버전에 들어갈 것 (코드 끝, 아직 내지 않음)
- 2차 보안 점검에서 찾은 약점 수정: [SECURITY_LESSONS](SECURITY_LESSONS.md), [CHANGELOG](../CHANGELOG.md)

## 내기 전에 할 것
1. ~~GitHub Actions에서 Windows 빌드와 단위 시험 확인~~ (2026-12-24 통과. 코드를 더 바꾸면 다시)
2. [TO_VERIFY](TO_VERIFY.md)의 0번(업데이트 뒤 세션과 비밀번호가 그대로인지, 붙여넣기, 끌어다 놓기)을 Windows에서 확인

## 그다음
1. TO_VERIFY의 나머지와 TEST_MATRIX의 필수 시나리오를 Windows에서 확인
2. Windows 벤치마크를 재고 스택(D01)과 SFTP 엔진(D05)을 확정
3. 고정한 GitHub 액션을 Node.js 24용 새 버전으로 올리기(GitHub이 지금 버전에 경고를 띄운다)
4. 화면 시험(`npm test`)도 GitHub Actions에서 돌리기
5. 보안 점검을 큰 변경 뒤마다 되풀이하고 SECURITY_LESSONS에 이어 적기

LATER 항목(IPv6, 다단계 인증, 탐색기에서 바로 끌어 놓기 등)은 [REQUIREMENTS](REQUIREMENTS.md)에 있고, 승인 없이 시작하지 않는다.
