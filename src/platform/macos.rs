//! macOS: Homebrew(httpd·mariadb·postgresql), brew services, ps.
//!
//! Apache는 Homebrew httpd를 쓴다. 80포트를 열어야 하므로 `sudo apachectl`로 띄우고,
//! 설정 파일은 Homebrew prefix 아래(사용자 소유)라 쓰기에는 sudo가 필요 없다.
//! MariaDB/PostgreSQL은 사용자 권한의 `brew services`로 돌린다.

use super::ServiceStatus;
use super::macos_mysql;
use crate::i18n::{tr, trf};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Homebrew 설치 위치. Apple Silicon은 /opt/homebrew, Intel은 /usr/local.
fn brew_prefix() -> &'static str {
    static PREFIX: OnceLock<String> = OnceLock::new();
    PREFIX.get_or_init(|| {
        if Path::new("/opt/homebrew/bin/brew").exists() {
            "/opt/homebrew".to_string()
        } else {
            "/usr/local".to_string()
        }
    })
}

fn brew() -> Command {
    let mut cmd = Command::new(format!("{}/bin/brew", brew_prefix()));
    // GUI 작업 스레드가 brew의 자동 업데이트·대화형 질문에 붙잡히지 않게 한다.
    cmd.env("HOMEBREW_NO_AUTO_UPDATE", "1").env("NONINTERACTIVE", "1");
    cmd
}

/// formula 가 설치돼 있는지 — Cellar 폴더만 본다.
/// `brew list` 는 한 번에 1초 넘게 걸려 화면 갱신마다 부르기엔 느리다.
fn brew_installed(formula: &str) -> bool {
    fs::read_dir(format!("{}/Cellar/{formula}", brew_prefix()))
        .map(|mut rd| rd.next().is_some())
        .unwrap_or(false)
}

/// 설치된 postgresql@N 중 가장 높은 버전. 없으면 설치할 기본 버전.
fn postgres_formula() -> String {
    fs::read_dir(format!("{}/Cellar", brew_prefix()))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name().to_str()?.strip_prefix("postgresql@")?.parse::<u32>().ok()
        })
        .max()
        .map(|v| format!("postgresql@{v}"))
        .unwrap_or_else(|| "postgresql@17".to_string())
}

/// UI의 서비스 이름(리눅스 패키지명 기준)을 Homebrew formula로 바꾼다.
/// 고정된 목록만 허용해 임의 formula를 설치하지 못하게 한다.
fn formula_for(service: &str) -> Option<String> {
    match service {
        "apache2" => Some("httpd".to_string()),
        "mariadb" => Some("mariadb".to_string()),
        "postgresql" => Some(postgres_formula()),
        _ => None,
    }
}

pub(crate) const PRIVILEGED_HELPER: &str = "/Library/PrivilegedHelperTools/com.eond.localman-helper";

fn apachectl() -> String {
    format!("{}/bin/apachectl", brew_prefix())
}

// ── 서비스 ─────────────────────────────────────────────────────────────

