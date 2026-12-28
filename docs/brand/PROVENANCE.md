# Access (액세스): 마스코트의 출처

| | |
|---|---|
| 원본 | HackNyang 홈페이지(https://hacknyang-back.github.io/)에서 액세스의 카드에 쓰는 그림 파일 `img/face/access.webp`를 2026-12-26에 바꾸지 않고 그대로 받은 것: `docs/brand/access-card.webp`. 홈페이지의 냥이 사무실 그림에서 잘라 낸 것이다 |
| 모습 | 청록색 고글(눈 안에 열쇠 구멍)을 쓰고 열쇠와 작은 서버를 든 만화 고양이 |
| 만든 방법 | `python tools/brand_crop.py` (Pillow 필요). 홈페이지와 같은 굵기와 색의 테두리(`#17cfe0`, `#3b2519`)를 두르고 줄인다. 바깥은 투명하다. 고양이를 다시 그리거나 색을 바꾸지 않았다 |
| 크기별 | 64px부터는 카드 그림 전체. 48px까지(그리고 빠른 시작의 34px 자리)는 원본의 `(48, 0)-(258, 210)` 네모, 곧 귀까지 머리 전체가 가운데 오게 얼굴을 가까이 잡은 그림 |
| v1.4.1 이전 | 검은 얼굴에 하늘색 눈을 가진 로봇 고양이를 썼다. 홈페이지와 제품의 고양이를 같게 하려고 바꿨다 |

## 파일

| 파일 | 크기 | SHA-256 | 쓰는 곳 |
|---|---|---|---|
| `docs/brand/access-card.webp` | 300×300 | `c7ce4961da4c5a35afa25f694bff6e36332fa1450ee546f39b10f2866df37542` | 아래 모든 그림의 원본 |
| `src-tauri/icons/icon.ico` | 32·16·24·48(얼굴), 64·256(카드) | `0b89bac5910281a2306df8019eff85bbe063a937e335cb125582f0adcda3ff4f` | 실행 파일과 바로 가기, 창, 작업 표시줄 |
| `src-tauri/icons/32x32.png` | 32×32, 얼굴 | `9c55800476c788b780d55052f6857c42e3e2daa2747b4d82fb64ce914c0f4645` | 빌드 설정 |
| `src-tauri/icons/128x128.png` | 128×128, 카드 | `caf217067d0fb2d0b1b5144a27130a89223769956b31b96462b40c4360631b32` | 빌드 설정 |
| `src-tauri/icons/128x128@2x.png` | 256×256, 카드 | `0d1650e01dffb23c7a4011b6f0bcee573c10d2c65eba43c03533dc6bf7524c70` | 빌드 설정 |
| `src-tauri/icons/icon.png` | 512×512, 카드 | `d787ae78134e966adca4b48946bb65a3bc51bf44447029eca590d61d69688c7b` | 빌드 설정 |
| `src-tauri/icons/icon.icns` | 16~1024 | `7899e3d30d536a828c61578b3cfcde956971efc7a4fe815087a6180cde49cba6` | macOS용(지금은 만들지 않음) |
| `public/mascot.png` | 168×168, 카드 | `66e98011eb488d61422de5e8208891d068528a97cea033a610f724cedb96b591` | 설정의 정보 (56px) |
| `public/mascot-face.png` | 102×102, 얼굴 | `c8c162604982b947ea47420de7be0d34012b491cb94fab7280fdcd3c6e9b5724` | 빠른 시작의 제목 옆 (34px) |
| `assets/mascot.png` | 352×352, 카드 | `97d282cb117585eaa6d4078718f83dad0a65843c3a6274975943076792efc689` | README |
| `assets/app-icon.png` | 1024×1024, 카드 | `c311585d2a1490b9db3d3d869099b5121df30d7fe0c586837d2295eacb289e8b` | 큰 그림이 필요할 때 |

`src-tauri/icons/`의 `64x64.png`, `StoreLogo.png`, `Square*Logo.png`도 같은 스크립트가 만든다.

## 도구 줄에서 돌아다니는 액세스 (v1.7.0)

| | |
|---|---|
| 원본 | HackNyang 홈페이지에 있던 액세스 그림 석 장 |
| 만든 방법 | 고양이를 새로 그리지 않았다. 석 장의 다리, 팔, 꼬리, 머리를 조금씩 돌려 걷기, 들기, 만세, 졸기를 만들었다. **상자만** 같은 선과 색으로 새로 만들었다 |
| 모양 | 한 줄에 8칸, 한 칸 76×76px. 화면에서는 절반(38px)으로 보인다. 칸의 이름은 `cat-sheet.json`에 차례대로 있고 `src/roamingCat.ts`의 `NAMES`와 같다 |

| 파일 | 크기 | SHA-256 | 쓰는 곳 |
|---|---|---|---|
| `docs/brand/cat-sheet.png` | 608×304 | `d97a4a0f0d762c074775c2f091a5464c3ec21ca7ee9812e9a55ec40a9cbc0acd` | 아래 그림의 원본 |
| `docs/brand/cat-sheet.json` | | `6be7b2ed3d4285ea63ebe79b80180eb0c0be768f04803b6ae1c5827e349f022f` | 칸의 크기와 이름 |
| `public/cat.webp` | 608×304 | `2199ad40cb02408ed3d45b6255fc80f5b02323b1478e6dc81341865eb88cba15` | 도구 줄. 위의 것을 WebP로 줄인 것 |

설치 폴더의 `tac-2.ico`는 `src-tauri/icons/icon.ico`를 이름만 바꾼 같은 파일이다. 까닭은 [DECISIONS](../DECISIONS.md) D57.

## 알아 둘 것

- 그림이 스스로 둥글고 테두리가 있다. 화면에서 바탕, 테두리, 그림자를 따로 두르지 않는다.
- 원본이 300×300px이라 512px, 1024px 그림은 늘린 것이다. 더 선명한 큰 그림이 필요하면 원본을 새로 받아야 한다.
- 이 그림들은 코드의 라이선스(Apache-2.0)에 들어 있지 않다: [BRAND.md](../../BRAND.md).
