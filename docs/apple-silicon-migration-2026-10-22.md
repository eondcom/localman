# Intel 맥북 → Apple Silicon(M5) 이전 기록

Intel 맥북에서 옮겨 온 개발 환경(localman·yasul·pane·eondcms)을 Apple Silicon 에서 돌게 하고, 사이트가 실제로 열리는지 확인한 기록.
남은 일은 맨 아래 "다음 세션에서 할 일" 참고. 재사용 절차는 스킬 `apple-silicon-migration-check` 에 있다.

## 구조 (이번에 손댄 곳)
| 경로 | 내용 |
|---|---|
| `src/domain/apache.rs` | `sync_vhosts()`(Apache 켤 때 vhost 전부 재작성), `https_port()`(설정값, 기본 443) |
| `src/domain/settings.rs` | `https_port` 설정 필드 |
| `src/domain/setup.rs` | 끊어진 venv `--clear` 재생성, `host_python()`(Homebrew Python 우선) |
| `src/platform/macos.rs` | Apache 시작 시 vhost 동기화, `Listen` 을 `https_port()` 로 |
| `src/ui/database.rs` | 비밀번호 없는 PostgreSQL 은 엔진 선택 즉시 연결 |
| `~/Library/Application Support/localman/settings.json` | 이 PC 만 `https_port: 8443` (Tailscale 이 443 점유) |
| `~/Library/Application Support/localman/tools/mysql` | x86_64 → arm64 8.4.11 링크로 교체 (데이터 `mysql-data` 그대로) |

## 진행 상황
| 항목 | 상태 |
|---|---|
| yasul 바이너리 arm64 재빌드 (`Bad CPU type` 해소) | 완료 |
| localman MySQL arm64 교체, DB 26개 보존 확인 | 완료 |
| PHP: arm64 Homebrew PHP 8.5.12 (`libphp.so` arm64) | 완료 |
| pane·hostmover arm64 재빌드 | 완료 |
| venv 재생성: eondcms(`venv`,`.venv`), yasul, pane, eondcast worker | 완료 |
| `*.localhost` 8개: http 전부 응답, https:8443 인증서 검증 통과 | 완료 (eond·eond-new·pane 은 서버 꺼짐 503) |
| yasul `posts_title_norm_idx` 손상 → REINDEX | 완료 |
| Postgres `postgres` 역할 생성, DB 탭 자동 연결 | 완료 |
| localman CA 키체인 신뢰 등록 | 완료 |
| `cloudflared` arm64 교체 | 완료 |
| 443 포트 사용(포트 없는 https) | 보류 — Tailscale 네트워크 확장이 점유 |
| `sshfs-mount` (macFUSE) | 보류 — 시스템 설정의 확장 토글이 안 켜짐 |
| `memobook-rebuild` | 보류 — Xcode 필요 |
| 유튜브 업로드 | 보류 — OAuth `redirect_uri_mismatch` |
| seo.eond.com 블로그 환경 (`naverseo` 소스, 스킬 3종) | 보류 — 이 Mac 에서 찾지 못함 |

## 왜 이렇게 했는가
- **443 대신 8443**: `sudo lsof` 로 확인하니 `io.tailscale.ipn.macsys.network-extension`(root)이 `*:443` 을 점유. `kill`/`kill -9` 해도 시스템이 곧바로 다시 띄웠다(PID 1118 → 36283). 앱 상태는 "Stopped" 였다. 확장을 끄지 않고 localman 쪽 포트를 바꿨다.
- **vhost 를 시작 때 재작성**: `write_vhost` 는 프로젝트 추가·수정 때만 호출돼서, 이전 후 vhost 폴더에 `pane.conf` 하나뿐이었고 `yasul.localhost` 가 pane 을 보여 줬다(title 비교로 확인).
- **REINDEX 대상 특정**: `amcheck` 를 롤백 트랜잭션에서 돌려 `posts_title_norm_idx` 에서만 `item order invariant violated` 가 나온 것을 확인했다. GIN(pg_bigm) 두 개는 정상.
- **`lsregister -delete` 안 함**: macFUSE FSKit 모듈은 정상 등록(`pluginkit`)이고 `probeOrder.plist` 에 오래된 항목도 없어 문서의 증상과 달랐다. 서명도 공증 유효.
- **Rust 링크 실패**: `ld`(2025-04판) 가 SDK 27.0 의 `.tbd`(`arm64e.x1`)를 못 읽음 → `SDKROOT=…/MacOSX15.5.sdk`.

## 다음 세션에서 할 일
1. **GitHub 토큰** — `gh auth status` 가 "token invalid". 터미널에서 `gh auth login` 후 확인. 이게 되면 localman 커밋 `9b15ffa` push, 블로그 스킬 3종(`blog-post-writer`, `zcre-clay-style`, `seo-site-structure`) 저장소에서 가져오기.
2. **seo.eond.com** — 소스 `~/dev/naverseo` 가 이 Mac 에 없음(이름·내용 기준 전체 검색, 결과 없음). 인텔 맥북에서 복사해 올 것. 운영 서버의 관리자(`/admin` 블로그 탭)는 그대로 쓸 수 있다.
3. **유튜브 로그인** — `redirect_uri_mismatch`. `~/.config/promo-studio/client_secret.json` 은 5개 키만 있는 축약형이라 실제 Cloud 클라이언트가 "웹 애플리케이션" 일 가능성이 크다. 데스크톱 앱 클라이언트를 새로 만들어 JSON 교체, 또는 웹 클라이언트에 `http://localhost:8765/` 등록 후:
   ```bash
   PROMO_YOUTUBE_OAUTH_PORT=8765 python3 ~/.claude/skills/promo-studio/scripts/upload_youtube.py --check
   ```
4. **포트 없는 https** — 시스템 설정에서 Tailscale 네트워크 확장을 끈 뒤 `settings.json` 의 `https_port` 를 지우고 Apache 재시작.
5. eond·eond-new·pane 서버가 꺼져 있다 — LocalMan 에서 시작.
6. 보류 3종(macFUSE 마운트, Xcode, tiger.localhost 의 https 302 — 워드프레스 siteurl 에 포트 없음).
7. 정렬 의존 인덱스 점검: 다른 Postgres DB(`pane`,`yncare`,`yncare_api`)에 같은 `amcheck` 를 읽기 전용으로 돌려 볼 것.
8. 백업 정리(며칠 쓴 뒤): `~/mysql-data.bak-20261022`(1.4GB), `~/LocalMan.app.bak-20261022`, 각 프로젝트의 `venv.x86-old`·`.venv.x86-old`, `~/.local/bin/cloudflared.x86_64.bak`, `~/bin/mount-server.sh.bak`.

## 세션 로그
- **2026-10-22~23**: 위 "진행 상황" 전부. 코드 변경은 localman 5개 파일(커밋 `9b15ffa`, 미푸시)과 yasul `ops/` 4개 파일(커밋 `2c367dc`, 원격 없음). 테스트는 `cargo test --release` 68개 통과.

&nbsp;

관련 세션

claude --resume c62c883a-305e-4865-8f00-ca67b3833623