fn httpd_running() -> bool {
    // /usr/sbin/httpd(시스템 기본 Apache)는 제외하고 Homebrew httpd만 본다.
    Command::new("pgrep")
        .args(["-f", "(opt|Cellar)/httpd/.*bin/httpd"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn get_service_status(name: &str) -> ServiceStatus {
    let Some(formula) = formula_for(name) else {
        return ServiceStatus::Unknown;
    };
    if name == "apache2" {
        if !Path::new(&format!("{}/bin/httpd", brew_prefix())).exists() {
            return ServiceStatus::NotInstalled;
        }
        return if httpd_running() { ServiceStatus::Running } else { ServiceStatus::Stopped };
    }
    if name == "mariadb" && !brew_installed(&formula) {
        // Homebrew MariaDB 가 없으면 앱이 설치한 MySQL 8.4 LTS 를 쓴다
        return if !macos_mysql::installed() {
            ServiceStatus::NotInstalled
        } else if macos_mysql::running() {
            ServiceStatus::Running
        } else {
            ServiceStatus::Stopped
        };
    }
    if !brew_installed(&formula) {
        return ServiceStatus::NotInstalled;
    }
    // `brew services info` 는 1초 넘게 걸린다 — 그 formula 의 서버 프로세스가 있는지만 본다
    let running = Command::new("pgrep")
        .args(["-f", &format!("/(opt|Cellar)/{formula}/(.*/)?bin/")])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if running { ServiceStatus::Running } else { ServiceStatus::Stopped }
}

pub fn install_service(service: &str) -> Result<(), String> {
    let formula = formula_for(service)
        .ok_or_else(|| trf("설치할 수 있는 서비스가 아닙니다: {0}", &[&service]))?;
    if service == "mariadb" {
        // Intel 맥 등 Homebrew 가 미리 빌드한 MariaDB 를 주지 않는 환경에서도 되도록
        // 공식 MySQL 8.4 LTS 바이너리를 앱 전용 폴더에 설치한다
        return macos_mysql::install().map(|m| eprintln!("[localman] {m}"));
    }
    let output = brew()
        .args(["install", &formula])
        .output()
        .map_err(|e| format!("{}\n{}", trf("brew 실행 실패: {0}", &[&e]), tr("Homebrew가 설치돼 있는지 확인하세요.")))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).to_string());
    }
    if service == "apache2" {
        ensure_httpd_base()?;
    }
    Ok(())
}

/// Apache 에 연결할 PHP 모듈 (모듈 이름, 경로).
/// Homebrew php 가 있으면 그것을, 없으면 MAMP 에 든 가장 높은 PHP 의 모듈을 쓴다.
/// (Intel 맥은 Homebrew 가 php 를 미리 빌드해 주지 않는다. MAMP 모듈도 prefork·x86_64 로 같다)
pub fn php_module() -> Option<(String, String)> {
    let brew = format!("{}/opt/php/lib/httpd/modules/libphp.so", brew_prefix());
    if Path::new(&brew).exists() {
        return Some(("php_module".into(), brew));
    }
    let mut versions: Vec<(Vec<u32>, PathBuf)> = fs::read_dir("/Applications/MAMP/bin/php")
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let ver: Vec<u32> = name.strip_prefix("php")?.split('.').filter_map(|x| x.parse().ok()).collect();
            (!ver.is_empty()).then(|| (ver, e.path()))
        })
        .collect();
    versions.sort();
    let (ver, dir) = versions.pop()?;
    let (module, file) = match ver[0] {
        8.. => ("php_module", "libphp.so"),
        7 => ("php7_module", "libphp7.so"),
        _ => ("php5_module", "libphp5.so"),
    };
    let path = dir.join("modules").join(file);
    path.exists().then(|| (module.to_string(), path.to_string_lossy().to_string()))
}

/// MAMP PHP 모듈이 @rpath 로 찾는 라이브러리(libzip 등)는 MAMP 의 Apache 만 찾을 수 있다.
/// 같은 이름(install name)의 라이브러리를 LoadFile 로 먼저 올려 두면 dyld 가 그것을 쓴다.
fn php_preloads(module_path: &str) -> Vec<String> {
    if !module_path.starts_with("/Applications/MAMP/") {
        return Vec::new();
    }
    let out = Command::new("otool").args(["-L", module_path]).output();
    let Ok(out) = out else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().strip_prefix("@rpath/")?.split_whitespace().next().map(str::to_string))
        .map(|name| format!("/Applications/MAMP/Library/lib/{name}"))
        .filter(|p| Path::new(p).exists())
        .collect()
}

/// Apache 에서 PHP 를 돌릴 모듈이 있는지
pub fn php_module_ready() -> bool {
    php_module().is_some()
}

