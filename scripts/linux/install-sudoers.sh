#!/bin/bash
# localman sudoers 규칙 설치 (Linux, 한 번만 실행): sudo ./scripts/linux/install-sudoers.sh
#
# 루트 전용 고정 래퍼(/usr/local/libexec/localman-helper) 1개만 sudoers에 등록하고,
# 모든 vhost 설정은 헬퍼 내부 고정 템플릿으로 생성하며(stdin 설정 원문 수신 금지),
# hosts는 검증된 *.localhost 항목만 수정하고, CA는 stdin PEM 인증서 검증 후 설치한다.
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
OPENSSL=$(command -v openssl)
APACHE2CTL=$(command -v apache2ctl || echo /usr/sbin/apache2ctl)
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
OPENSSL="__OPENSSL__"
APACHE2CTL="__APACHE2CTL__"
A2ENMOD="__A2ENMOD__"
USER_HOME="__USER_HOME__"
SITES_AVAIL="/etc/apache2/sites-available"
SITES_ENAB="/etc/apache2/sites-enabled"
LOG_DIR="/var/log/apache2"
ROOT_TLS_DIR="/etc/apache2/localman-tls"
CA_DST="/usr/local/share/ca-certificates/localman-ca.crt"

validate_id() {
    local id="$1"
    if [[ ! "$id" =~ ^[a-z0-9][a-z0-9-]{0,62}$ ]]; then
        echo "invalid project id" >&2
        exit 1
    fi
    case "$id" in
        000-default|default-ssl)
            echo "reserved apache site id" >&2
            exit 1
            ;;
    esac
}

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

validate_lines() {
    local n="$1"
    if [[ ! "$n" =~ ^[0-9]{1,5}$ ]] || [ "$n" -lt 1 ] || [ "$n" -gt 10000 ]; then
        echo "invalid line count" >&2
        exit 1
    fi
}

