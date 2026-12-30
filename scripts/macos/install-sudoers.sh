#!/bin/bash
# localman sudoers 규칙 설치 (macOS, 한 번만 실행): sudo ./scripts/macos/install-sudoers.sh
#
# macOS 10.14+에서는 일반 사용자 권한으로도 Homebrew httpd가 80/443 포트를 바인딩하고
# 자체 로그를 읽고 비울 수 있다. 따라서 root 권한이 필요한 작업은 /etc/hosts의
# 검증된 *.localhost 항목 추가/제거 1가지로 최소화한다.
# 루트 헬퍼는 사용자 소유 바이너리나 설정을 절대 실행하지 않으며 stdin도 받지 않는다.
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

# 기존에 root로 실행된 httpd가 남긴 로그 파일이 있으면 비-root httpd가 이어서 쓸 수 있게 소유권을 정리한다.
LOG_DIR="$PREFIX/var/log/httpd"
if [ -d "$LOG_DIR" ] && [ ! -L "$LOG_DIR" ]; then
    /usr/bin/find "$LOG_DIR" -maxdepth 1 -type f -name '*.log' -exec /usr/sbin/chown "$TARGET_USER" {} + 2>/dev/null || true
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

validate_localhost_domain() {
    local d="$1"
    if [ "${#d}" -gt 253 ]; then
        echo "domain too long" >&2
        exit 1
    fi
    if [[ ! "$d" =~ ^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)*\.localhost$ ]]; then
        echo "only valid *.localhost domains are allowed" >&2
        exit 1
    fi
}

update_hosts_entry() {
    local op="$1"
    local domain="$2"
    validate_localhost_domain "$domain"

    if [ -L /etc/hosts ] || [ ! -f /etc/hosts ]; then
        echo "refusing symlink or missing /etc/hosts" >&2
        exit 1
    fi

    umask 022
    local tmp
    tmp=$(/usr/bin/mktemp /etc/hosts.localman.XXXXXX)
    trap 'rm -f "$tmp"' EXIT

    if [ "$op" = "add" ]; then
        if /usr/bin/awk -v dom="$domain" '
            {
                line = $0
                sub(/#.*/, "", line)
                n = split(line, f, /[ \t]+/)
                for (i = 2; i <= n; i++) {
                    if (tolower(f[i]) == dom) { found = 1; exit 0 }
                }
            }
            END { exit(found ? 0 : 1) }
        ' /etc/hosts; then
            /bin/rm -f "$tmp"
            trap - EXIT
            return 0
        fi
        /bin/cat /etc/hosts > "$tmp"
        # Ensure trailing newline before appending
        if [ -s "$tmp" ] && [ -n "$(/usr/bin/tail -c 1 "$tmp")" ]; then
            printf '\n' >> "$tmp"
        fi
        printf '127.0.0.1\t%s\n' "$domain" >> "$tmp"
    elif [ "$op" = "remove" ]; then
        /usr/bin/awk -v dom="$domain" '
            {
                line = $0
                sub(/#.*/, "", line)
                n = split(line, f, /[ \t]+/)
                drop = 0
                for (i = 2; i <= n; i++) {
                    if (tolower(f[i]) == dom) { drop = 1; break }
                }
                if (!drop) print $0
            }
        ' /etc/hosts > "$tmp"
    else
        echo "invalid hosts op" >&2
        exit 1
    fi

    /bin/chmod 0644 "$tmp"
    /usr/sbin/chown root:wheel "$tmp"
    /bin/mv -f "$tmp" /etc/hosts
    trap - EXIT
}

case "${1:-}" in
    hosts)
        [ "$#" -eq 3 ] || exit 1
        update_hosts_entry "$2" "$3"
        ;;
    *)
        echo "unsupported action" >&2
        exit 1
        ;;
esac
HELPER_EOF

/bin/mkdir -p "$HELPER_DIR"
/usr/bin/install -o root -g wheel -m 0755 "$HELPER_TMP" "$HELPER"

cat > "$RULES" << RULES_EOF
# localman: 고정 루트 헬퍼만 허용 (와일드카드 없음, *.localhost hosts 관리 전용)
$TARGET_USER ALL=(root) NOPASSWD: $HELPER
RULES_EOF

/usr/sbin/visudo -cf "$RULES"
/usr/bin/install -o root -g wheel -m 0440 "$RULES" /etc/sudoers.d/localman
echo "sudoers 및 헬퍼 설치 완료 ($TARGET_USER): $HELPER, /etc/sudoers.d/localman"