pub fn install_tool(key: &str) -> Result<String, String> {
    let formula = match key {
        "python" => "python",
        "php" => "php",
        "rsync" => "rsync",
        _ => return Err(trf("설치할 수 있는 도구가 아닙니다: {0}", &[&key])),
    };
    let out = brew()
        .args(["install", formula])
        .output()
        .map_err(|e| format!("{}\n{}", trf("brew 실행 실패: {0}", &[&e]), tr("Homebrew가 설치돼 있는지 확인하세요.")))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    if key == "php" && Path::new(&format!("{}/etc/httpd/httpd.conf", brew_prefix())).exists() {
        // httpd.conf 의 localman 블록에 mod_php 를 연결하고 반영한다
        ensure_httpd_base()?;
        reload_httpd();
    }
    Ok(trf("{0} 완료", &[&format!("brew install {formula}")]))
}

pub fn toggle_service(name: &str, start: bool) -> Result<(), String> {
    let action = if start { "start" } else { "stop" };
    eprintln!("[localman] 서비스 {action}: {name}");
    let formula = formula_for(name).ok_or_else(|| trf("알 수 없는 서비스: {0}", &[&name]))?;

    if name == "mariadb" && !brew_installed(&formula) {
        return if start { macos_mysql::start() } else { macos_mysql::stop() };
    }
    let output = if name == "apache2" {
        if start {
            ensure_httpd_base()?;
            crate::domain::apache::sync_vhosts();
        }
        // macOS 10.14+에서는 사용자 권한으로도 80/443 포트를 열 수 있어 root 없이 실행한다.
        Command::new(apachectl()).arg(action).output()
    } else {
        brew().args(["services", action, &formula]).output()
    }
    .map_err(|e| e.to_string())?;

    if output.status.success() {
        eprintln!("[localman] 서비스 {action} 완료: {name}");
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&output.stderr).to_string();
        eprintln!("[localman] 서비스 {action} 실패: {err}");
        if err.contains("password is required") {
            return Err(tr("권한이 없습니다. scripts/macos/install-sudoers.sh 를 실행하십시오.").into());
        }
        Err(err)
    }
}

// ── Apache (Homebrew httpd) ────────────────────────────────────────────

fn httpd_conf_dir() -> PathBuf {
    PathBuf::from(format!("{}/etc/httpd", brew_prefix()))
}

fn sites_dir() -> PathBuf {
    httpd_conf_dir().join("localman")
}

fn apache_log_dir() -> String {
    format!("{}/var/log/httpd", brew_prefix())
}

/// 프로젝트별 에러 로그 경로. vhost의 `ErrorLog ${APACHE_LOG_DIR}/{id}.error.log`와 일치한다.
pub fn error_log_path(id: &str) -> String {
    format!("{}/{id}.error.log", apache_log_dir())
}

/// 경로가 허용된 Apache 에러 로그 디렉토리 내부의 `{id}.error.log` 정규 파일이면 `id`를 돌려준다.
pub(crate) fn apache_error_log_id(path: &str) -> Option<String> {
    let p = Path::new(path);
    if fs::symlink_metadata(p).ok().is_some_and(|m| m.file_type().is_symlink()) {
        return None;
    }
    let fname = p.file_name()?.to_str()?;
    let id = fname.strip_suffix(".error.log")?;
    if !super::is_valid_site_id(id) {
        return None;
    }
    let parent = p.parent()?;
    let expected = PathBuf::from(apache_log_dir());
    let parent_real = fs::canonicalize(parent).ok()?;
    let expected_real = fs::canonicalize(&expected).ok()?;
    if parent_real == expected_real {
        Some(id.to_string())
    } else {
        None
    }
}

const BLOCK_BEGIN: &str = "# >>> localman (자동 생성 — 이 블록은 수정하지 마세요)";
const BLOCK_END: &str = "# <<< localman";

