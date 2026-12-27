#!/bin/bash
# localman sudoers 규칙 설치 (macOS, 한 번만 실행): sudo ./scripts/macos/install-sudoers.sh
#
# 루트 전용 고정 래퍼(/Library/PrivilegedHelperTools/com.eond.localman-helper) 1개만
# sudoers에 등록하고, 모든 인자 검증과 경로 제한을 헬퍼 내부에서 강제한다.
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
    echo "root 권한으로 실행하세요: sudo $0" >&2
    exit 1
fi

TARGET_USER="${SUDO_USER:-$(whoami)}"
if [[ ! "$TARGET_USER" =~ ^[a-zA-Z0-9._-]+$ ]]; then
    echo "잘못된 사용자 이름: $TARGET_USER" >&2
    exit 1
fi

if [ -x /opt/homebrew/bin/brew ]; then
    PREFIX=/opt/homebrew
else
    PREFIX=/usr/local
fi

HELPER_DIR=/Library/PrivilegedHelperTools
HELPER="$HELPER_DIR/com.eond.localman-helper"

umask 077
RULES=$(mktemp -t localman-sudoers.XXXXXX)
HELPER_TMP=$(mktemp -t localman-helper.XXXXXX)
trap 'rm -f "$RULES" "$HELPER_TMP"' EXIT

cat > "$HELPER_TMP" << 'HELPER_EOF'
#!/bin/bash
set -euo pipefail
export PATH="/usr/bin:/bin:/usr/sbin:/sbin"

PREFIX="__PREFIX__"
LOG_DIR="$PREFIX/var/log/httpd"
APACHECTL="$PREFIX/bin/apachectl"

validate_id() {
    local id="$1"
    if [[ ! "$id" =~ ^[a-z0-9][a-z0-9-]{0,62}$ ]]; then
        echo "invalid project id" >&2
        exit 1
    fi
}

validate_lines() {
    local n="$1"
    if [[ ! "$n" =~ ^[0-9]{1,5}$ ]] || [ "$n" -lt 1 ] || [ "$n" -gt 10000 ]; then
        echo "invalid line count" >&2
        exit 1
    fi
}

resolve_error_log() {
    local id="$1"
    validate_id "$id"
    local log_path="$LOG_DIR/${id}.error.log"
    if [ -L "$log_path" ]; then
        echo "refusing symlink log path" >&2
        exit 1
    fi
    if [ ! -f "$log_path" ]; then
        echo "log file not found" >&2
        exit 1
    fi
    local real_dir real_parent
    real_dir=$(cd "$LOG_DIR" && pwd -P)
    real_parent=$(cd "$(dirname "$log_path")" && pwd -P)
    if [ "$real_parent" != "$real_dir" ]; then
        echo "log path outside allowed directory" >&2
        exit 1
    fi
    printf '%s' "$log_path"
}

case "${1:-}" in
    httpd-start)
        [ "$#" -eq 1 ] || exit 1
        exec "$APACHECTL" start
        ;;
    httpd-stop)
        [ "$#" -eq 1 ] || exit 1
        exec "$APACHECTL" stop
        ;;
    httpd-graceful)
        [ "$#" -eq 1 ] || exit 1
        exec "$APACHECTL" graceful
        ;;
    update-hosts)
        [ "$#" -eq 1 ] || exit 1
        if [ -L /etc/hosts ]; then
            echo "refusing symlink /etc/hosts" >&2
            exit 1
        fi
        umask 022
        tmp=$(mktemp /etc/hosts.localman.XXXXXX)
        trap 'rm -f "$tmp"' EXIT
        dd bs=1024 count=1024 2>/dev/null > "$tmp"
        chmod 0644 "$tmp"
        chown root:wheel "$tmp"
        mv -f "$tmp" /etc/hosts
        trap - EXIT
        ;;
    read-log)
        [ "$#" -eq 3 ] || exit 1
        validate_lines "$3"
        log_path=$(resolve_error_log "$2")
        exec /usr/bin/tail -n "$3" -- "$log_path"
        ;;
    clear-log)
        [ "$#" -eq 2 ] || exit 1
        log_path=$(resolve_error_log "$2")
        : > "$log_path"
        ;;
    *)
        echo "unsupported action" >&2
        exit 1
        ;;
esac
HELPER_EOF

sed -i '' "s|__PREFIX__|$PREFIX|g" "$HELPER_TMP"
mkdir -p "$HELPER_DIR"
install -o root -g wheel -m 0755 "$HELPER_TMP" "$HELPER"

cat > "$RULES" << RULES_EOF
# localman: 고정 루트 헬퍼만 허용 (와일드카드 없음)
$TARGET_USER ALL=(root) NOPASSWD: $HELPER
RULES_EOF

visudo -cf "$RULES"
install -o root -g wheel -m 0440 "$RULES" /etc/sudoers.d/localman
echo "sudoers 및 헬퍼 설치 완료 ($TARGET_USER): $HELPER, /etc/sudoers.d/localman"
