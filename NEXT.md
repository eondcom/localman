# LocalMan — 다음 세션에서 할 일

> 마지막 갱신: 2026-11-30

## 1. 먼저 확인할 것 (바로 진행 가능)
- [ ] `[담당: agy/Claude]` 다른 PostgreSQL DB(`pane`, `yncare`, `yncare_api`) 정렬 의존 인덱스 읽기 전용 `amcheck` 점검
- [ ] `[담당: agy/Claude]` 오래된 git worktree(`macos-plan`, `toast-save-errors`, `worktree-mcp-install` 존재 여부 확인) 및 미커밋 `.gitignore`(`docs/sessions` 추가분) 정리

## 2. 사용자가 해 줘야 하는 것
- [ ] `[담당: 사용자]` LocalMan GUI 앱이 이미 켜져 있었다면 재시작(메모리의 구 `projects.json` 갱신 — `hvl` / `biz.localhost` 설정 반영)
- [ ] `[담당: 사용자]` 포트 없는 HTTPS(`443`)를 쓰려면 시스템 설정에서 Tailscale 네트워크 확장 비활성화 후 `~/Library/Application Support/localman/settings.json` 의 `https_port` 삭제·Apache 재시작

## 3. 결정이 필요한 것
- [ ] `[담당: 사용자]` 방치된 `/export` 로그 `2026-10-22-141713-1-phpnode.txt` 를 `docs/sessions/` 로 이관할지 삭제할지 결정
- [ ] `[담당: 사용자]` 미추적 파일 `assets/NanumGothic.ttf` (4.6MB, `master` 미참조) 삭제 또는 보관 여부 결정
- [ ] `[담당: 사용자]` 이전 백업 정리 여부 (`~/mysql-data.bak-20261022` 1.4GB, `~/LocalMan.app.bak-20261022` 등)

## 4. 이어서 할 개발
- [ ] `[담당: agy/Claude]` Python 프로젝트의 `deps_ready()` / `auto_detect_start_command()` 가 `venv/` 외에 `.venv/` 도 인식하도록 개선 검토 (`hvl` 처럼 `.venv` 만 패키지가 깔린 프로젝트가 `venv/` 생성·실패로 빠지는 함정 방지)
- [ ] `[담당: agy/Claude]` `eond` · `eond-new` · `pane` 등 필요 시 LocalMan 에서 dev server 기동

## 5. 보류
- `tiger.localhost` HTTPS 302 (워드프레스 `siteurl` 에 포트 없음)
- `sshfs-mount` (macFUSE 시스템 확장 토글), `memobook-rebuild` (Xcode 필요)