/// Homebrew 기본 httpd.conf를 localman이 쓸 수 있게 맞춘다. 여러 번 불러도 결과가 같다.
///
/// - Listen 8080 → 80 (리눅스와 같은 http://*.localhost 주소)
/// - User/Group을 현재 사용자로: 기본값 _www 는 홈 디렉토리의 프로젝트를 읽지 못해 403이 난다
/// - proxy·proxy_http·proxy_wstunnel·rewrite 모듈 활성화
/// - `${APACHE_LOG_DIR}` 정의: vhost 설정을 리눅스와 똑같이 쓰기 위해
/// - PHP가 설치돼 있으면 mod_php 연결
/// - localman/*.conf Include
fn ensure_httpd_base() -> Result<(), String> {
    let conf_path = httpd_conf_dir().join("httpd.conf");
    let original = match fs::read_to_string(&conf_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(tr("Apache(httpd)가 설치돼 있지 않습니다. 서비스 탭에서 Apache2를 설치한 뒤 다시 시도하세요.").into());
        }
        Err(e) => return Err(trf("httpd.conf를 읽을 수 없습니다 ({0}): {1}", &[&conf_path.display(), &e])),
    };
    let user = std::env::var("USER").unwrap_or_else(|_| "nobody".into());

    let modules = [
        "proxy_module", "proxy_http_module", "proxy_wstunnel_module", "rewrite_module",
        // https: ssl 과 그 세션 캐시, X-Forwarded-Proto 를 붙일 headers
        "ssl_module", "socache_shmcb_module", "headers_module",
        // vhost 의 `Require local` (같은 와이파이의 다른 기기 차단)
        "authz_host_module",
    ];
    let mut lines: Vec<String> = Vec::new();
    let mut in_block = false;
    for line in original.lines() {
        if line == BLOCK_BEGIN {
            in_block = true;
            continue;
        }
        if in_block {
            if line == BLOCK_END {
                in_block = false;
            }
            continue;
        }
        let t = line.trim_start();
        let replaced = if t.starts_with("Listen ") {
            "Listen 80".to_string()
        } else if t.starts_with("User ") {
            format!("User {user}")
        } else if t.starts_with("Group ") {
            "Group staff".to_string()
        } else if let Some(rest) = t.strip_prefix("#LoadModule ") {
            if modules.iter().any(|m| rest.starts_with(&format!("{m} "))) {
                format!("LoadModule {rest}")
            } else {
                line.to_string()
            }
        } else {
            line.to_string()
        };
        lines.push(replaced);
    }

    let mut block = vec![
        BLOCK_BEGIN.to_string(),
        format!("Define APACHE_LOG_DIR {}", apache_log_dir()),
        "ServerName localhost".to_string(),
        format!("Listen {}", crate::domain::apache::https_port()),
    ];
    if let Some((module, path)) = php_module() {
        for lib in php_preloads(&path) {
            block.push(format!("LoadFile \"{lib}\""));
        }
        block.push(format!("LoadModule {module} \"{path}\""));
        // MAMP 의 php.ini 는 DB 소켓을 MAMP MySQL 로 고정한다. MAMP 파일은 건드리지 않고
        // 여기서 로컬맨 DB 서버(/tmp/mysql.sock) 쪽으로 덮어써 'localhost' 접속이 되게 한다.
        block.push(format!(
            "<IfModule {module}>\n    php_admin_value mysqli.default_socket {sock}\n    php_admin_value pdo_mysql.default_socket {sock}\n</IfModule>",
            sock = macos_mysql::SOCKET
        ));
        block.push("<FilesMatch \\.php$>\n    SetHandler application/x-httpd-php\n</FilesMatch>".to_string());
        block.push("DirectoryIndex index.php index.html".to_string());
    }
    block.push(format!("IncludeOptional {}/*.conf", sites_dir().display()));
    block.push(BLOCK_END.to_string());

    let updated = format!("{}\n\n{}\n", lines.join("\n").trim_end(), block.join("\n"));
    if updated != original {
        fs::write(&conf_path, updated).map_err(|e| trf("{0} 쓰기 실패: {1}", &[&"httpd.conf", &e]))?;
        eprintln!("[localman] httpd.conf 갱신: {}", conf_path.display());
    }
    fs::create_dir_all(sites_dir()).map_err(|e| trf("vhost 디렉토리 생성 실패: {0}", &[&e]))?;
    fs::create_dir_all(apache_log_dir()).ok();
    Ok(())
}

