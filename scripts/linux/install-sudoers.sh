#!/bin/bash
# localman sudoers 규칙 설치 (Linux, 한 번만 실행): sudo ./scripts/linux/install-sudoers.sh
#
# 루트 전용 고정 래퍼(/usr/local/libexec/localman-helper) 1개만 sudoers에 등록하고,
# 모든 인자 검증, 패키지 화이트리스트, 경로 제한을 헬퍼 내부에서 강제한다.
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

USER_HOME=$(getent passwd "$TARGET_USER" | cut -d: -f6)
if [ -z "$USER_HOME" ] || [ ! -d "$USER_HOME" ]; then
    echo "사용자 홈 디렉터리를 확인할 수 없습니다: $TARGET_USER" >&2
    exit 1
fi

SYSTEMCTL=$(command -v systemctl)
APTGET=$(command -v apt-get)
TRUNCATE=$(command -v truncate)
TAIL=$(command -v tail)
UPDATE_CA=$(command -v update-ca-certificates)
A2ENMOD=/usr/sbin/a2enmod

HELPER_DIR=/usr/local/libexec
HELPER="$HELPER_DIR/localman-helper"

umask 077
RULES=$(mktemp /tmp/localman-sudoers.XXXXXX)
HELPER_TMP=$(mktemp /tmp/localman-helper.XXXXXX)
trap 'rm -f "$RULES" "$HELPER_TMP"' EXIT

cat > "$HELPER_TMP" << 'HELPER_EOF'
#!/bin/bash
set -euo pipefail
export PATH="/usr/sbin:/usr/bin:/sbin:/bin"

SYSTEMCTL="__SYSTEMCTL__"
APTGET="__APTGET__"
TRUNCATE="__TRUNCATE__"
TAIL="__TAIL__"
UPDATE_CA="__UPDATE_CA__"
A2ENMOD="__A2ENMOD__"
USER_HOME="__USER_HOME__"
SITES_AVAIL="/etc/apache2/sites-available"
SITES_ENAB="/etc/apache2/sites-enabled"
LOG_DIR="/var/log/apache2"
CA_SRC="$USER_HOME/.local/share/localman/tls/ca.pem"
CA_DST="/usr/local/share/ca-certificates/localman-ca.crt"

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
    service)
        [ "$#" -eq 3 ] || exit 1
        case "$2:$3" in
            start:apache2|stop:apache2|reload:apache2|start:mariadb|stop:mariadb|start:postgresql|stop:postgresql)
                exec "$SYSTEMCTL" "$2" "$3"
                ;;
            *)
                echo "unsupported service action" >&2
                exit 1
                ;;
        esac
        ;;
    install-service)
        [ "$#" -eq 2 ] || exit 1
        case "$2" in
            postgresql|mariadb-server|apache2)
                export DEBIAN_FRONTEND=noninteractive
                exec "$APTGET" install -y "$2"
                ;;
            *)
                echo "unsupported service package" >&2
                exit 1
                ;;
        esac
        ;;
    install-tool)
        [ "$#" -eq 2 ] || exit 1
        export DEBIAN_FRONTEND=noninteractive
        case "$2" in
            python)
                exec "$APTGET" install -y python3 python3-venv python3-pip
                ;;
            php)
                exec "$APTGET" install -y php libapache2-mod-php php-mysql php-pgsql php-mbstring php-xml php-curl php-gd php-zip
                ;;
            rsync)
                exec "$APTGET" install -y rsync
                ;;
            *)
                echo "unsupported tool" >&2
                exit 1
                ;;
        esac
        ;;
    a2enmod)
        [ "$#" -ge 2 ] || exit 1
        shift
        mods=()
        for m in "$@"; do
            case "$m" in
                proxy|proxy_http|proxy_wstunnel|rewrite|ssl|headers)
                    mods+=("$m")
                    ;;
                *)
                    echo "unsupported apache module: $m" >&2
                    exit 1
                    ;;
            esac
        done
        exec "$A2ENMOD" "${mods[@]}"
        ;;
    write-site)
        [ "$#" -eq 2 ] || exit 1
        validate_id "$2"
        conf_path="$SITES_AVAIL/${2}.conf"
        enable_path="$SITES_ENAB/${2}.conf"
        if [ -L "$conf_path" ]; then
            echo "refusing symlink conf path" >&2
            exit 1
        fi
        umask 022
        tmp=$(mktemp "$SITES_AVAIL/.localman-site.XXXXXX")
        trap 'rm -f "$tmp"' EXIT
        dd bs=1024 count=256 2>/dev/null > "$tmp"
        chmod 0644 "$tmp"
        chown root:root "$tmp"
        mv -f "$tmp" "$conf_path"
        trap - EXIT
        ln -sfn "$conf_path" "$enable_path"
        exec "$SYSTEMCTL" reload apache2
        ;;
    remove-site)
        [ "$#" -eq 2 ] || exit 1
        validate_id "$2"
        rm -f -- "$SITES_AVAIL/${2}.conf" "$SITES_ENAB/${2}.conf"
        exec "$SYSTEMCTL" reload apache2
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
        chown root:root "$tmp"
        mv -f "$tmp" /etc/hosts
        trap - EXIT
        ;;
    trust-ca)
        [ "$#" -eq 1 ] || exit 1
        if [ -L "$CA_SRC" ] || [ ! -f "$CA_SRC" ]; then
            echo "invalid CA file" >&2
            exit 1
        fi
        install -o root -g root -m 0644 "$CA_SRC" "$CA_DST"
        exec "$UPDATE_CA"
        ;;
    read-log)
        [ "$#" -eq 3 ] || exit 1
        validate_lines "$3"
        log_path=$(resolve_error_log "$2")
        exec "$TAIL" -n "$3" -- "$log_path"
        ;;
    clear-log)
        [ "$#" -eq 2 ] || exit 1
        log_path=$(resolve_error_log "$2")
        exec "$TRUNCATE" -s 0 -- "$log_path"
        ;;
    *)
        echo "unsupported action" >&2
        exit 1
        ;;
esac
HELPER_EOF

sed -i \
    -e "s|__SYSTEMCTL__|$SYSTEMCTL|g" \
    -e "s|__APTGET__|$APTGET|g" \
    -e "s|__TRUNCATE__|$TRUNCATE|g" \
    -e "s|__TAIL__|$TAIL|g" \
    -e "s|__UPDATE_CA__|$UPDATE_CA|g" \
    -e "s|__A2ENMOD__|$A2ENMOD|g" \
    -e "s|__USER_HOME__|$USER_HOME|g" \
    "$HELPER_TMP"

mkdir -p "$HELPER_DIR"
install -o root -g root -m 0755 "$HELPER_TMP" "$HELPER"

cat > "$RULES" << RULES_EOF
# localman: 고정 루트 헬퍼만 허용 (와일드카드 없음)
$TARGET_USER ALL=(root) NOPASSWD: $HELPER
RULES_EOF

visudo -cf "$RULES"
install -o root -g root -m 0440 "$RULES" /etc/sudoers.d/localman
echo "sudoers 및 헬퍼 설치 완료 ($TARGET_USER): $HELPER, /etc/sudoers.d/localman"