validate_work_dir() {
    local dir="$1"
    if [[ ! "$dir" =~ ^/[A-Za-z0-9._/+-]+$ ]]; then
        echo "invalid work_dir characters" >&2
        exit 1
    fi
    if [[ "$dir" == *".."* ]] || [ "$dir" = "/" ] || [ "$dir" = "$USER_HOME" ]; then
        echo "forbidden work_dir" >&2
        exit 1
    fi
    local real_home real_dir
    real_home=$(/usr/bin/realpath "$USER_HOME")
    real_dir=$(/usr/bin/realpath -m "$dir")
    # Re-validate resolved canonical path against Apache-safe character set and hidden dirs
    if [[ ! "$real_dir" =~ ^/[A-Za-z0-9._/+-]+$ ]] || [[ "$real_dir" == *"/."* ]] || [ "$real_dir" = "/" ] || [ "$real_dir" = "$real_home" ]; then
        echo "resolved work_dir contains forbidden characters or hidden segments" >&2
        exit 1
    fi
    case "$real_dir" in
        "$real_home"/*|/srv/*|/var/www/*)
            ;;
        *)
            echo "work_dir outside allowed root" >&2
            exit 1
            ;;
    esac
    printf '%s' "$real_dir"
}

render_vhost_block() {
    local port_listen="$1"
    local id="$2"
    local ptype="$3"
    local domain="$4"
    local app_port="$5"
    local work_dir="$6"
    local with_ssl="$7"

    printf '<VirtualHost *:%s>\n' "$port_listen"
    if [ "$with_ssl" = "1" ]; then
        local cert_file="$ROOT_TLS_DIR/${domain}.pem"
        local key_file="$ROOT_TLS_DIR/${domain}.key"
        if [ -L "$ROOT_TLS_DIR" ] || [ ! -d "$ROOT_TLS_DIR" ] || [ "$(stat -c %u "$ROOT_TLS_DIR")" -ne 0 ]; then
            echo "root TLS directory missing or not root-owned" >&2
            exit 1
        fi
        if [ -L "$cert_file" ] || [ ! -f "$cert_file" ] || [ -L "$key_file" ] || [ ! -f "$key_file" ]; then
            echo "missing or symlink root TLS certificate files" >&2
            exit 1
        fi
        if [ "$(stat -c %u "$cert_file")" -ne 0 ] || [ "$(stat -c %u "$key_file")" -ne 0 ]; then
            echo "TLS certificate files are not root-owned" >&2
            exit 1
        fi
        printf '    SSLEngine on\n'
        printf '    SSLCertificateFile "%s"\n' "$cert_file"
        printf '    SSLCertificateKeyFile "%s"\n' "$key_file"
        printf '    RequestHeader set X-Forwarded-Proto https\n'
    fi
    printf '    ServerName %s\n' "$domain"
    case "$ptype" in
        php)
            printf '    DocumentRoot "%s"\n' "$work_dir"
            printf '    <Directory "%s">\n' "$work_dir"
            printf '        AllowOverride All\n'
            printf '        Require all granted\n'
            printf '    </Directory>\n'
            ;;
        nextjs)
            printf '    ProxyPreserveHost On\n'
            printf '    ProxyRequests Off\n'
            printf '    RewriteEngine On\n'
            printf '    RewriteCond %%{HTTP:Upgrade} =websocket [NC]\n'
            printf '    RewriteRule ^/?(.*) ws://127.0.0.1:%s/$1 [P,L]\n' "$app_port"
            printf '    ProxyPass / http://127.0.0.1:%s/\n' "$app_port"
            printf '    ProxyPassReverse / http://127.0.0.1:%s/\n' "$app_port"
            ;;
        python)
            printf '    ProxyPreserveHost On\n'
            printf '    ProxyPass / http://127.0.0.1:%s/\n' "$app_port"
            printf '    ProxyPassReverse / http://127.0.0.1:%s/\n' "$app_port"
            ;;
        *)
            echo "invalid project type" >&2
            exit 1
            ;;
    esac
    printf '    ErrorLog ${APACHE_LOG_DIR}/%s.error.log\n' "$id"
    printf '    CustomLog ${APACHE_LOG_DIR}/%s.access.log combined\n' "$id"
    printf '    <Location />\n'
    printf '        Require local\n'
    printf '    </Location>\n'
    printf '</VirtualHost>\n'
}

resolve_error_log() {
    local id="$1"
    validate_id "$id"
    if [ -L "$LOG_DIR" ] || [ ! -d "$LOG_DIR" ] || [ "$(/usr/bin/stat -c %u "$LOG_DIR")" -ne 0 ]; then
        echo "apache log directory is not root-owned" >&2
        exit 1
    fi
    local log_path="$LOG_DIR/${id}.error.log"
    if [ -L "$log_path" ] || [ ! -f "$log_path" ]; then
        echo "invalid or missing log file" >&2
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
    tmp=$(mktemp /etc/hosts.localman.XXXXXX)
    trap 'rm -f "$tmp"' EXIT

    if [ "$op" = "add" ]; then
        if awk -v dom="$domain" '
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
            rm -f "$tmp"
            trap - EXIT
            return 0
        fi
        cat /etc/hosts > "$tmp"
        if [ -s "$tmp" ] && [ -n "$(tail -c 1 "$tmp")" ]; then
            printf '\n' >> "$tmp"
        fi
        printf '127.0.0.1\t%s\n' "$domain" >> "$tmp"
    elif [ "$op" = "remove" ]; then
        awk -v dom="$domain" '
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

    chmod 0644 "$tmp"
    chown root:root "$tmp"
    mv -f "$tmp" /etc/hosts
    trap - EXIT
}

verify_ca_pem_file() {
    local tmp="$1"
    local sz
    sz=$(wc -c < "$tmp" | tr -d '[:space:]')
    if [ "$sz" -eq 0 ] || [ "$sz" -gt 65536 ]; then
        echo "invalid CA certificate size" >&2
        return 1
    fi

    local begins ends first_line last_line
    begins=$(grep -c '^-----BEGIN CERTIFICATE-----$' "$tmp" || true)
    ends=$(grep -c '^-----END CERTIFICATE-----$' "$tmp" || true)
    first_line=$(head -n 1 "$tmp" | tr -d '\r')
    last_line=$(tail -n 1 "$tmp" | tr -d '\r')
    if [ "$begins" -ne 1 ] || [ "$ends" -ne 1 ] \
        || [ "$first_line" != "-----BEGIN CERTIFICATE-----" ] \
        || [ "$last_line" != "-----END CERTIFICATE-----" ]; then
        echo "expected strictly one PEM certificate" >&2
        return 1
    fi

    # 1) Exact RFC2253 Subject match (no -text scraping; handles OpenSSL/LibreSSL spacing after subject=)
    local subj
    if ! subj=$("$OPENSSL" x509 -in "$tmp" -noout -subject -nameopt RFC2253 2>/dev/null); then
        echo "invalid X.509 PEM certificate" >&2
        return 1
    fi
    subj="${subj#subject=}"
    subj="${subj# }"
    if [ "$subj" != "CN=LocalMan Local CA,O=LocalMan" ] \
        && [ "$subj" != "O=LocalMan,CN=LocalMan Local CA" ]; then
        echo "certificate RFC2253 subject mismatch: $subj" >&2
        return 1
    fi

    # 2) Strict DER extension OID allowlist + critical flag + exact extnValue offset extraction via asn1parse.
    # Zero text parsing of -text or -ext output: compares exact raw DER bytes of BasicConstraints and NameConstraints.
    local asn1 ext_meta
    if ! asn1=$("$OPENSSL" asn1parse -in "$tmp" 2>/dev/null); then
        echo "failed to parse X.509 ASN.1 structure" >&2
        return 1
    fi
    if ! ext_meta=$(printf '%s\n' "$asn1" | awk '
        /d=2 .*cont \[ 3 \]/ { in_ext = 1; next }
        in_ext && /d=2 / { in_ext = 0 }
        in_ext && /d=4 .*SEQUENCE/ {
            cur_oid = ""
            cur_crit = 0
            next
        }
        in_ext && /d=5 .*OBJECT/ {
            sub(/^.*OBJECT[[:space:]]*:/, "")
            gsub(/^[[:space:]]+|[[:space:]]+$/, "")
            cur_oid = $0
            if (cur_oid == "X509v3 Basic Constraints" || cur_oid == "2.5.29.19") {
                bc_count++
            } else if (cur_oid == "X509v3 Name Constraints" || cur_oid == "2.5.29.30") {
                nc_count++
            } else if (cur_oid == "X509v3 Key Usage" || cur_oid == "2.5.29.15" \
                || cur_oid == "X509v3 Subject Key Identifier" || cur_oid == "2.5.29.14" \
                || cur_oid == "X509v3 Authority Key Identifier" || cur_oid == "2.5.29.35") {
                # allowed
            } else {
                bad = 1
            }
            next
        }
        in_ext && /d=5 .*BOOLEAN/ {
            if ($0 ~ /:255$/) cur_crit = 1
            next
        }
        in_ext && /d=5 .*OCTET STRING/ {
            split($1, a, ":")
            if (cur_oid == "X509v3 Basic Constraints" || cur_oid == "2.5.29.19") {
                bc_off = a[1]
                bc_crit = cur_crit
            } else if (cur_oid == "X509v3 Name Constraints" || cur_oid == "2.5.29.30") {
                nc_off = a[1]
                nc_crit = cur_crit
            }
            next
        }
        END {
            if (bad || bc_count != 1 || nc_count != 1 || bc_off == "" || nc_off == "" || bc_crit != 1 || nc_crit != 1) {
                exit 1
            }
            printf "%s %s\n", bc_off, nc_off
        }
    '); then
        echo "certificate contains disallowed, non-critical, duplicate, or missing X.509 extensions" >&2
        return 1
    fi

    local bc_off nc_off bc_hex nc_hex
    read -r bc_off nc_off <<< "$ext_meta"
    if [[ ! "$bc_off" =~ ^[0-9]+$ ]] || [[ ! "$nc_off" =~ ^[0-9]+$ ]]; then
        echo "invalid extension DER offsets" >&2
        return 1
    fi

    # 3) Exact byte-for-byte DER hex match for BasicConstraints: SEQUENCE { BOOLEAN TRUE, INTEGER 0 }
    local expected_bc_hex="30060101ff020100"
    bc_hex=$("$OPENSSL" asn1parse -in "$tmp" -strparse "$bc_off" -noout -out - 2>/dev/null | od -An -tx1 | tr -d '[:space:]')
    if [ "$bc_hex" != "$expected_bc_hex" ]; then
        echo "basicConstraints DER bytes mismatch: got $bc_hex" >&2
        return 1
    fi

    # 4) Exact byte-for-byte DER hex match for NameConstraints:
    #    Permitted: [DNS:localhost]
    #    Excluded:  [IP:0.0.0.0/0.0.0.0, IP:::/::]
    local expected_nc_hex="3041a00d300b82096c6f63616c686f7374a130300a87080000000000000000302287200000000000000000000000000000000000000000000000000000000000000000"
    nc_hex=$("$OPENSSL" asn1parse -in "$tmp" -strparse "$nc_off" -noout -out - 2>/dev/null | od -An -tx1 | tr -d '[:space:]')
    if [ "$nc_hex" != "$expected_nc_hex" ]; then
        echo "nameConstraints DER bytes mismatch" >&2
        return 1
    fi
    return 0
}

install_trusted_ca_from_stdin() {
    umask 077
    local tmp
    tmp=$(mktemp /tmp/localman-ca-verify.XXXXXX)
    trap 'rm -f "$tmp"' EXIT

    # Read up to 64KiB + 1 byte to reject oversized input
    head -c 65537 > "$tmp"
    verify_ca_pem_file "$tmp"

    install -o root -g root -m 0644 "$tmp" "$CA_DST"
    rm -f "$tmp"
    trap - EXIT
    exec "$UPDATE_CA"
}

install_site_cert_from_stdin() {
    local domain="$1"
    validate_localhost_domain "$domain"
    if [ -L "$CA_DST" ] || [ ! -f "$CA_DST" ] || [ "$(stat -c %u "$CA_DST")" -ne 0 ]; then
        echo "trusted LocalMan CA not installed" >&2
        exit 1
    fi

    umask 077
    local raw cert_tmp key_tmp
    raw=$(mktemp /tmp/localman-site-tls.XXXXXX)
    cert_tmp=$(mktemp /tmp/localman-site-cert.XXXXXX)
    key_tmp=$(mktemp /tmp/localman-site-key.XXXXXX)
    trap 'rm -f "$raw" "$cert_tmp" "$key_tmp"' EXIT

    head -c 131073 > "$raw"
    local sz
    sz=$(wc -c < "$raw" | tr -d '[:space:]')
    if [ "$sz" -eq 0 ] || [ "$sz" -gt 131072 ]; then
        echo "invalid site TLS bundle size" >&2
        exit 1
    fi

    awk '/^-----BEGIN CERTIFICATE-----$/{f=1} f{print} /^-----END CERTIFICATE-----$/{f=0}' "$raw" > "$cert_tmp"
    awk '/^-----BEGIN (PRIVATE KEY|EC PRIVATE KEY|RSA PRIVATE KEY)-----$/{f=1} f{print} /^-----END (PRIVATE KEY|EC PRIVATE KEY|RSA PRIVATE KEY)-----$/{f=0}' "$raw" > "$key_tmp"

    # Verify cert is signed ONLY by root-owned LocalMan CA (no system store fallback) and matches the requested domain
    if ! "$OPENSSL" verify -no-CApath -no-CAstore -CAfile "$CA_DST" -verify_hostname "$domain" "$cert_tmp" >/dev/null 2>&1; then
        echo "site certificate failed verification against LocalMan CA for $domain" >&2
        exit 1
    fi
    # Verify private key corresponds to the certificate public key
    local pub_cert pub_key
    pub_cert=$("$OPENSSL" x509 -in "$cert_tmp" -pubkey -noout 2>/dev/null)
    pub_key=$("$OPENSSL" pkey -in "$key_tmp" -pubout 2>/dev/null)
    if [ -z "$pub_cert" ] || [ "$pub_cert" != "$pub_key" ]; then
        echo "private key does not match site certificate" >&2
        exit 1
    fi

    if [ -L "$ROOT_TLS_DIR" ]; then
        echo "refusing symlink ROOT_TLS_DIR" >&2
        exit 1
    fi
    install -d -o root -g root -m 0700 "$ROOT_TLS_DIR"
    install -o root -g root -m 0644 "$cert_tmp" "$ROOT_TLS_DIR/${domain}.pem"
    install -o root -g root -m 0600 "$key_tmp" "$ROOT_TLS_DIR/${domain}.key"
    rm -f "$raw" "$cert_tmp" "$key_tmp"
    trap - EXIT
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
        [ "$#" -eq 7 ] || exit 1
        id="$2"
        ptype="$3"
        domain="$4"
        app_port="$5"
        work_dir_arg="$6"
        https_port="$7"

        validate_id "$id"
        validate_localhost_domain "$domain"
        case "$ptype" in
            php)
                [ "$app_port" = "80" ] || { echo "php port must be 80" >&2; exit 1; }
                work_dir=$(validate_work_dir "$work_dir_arg")
                ;;
            python|nextjs)
                if [[ ! "$app_port" =~ ^[0-9]{4,5}$ ]] || [ "$app_port" -lt 1024 ] || [ "$app_port" -gt 65535 ]; then
                    echo "invalid proxy port" >&2
                    exit 1
                fi
                work_dir=""
                ;;
            *)
                echo "invalid project type" >&2
                exit 1
                ;;
        esac
        if [[ ! "$https_port" =~ ^[0-9]{1,5}$ ]]; then
            echo "invalid https_port" >&2
            exit 1
        fi
        if [ "$https_port" -ne 0 ] && [ "$https_port" -ne 443 ] && { [ "$https_port" -lt 1024 ] || [ "$https_port" -gt 65535 ]; }; then
            echo "invalid https_port range" >&2
            exit 1
        fi

        conf_path="$SITES_AVAIL/${id}.conf"
        enable_path="$SITES_ENAB/${id}.conf"
        if [ -L "$conf_path" ]; then
            echo "refusing symlink conf path" >&2
            exit 1
        fi

        umask 022
        tmp=$(mktemp "$SITES_AVAIL/.localman-site.XXXXXX")
        backup=""
        trap 'rm -f "$tmp" "$backup"' EXIT
        render_vhost_block 80 "$id" "$ptype" "$domain" "$app_port" "$work_dir" 0 > "$tmp"
        if [ "$https_port" -ne 0 ]; then
            printf '\n' >> "$tmp"
            render_vhost_block "$https_port" "$id" "$ptype" "$domain" "$app_port" "$work_dir" 1 >> "$tmp"
        fi
        chmod 0644 "$tmp"
        chown root:root "$tmp"

        if [ -f "$conf_path" ]; then
            backup=$(mktemp "$SITES_AVAIL/.localman-bak.XXXXXX")
            cp -p "$conf_path" "$backup"
        fi
        mv -f "$tmp" "$conf_path"
        ln -sfn "$conf_path" "$enable_path"

        if ! "$APACHE2CTL" configtest >/dev/null 2>&1; then
            if [ -n "$backup" ] && [ -f "$backup" ]; then
                mv -f "$backup" "$conf_path"
            else
                rm -f -- "$conf_path" "$enable_path"
            fi
            echo "apache2ctl configtest failed" >&2
            exit 1
        fi
        [ -n "$backup" ] && rm -f "$backup"
        trap - EXIT
        exec "$SYSTEMCTL" reload apache2
        ;;
    remove-site)
        [ "$#" -eq 2 ] || exit 1
        validate_id "$2"
        rm -f -- "$SITES_AVAIL/${2}.conf" "$SITES_ENAB/${2}.conf"
        exec "$SYSTEMCTL" reload apache2
        ;;
    hosts)
        [ "$#" -eq 3 ] || exit 1
        update_hosts_entry "$2" "$3"
        ;;
    trust-ca)
        [ "$#" -eq 1 ] || exit 1
        install_trusted_ca_from_stdin
        ;;
    install-site-cert)
        [ "$#" -eq 2 ] || exit 1
        install_site_cert_from_stdin "$2"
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
    -e "s|__OPENSSL__|$OPENSSL|g" \
    -e "s|__APACHE2CTL__|$APACHE2CTL|g" \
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