pub fn reload_web_server() {
    reload_httpd();
}

fn reload_httpd() {
    if !httpd_running() {
        return;
    }
    let r = Command::new(apachectl()).arg("graceful").output();
    if let Ok(o) = r {
        if !o.status.success() {
            eprintln!("[localman] httpd reload 실패: {}", String::from_utf8_lossy(&o.stderr));
        }
    }
}

/// 맥에서는 ensure_httpd_base가 필요한 모듈을 한꺼번에 켠다.
pub fn ensure_proxy_module(_need_ws: bool) -> Result<(), String> {
    ensure_httpd_base()
}

/// https 에 필요한 모듈은 ensure_httpd_base 가 함께 켠다.
pub fn ensure_ssl_module() -> Result<(), String> {
    ensure_httpd_base()
}

pub fn write_site(p: &crate::domain::project::VhostProject, conf: &str, _https_port: u16) -> Result<(), String> {
    let id = p.id.as_str();
    if !super::is_valid_site_id(id) {
        return Err(format!("invalid site id: {id}"));
    }
    ensure_httpd_base()?;
    let path = sites_dir().join(format!("{id}.conf"));
    eprintln!("[localman] vhost 파일 작성: {}", path.display());
    let previous = fs::read(&path).ok();
    fs::write(&path, conf).map_err(|e| trf("vhost 파일 쓰기 실패: {0}", &[&e]))?;
    // 설정이 틀리면 Apache 가 다시 켜지지 않는다 — 검사해서 틀리면 원래대로 돌리고 알린다
    if let Ok(o) = Command::new(format!("{}/bin/httpd", brew_prefix())).arg("-t").output() {
        if !o.status.success() {
            match previous {
                Some(old) => { let _ = fs::write(&path, old); }
                None => { let _ = fs::remove_file(&path); }
            }
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            return Err(trf("Apache 설정 검사 실패 — 저장하지 않았습니다: {0}", &[&err]));
        }
    }
    reload_httpd();
    Ok(())
}

pub fn remove_site(id: &str) -> Result<(), String> {
    if !super::is_valid_site_id(id) {
        return Err(format!("invalid site id: {id}"));
    }
    let path = sites_dir().join(format!("{id}.conf"));
    if path.exists() {
        fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    reload_httpd();
    Ok(())
}

// ── 로컬 인증기관 신뢰 (키체인) ──────────────────────────────────────────

/// 인증서 자체를 검증해 본다. 신뢰된 루트로 이어지면 성공한다.
pub fn ca_trusted(ca: &Path) -> bool {
    Command::new("security")
        .args(["verify-cert", "-c"])
        .arg(ca)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// 로그인 키체인에 루트로 신뢰 등록한다. macOS 가 암호 확인 창을 띄운다(sudo 불필요).
/// 사파리·크롬은 키체인을 쓰고, 파이어폭스도 기본 설정에서 키체인 루트를 신뢰한다.
pub fn trust_ca(ca: &Path) -> Result<String, String> {
    let keychain = dirs::home_dir().unwrap_or_default().join("Library/Keychains/login.keychain-db");
    let out = Command::new("security")
        .args(["add-trusted-cert", "-r", "trustRoot", "-k"])
        .arg(&keychain)
        .arg(ca)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(format!("✓ {}", tr("키체인에 인증기관 등록")))
    } else {
        Err(trf(
            "키체인 등록이 취소됐거나 실패했습니다: {0}",
            &[&String::from_utf8_lossy(&out.stderr).trim()],
        ))
    }
}

// ── 프로세스 (ps) ──────────────────────────────────────────────────────

/// `ps` 로 (pgid, starttime) 을 읽는다.
///
/// 맥에는 /proc 가 없다. 시작 시각(lstart)은 초 단위 문자열이라 그대로 해시해
/// PID 재사용을 가려내는 값으로 쓴다. running.json 에 저장되므로 빌드마다
/// 값이 달라지지 않는 FNV-1a 를 쓴다.
pub fn proc_stat_fields(pid: u32) -> Option<(u32, u64)> {
    let out = Command::new("ps")
        .args(["-o", "pgid=,lstart=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let s = s.trim();
    let (pgid, lstart) = s.split_once(char::is_whitespace)?;
    let pgid = pgid.parse().ok()?;
    let hash = lstart
        .trim()
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    Some((pgid, hash))
}

/// 프로세스가 존재하고 좀비가 아닌지 확인한다.
pub fn process_alive(pid: u32) -> bool {
    Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .map(|o| {
            let stat = String::from_utf8_lossy(&o.stdout);
            let stat = stat.trim();
            !stat.is_empty() && !stat.starts_with('Z')
        })
        .unwrap_or(false)
}

// ── 데스크톱 ──────────────────────────────────────────────────────────

/// Finder·Dock 으로 실행한 앱은 PATH 가 `/usr/bin:/bin:/usr/sbin:/sbin` 뿐이라
/// brew·psql·npm·node 를 찾지 못한다. 로그인 셸의 PATH 를 가져오고,
/// keg-only 라 링크되지 않는 클라이언트(postgresql@N, mysql-client) 경로를 덧붙인다.
///
/// 터미널에서 띄운 경우(Claude Code 가 `--mcp` 로 띄울 때 포함)는 PATH 를 이미 셸에서 물려받았으므로
/// 대화형 셸을 띄우지 않는다. `zsh -i` 는 물려받은 터미널의 전면 프로세스 그룹을 가져가고 돌려주지 않아
/// 부모(claude)가 `suspended (tty input)` 으로 멈춘다 (2026-10-09).
pub fn init_env() {
    let has_tty = std::fs::File::open("/dev/tty").is_ok();
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let login_path = if has_tty {
        None
    } else {
        login_shell_path(&shell)
    };
    let mut paths: Vec<String> = login_path.unwrap_or_else(|| {
        std::env::var("PATH").unwrap_or_default().split(':').map(String::from).collect()
    });

    // 앱이 설치한 MySQL 클라이언트를 가장 먼저 찾게 한다 (서버와 같은 판)
    let mysql_bin = macos_mysql::bin_dir().to_string_lossy().to_string();
    if macos_mysql::installed() && !paths.contains(&mysql_bin) {
        paths.insert(0, mysql_bin);
    }
    let prefix = brew_prefix();
    let mut extra = vec![format!("{prefix}/bin"), format!("{prefix}/sbin")];
    extra.push(format!("{prefix}/opt/{}/bin", postgres_formula()));
    extra.push(format!("{prefix}/opt/mysql-client/bin"));
    for p in extra {
        if Path::new(&p).is_dir() && !paths.contains(&p) {
            paths.push(p);
        }
    }
    // SAFETY: main 시작 직후, 다른 스레드가 생기기 전에 한 번만 호출된다.
    unsafe { std::env::set_var("PATH", paths.join(":")) };
}

/// 로그인 셸의 PATH. 터미널이 없는 상태(Finder·Dock 실행)에서만 부른다.
fn login_shell_path(shell: &str) -> Option<Vec<String>> {
    Command::new(shell)
        // -i: nvm 등은 .zshrc 에서 PATH 를 잡으므로 대화형 설정까지 읽는다
        .args(["-ilc", "printf '__LM__%s__LM__' \"$PATH\""])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout).to_string();
            let start = s.find("__LM__")? + 6;
            let end = s[start..].find("__LM__")? + start;
            Some(s[start..end].split(':').map(String::from).collect())
        })
}

/// OS 가 다크 모드인지 (시스템 설정 > 화면 모드)
pub fn system_prefers_dark() -> bool {
    Command::new("defaults")
        .args(["read", "-g", "AppleInterfaceStyle"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "Dark")
        .unwrap_or(false)
}

/// 서비스 탭에 보일 DB 서버 이름 (Homebrew MariaDB 가 없으면 앱이 설치한 MySQL)
/// 옮겨 온 사용자의 mysql_native_password 해시를 쓸 수 있게 한다.
/// 앱이 설치한 MySQL 은 그 옵션을 켠 채로 다시 띄운다 (Homebrew MariaDB 는 처음부터 지원).
pub fn enable_native_password() -> Result<(), String> {
    if brew_installed("mariadb") || !macos_mysql::installed() {
        return Ok(());
    }
    if macos_mysql::running() {
        macos_mysql::stop()?;
    }
    macos_mysql::start()
}

/// 로그인할 때 LocalMan 을 띄운다 — ~/Library/LaunchAgents 의 plist
pub fn set_launch_at_login(on: bool) -> Result<(), String> {
    let path = dirs::home_dir()
        .ok_or_else(|| tr("홈 디렉토리를 찾을 수 없습니다").to_string())?
        .join("Library/LaunchAgents/com.eond.localman.plist");
    if !on {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    // .app 안에서 실행 중이면 앱 묶음을 연다 (Dock·메뉴 막대가 정상으로 잡힌다)
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let app = exe.ancestors().find(|p| p.extension().is_some_and(|x| x == "app")).map(Path::to_path_buf);
    let args = match &app {
        Some(a) => format!("<string>/usr/bin/open</string><string>-a</string><string>{}</string>", xml_escape(&a.to_string_lossy())),
        None => format!("<string>{}</string>", xml_escape(&exe.to_string_lossy())),
    };
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\"><dict>\n\
         <key>Label</key><string>com.eond.localman</string>\n\
         <key>ProgramArguments</key><array>{args}</array>\n\
         <key>RunAtLoad</key><true/>\n\
         </dict></plist>\n"
    );
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    crate::domain::write_atomic(&path, plist.as_bytes())
}

pub fn launch_at_login() -> bool {
    dirs::home_dir().is_some_and(|h| h.join("Library/LaunchAgents/com.eond.localman.plist").exists())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn db_service_label() -> &'static str {
    if brew_installed("mariadb") { "MariaDB" } else { "MySQL" }
}

/// OS 화면 언어 (예: "ko-KR"). 시스템 설정 > 일반 > 언어 및 지역의 첫 번째 언어.
pub fn system_language() -> String {
    Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().trim_matches(|c| c == '"' || c == ',' || c == '(' || c == ')').to_string())
                .find(|l| !l.is_empty())
        })
        .unwrap_or_default()
}

/// 기본 브라우저로 http/https URL만 연다.
pub fn open_url(url: &str) {
    if !super::is_allowed_http_url(url) {
        eprintln!("[localman] 차단된 URL 스킴: {url}");
        return;
    }
    let _ = Command::new("open").args(["-u", url]).spawn();
}

/// 존재하는 로컬 파일 또는 폴더를 기본 앱/Finder로 연다.
pub fn open_local_path(path: &Path) {
    let Ok(canon) = fs::canonicalize(path) else {
        return;
    };
    let _ = Command::new("open").arg(canon).spawn();
}

/// 중복 실행 방지: 잠금 파일에 flock. 프로세스가 끝나면 커널이 자동으로 푼다.
/// (맥에는 리눅스의 abstract unix socket 이 없다)
pub fn acquire_single_instance() -> bool {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;

    let mut path = dirs::data_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    path.push("localman");
    let _ = fs::create_dir_all(&path);
    path.push("localman.lock");
    let Ok(file) = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path) else {
        return true;
    };
    if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
        // drop되면 잠금이 풀리므로 프로세스 수명 동안 유지
        std::mem::forget(file);
        true
    } else {
        false
    }
}



