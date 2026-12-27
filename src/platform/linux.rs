//! 데비안/우분투 계열 리눅스: systemd, apt, a2enmod, /etc/apache2, /proc.

use super::ServiceStatus;
use crate::i18n::{tr, trf};
use std::fs;
use std::path::Path;
use std::process::Command;

// ── 서비스 (systemd / apt) ─────────────────────────────────────────────

/// `is-active`의 종료 코드만으로는 미설치와 다른 오류를 구별할 수 없으므로 유닛 파일을 확인한다.
fn unit_exists(name: &str) -> bool {
    let unit_name = format!("{name}.service");

    Command::new("systemctl")
        .args(["cat", &unit_name])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

pub fn get_service_status(name: &str) -> ServiceStatus {
    let output = Command::new("systemctl")
        .args(["is-active", name])
        .output();

    match output {
        Ok(out) => {
            let status = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if status == "active" {
                ServiceStatus::Running
            } else if !unit_exists(name) {
                // 종료 코드 4는 미설치와 다른 실패에도 같으므로, 유닛 파일 부재만 미설치로 표시한다.
                ServiceStatus::NotInstalled
            } else {
                ServiceStatus::Stopped
            }
        }
        Err(_) => ServiceStatus::Unknown,
    }
}

/// 서비스별 패키지를 고정해 UI나 외부 입력으로 임의 패키지를 root 권한으로 설치하지 못하게 한다.
pub fn install_package_for(service: &str) -> Option<&'static str> {
    match service {
        "postgresql" => Some("postgresql"),
        "mariadb" => Some("mariadb-server"),
        "apache2" => Some("apache2"),
        _ => None,
    }
}

pub(crate) const PRIVILEGED_HELPER: &str = "/usr/local/libexec/localman-helper";

pub fn install_service(service: &str) -> Result<(), String> {
    let package = install_package_for(service)
        .ok_or_else(|| trf("설치할 수 있는 서비스가 아닙니다: {0}", &[&service]))?;

    let output = super::run_privileged_helper(&["install-service", package], None)?;

    if output.status.success() {
        return Ok(());
    }

    let error = String::from_utf8_lossy(&output.stderr);
    // `sudo -n`의 권한 오류를 그대로 노출하면 사용자가 sudoers 재설치 방법을 알기 어렵다.
    if error.contains("password is required") || error.contains("a password is required") {
        return Err(tr("설치 권한이 없습니다. install-sudoers.sh 를 다시 실행하십시오.").into());
    }

    Err(error.to_string())
}

/// 개발 도구별 apt 패키지. sudoers 규칙과 정확히 같아야 하므로 고정한다.
pub fn tool_packages(key: &str) -> Option<&'static [&'static str]> {
    Some(match key {
        "python" => &["python3", "python3-venv", "python3-pip"],
        "php" => &[
            "php", "libapache2-mod-php", "php-mysql", "php-pgsql", "php-mbstring", "php-xml", "php-curl", "php-gd", "php-zip",
        ],
        "rsync" => &["rsync"],
        _ => return None,
    })
}

/// Apache 에서 PHP 를 돌릴 모듈(libapache2-mod-php)이 있는지
pub fn php_module_ready() -> bool {
    fs::read_dir("/etc/apache2/mods-available")
        .map(|rd| rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.starts_with("php") && n.ends_with(".load")
        }))
        .unwrap_or(false)
}

pub fn install_tool(key: &str) -> Result<String, String> {
    let pkgs = tool_packages(key).ok_or_else(|| trf("설치할 수 있는 도구가 아닙니다: {0}", &[&key]))?;
    let out = super::run_privileged_helper(&["install-tool", key], None)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("password is required") {
            return Err(tr("설치 권한이 없습니다. scripts/linux/install-sudoers.sh 를 다시 실행하십시오.").into());
        }
        return Err(err.trim().to_string());
    }
    if key == "php" {
        // mod_php 가 새로 켜졌으니 Apache 에 반영한다
        reload_web_server();
    }
    Ok(trf("{0} 설치 완료", &[&pkgs.join(" ")]))
}

pub fn toggle_service(name: &str, start: bool) -> Result<(), String> {
    if install_package_for(name).is_none() {
        return Err(trf("알 수 없는 서비스: {0}", &[&name]));
    }
    let action = if start { "start" } else { "stop" };
    eprintln!("[localman] 서비스 {action}: {name}");
    let output = super::run_privileged_helper(&["service", action, name], None)?;

    if output.status.success() {
        eprintln!("[localman] 서비스 {action} 완료: {name}");
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&output.stderr).to_string();
        eprintln!("[localman] 서비스 {action} 실패: {err}");
        Err(err)
    }
}

// ── Apache (sites-available / a2enmod) ─────────────────────────────────

/// Apache 로그 디렉토리. ${APACHE_LOG_DIR}는 데비안/우분투에서 이 경로로 해석된다.
const APACHE_LOG_DIR: &str = "/var/log/apache2";

/// 프로젝트별 에러 로그 경로. vhost의 `ErrorLog ${APACHE_LOG_DIR}/{id}.error.log`와 일치한다.
pub fn error_log_path(id: &str) -> String {
    format!("{APACHE_LOG_DIR}/{id}.error.log")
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
    let parent_real = fs::canonicalize(parent).ok()?;
    let expected_real = fs::canonicalize(APACHE_LOG_DIR).ok()?;
    if parent_real == expected_real {
        Some(id.to_string())
    } else {
        None
    }
}

/// 프록시에 필요한 Apache 모듈을 보장한다.
/// need_ws=true면 웹소켓 터널링(proxy_wstunnel)까지 켠다 — Next.js dev의 HMR에 필요.
pub fn ensure_proxy_module(need_ws: bool) -> Result<(), String> {
    let mut wanted = vec![("proxy_http_module", &["proxy", "proxy_http"][..])];
    if need_ws {
        // 웹소켓 터널링 + Upgrade 헤더 판별에 필요
        wanted.push(("proxy_wstunnel_module", &["proxy_wstunnel"][..]));
        wanted.push(("rewrite_module", &["rewrite"][..]));
    }
    ensure_modules(&wanted, "proxy")
}

/// https 가상호스트에 필요한 모듈 (ssl, X-Forwarded-Proto 용 headers).
/// 데비안의 ports.conf 는 ssl 모듈이 켜지면 Listen 443 을 함께 연다.
pub fn ensure_ssl_module() -> Result<(), String> {
    ensure_modules(&[("ssl_module", &["ssl"][..]), ("headers_module", &["headers"][..])], "ssl")
}

/// (`apache2ctl -M` 에 보일 모듈 이름, 꺼져 있으면 a2enmod 할 이름들)
fn ensure_modules(wanted: &[(&str, &[&str])], what: &str) -> Result<(), String> {
    let out = Command::new("apache2ctl")
        .args(["-M"])
        .output()
        .map_err(|e| e.to_string())?;
    let modules = String::from_utf8_lossy(&out.stdout);

    let needed: Vec<&str> = wanted
        .iter()
        .filter(|(loaded, _)| !modules.contains(loaded))
        .flat_map(|(_, names)| names.iter().copied())
        .collect();
    if needed.is_empty() {
        return Ok(());
    }

    eprintln!("[localman] Apache 모듈 활성화 중: {}", needed.join(" "));
    let mut args = vec!["a2enmod"];
    args.extend(needed.iter());
    let r = super::run_privileged_helper(&args, None)?;
    if !r.status.success() {
        let err = String::from_utf8_lossy(&r.stderr).to_string();
        eprintln!("[localman] a2enmod 실패: {err}");
        return Err(format!(
            "{}\n{}\nsudo a2enmod {} && sudo systemctl reload apache2",
            trf("Apache {0} 모듈 활성화 실패.", &[&what]),
            tr("터미널에서 한 번 실행 후 재시도하세요:"),
            needed.join(" ")
        ));
    }
    // 새 모듈(특히 ssl 의 Listen 443)은 reload 로 반영된다
    let reload = super::run_privileged_helper(&["service", "reload", "apache2"], None)?;
    if !reload.status.success() {
        return Err(trf("Apache reload 실패: {0}", &[&String::from_utf8_lossy(&reload.stderr)]));
    }
    Ok(())
}

pub fn reload_web_server() {
    let _ = super::run_privileged_helper(&["service", "reload", "apache2"], None);
}

// ── 로컬 인증기관 신뢰 ─────────────────────────────────────────────────

const SYSTEM_CA_PATH: &str = "/usr/local/share/ca-certificates/localman-ca.crt";

pub fn ca_trusted(ca: &Path) -> bool {
    match (fs::read(ca), fs::read(SYSTEM_CA_PATH)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// 시스템 신뢰 저장소(curl·wget·python 등)와 브라우저 NSS DB(크롬·파이어폭스)에 등록한다.
/// 리눅스 크롬·파이어폭스는 시스템 저장소를 보지 않아 따로 등록해야 한다.
pub fn trust_ca(ca: &Path) -> Result<String, String> {
    if fs::symlink_metadata(ca).map_err(|e| e.to_string())?.file_type().is_symlink() {
        return Err("refusing symlink CA file".into());
    }
    let pem = fs::read(ca).map_err(|e| e.to_string())?;
    let ca_str = ca.to_string_lossy().to_string();
    let cp = super::run_privileged_helper(&["trust-ca"], Some(&pem))?;
    if !cp.status.success() {
        return Err(format!(
            "{}\n{}",
            tr("인증기관 등록 권한이 없습니다. scripts/linux/install-sudoers.sh 를 다시 실행하십시오."),
            String::from_utf8_lossy(&cp.stderr).trim()
        ));
    }

    let home = dirs::home_dir().unwrap_or_default();
    let mut dbs = vec![home.join(".pki/nssdb")];
    if let Ok(entries) = fs::read_dir(home.join(".mozilla/firefox")) {
        dbs.extend(entries.flatten().map(|e| e.path()).filter(|p| p.join("cert9.db").exists()));
    }
    let has_certutil = Command::new("certutil").arg("-H").output().is_ok();
    if !has_certutil {
        return Ok(format!(
            "✓ {}",
            tr("시스템에 인증기관 등록 (크롬·파이어폭스에도 등록하려면 `sudo apt install libnss3-tools` 후 다시 켜세요)")
        ));
    }
    let mut browsers = 0;
    for db in dbs {
        let _ = fs::create_dir_all(&db);
        let ok = Command::new("certutil")
            .args(["-d", &format!("sql:{}", db.display()), "-A", "-t", "C,,", "-n", "LocalMan Local CA", "-i", &ca_str])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            browsers += 1;
        }
    }
    Ok(format!("✓ {}", trf("시스템과 브라우저 저장소 {0}곳에 인증기관 등록", &[&browsers])))
}

/// vhost 설정은 원문을 넘기지 않고 검증된 인자만 고정 루트 헬퍼에 전달해
/// 헬퍼 내부 템플릿으로 안전하게 생성하고 활성화한다.
pub fn write_site(p: &crate::domain::project::VhostProject, _conf: &str, https_port: u16) -> Result<(), String> {
    use crate::domain::project::ProjectType;
    crate::domain::project::validate_project(p)?;
    if !super::is_valid_site_id(&p.id) {
        return Err(format!("invalid site id: {}", p.id));
    }
    let ptype = match p.project_type {
        ProjectType::Php => "php",
        ProjectType::Python => "python",
        ProjectType::NextJs => "nextjs",
    };
    if https_port != 0 {
        let paths = crate::domain::tls::ensure_cert(&p.domain)?;
        if fs::symlink_metadata(&paths.cert).map_err(|e| e.to_string())?.file_type().is_symlink()
            || fs::symlink_metadata(&paths.key).map_err(|e| e.to_string())?.file_type().is_symlink()
        {
            return Err("refusing symlink TLS certificate or key file".into());
        }
        let mut combined = fs::read(&paths.cert).map_err(|e| e.to_string())?;
        combined.push(b'\n');
        combined.extend(fs::read(&paths.key).map_err(|e| e.to_string())?);
        let cert_out = super::run_privileged_helper(&["install-site-cert", &p.domain], Some(&combined))?;
        if !cert_out.status.success() {
            return Err(format!(
                "root TLS certificate installation failed: {}",
                String::from_utf8_lossy(&cert_out.stderr).trim()
            ));
        }
    }
    let port_s = p.port.to_string();
    let https_s = https_port.to_string();
    let work_dir = if p.project_type == ProjectType::Php { p.work_dir() } else { "-".to_string() };
    let conf_path = format!("/etc/apache2/sites-available/{}.conf", p.id);
    eprintln!("[localman] vhost 파일 작성: {conf_path}");

    let out = super::run_privileged_helper(
        &["write-site", &p.id, ptype, &p.domain, &port_s, &work_dir, &https_s],
        None,
    )?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let configtest = Command::new("apache2ctl")
            .arg("configtest")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
            .unwrap_or_default();
        return Err(trf("Apache 재적용(reload) 실패 — 저장됐지만 반영 안 됨: {0}", &[&format!("{err} {configtest}")]));
    }
    Ok(())
}

pub fn remove_site(id: &str) -> Result<(), String> {
    if !super::is_valid_site_id(id) {
        return Err(format!("invalid site id: {id}"));
    }
    let out = super::run_privileged_helper(&["remove-site", id], None)?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(())
}

// ── 프로세스 (/proc) ───────────────────────────────────────────────────

/// `/proc/<pid>/stat` 에서 (pgrp, starttime) 을 읽는다.
///
/// comm 필드는 괄호로 감싸여 있고 그 안에 공백·괄호가 들어갈 수 있어
/// 앞에서부터 자르면 깨진다. 마지막 ')' 뒤부터 파싱한다.
pub fn proc_stat_fields(pid: u32) -> Option<(u32, u64)> {
    let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = s.rfind(')')?;
    let rest = s.get(close + 2..)?; // ") S ..." 에서 state 부터
    let f: Vec<&str> = rest.split_whitespace().collect();
    // stat 필드 번호(1-based): 3=state … 5=pgrp … 22=starttime
    // rest 는 3번 필드부터이므로 index = 번호 - 3
    let pgrp = f.get(2)?.parse().ok()?;
    let starttime = f.get(19)?.parse().ok()?;
    Some((pgrp, starttime))
}

/// 프로세스가 존재하고 좀비가 아닌지 확인한다.
///
/// 회수 스레드가 wait 하기 전 잠깐 동안은 종료된 자식이 좀비로 남아
/// /proc/PID 가 계속 존재한다. 그것만 보면 이미 죽은 서버가 "실행 중"으로 표시된다.
/// (같은 프로세스인지까지 확인하려면 starttime을 함께 보는 `is_alive`를 쓸 것)
pub fn process_alive(pid: u32) -> bool {
    let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => s,
        Err(_) => return false,
    };
    // 형식: "pid (comm) state ..." — comm에 공백·괄호가 있을 수 있어 마지막 ')' 뒤부터 읽는다
    match stat.rsplit_once(')') {
        Some((_, rest)) => rest.split_whitespace().next().map(|s| s != "Z").unwrap_or(false),
        None => false,
    }
}

// ── 데스크톱 ──────────────────────────────────────────────────────────

/// GUI로 실행해도 셸과 같은 환경을 쓰도록 맞춘다. 리눅스 데스크톱은 이미 그렇다.
pub fn init_env() {}

/// OS 가 다크 모드인지. GNOME 계열은 color-scheme, 그 밖에는 GTK 테마 이름으로 짐작한다.
pub fn system_prefers_dark() -> bool {
    let get = |key: &str| {
        Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", key])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase())
            .unwrap_or_default()
    };
    get("color-scheme").contains("dark") || get("gtk-theme").contains("dark")
}

/// MariaDB 는 mysql_native_password 를 처음부터 지원한다
pub fn enable_native_password() -> Result<(), String> {
    Ok(())
}

fn autostart_file() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join("autostart/localman.desktop"))
}

/// 로그인할 때 LocalMan 을 띄운다 — ~/.config/autostart (XDG)
pub fn set_launch_at_login(on: bool) -> Result<(), String> {
    let path = autostart_file().ok_or_else(|| tr("설정 폴더를 찾을 수 없습니다").to_string())?;
    if !on {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=LocalMan\nExec=\"{}\"\nX-GNOME-Autostart-enabled=true\n",
        exe.display()
    );
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    crate::domain::write_atomic(&path, desktop.as_bytes())
}

pub fn launch_at_login() -> bool {
    autostart_file().is_some_and(|p| p.exists())
}

pub fn db_service_label() -> &'static str {
    "MariaDB"
}

/// OS 화면 언어 (LC_ALL > LC_MESSAGES > LANG)
pub fn system_language() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
        .unwrap_or_default()
}

/// 기본 브라우저로 http/https URL만 연다.
pub fn open_url(url: &str) {
    if !super::is_allowed_http_url(url) {
        eprintln!("[localman] 차단된 URL 스킴: {url}");
        return;
    }
    let _ = Command::new("xdg-open").arg(url).spawn();
}

/// 존재하는 로컬 파일 또는 폴더를 기본 앱으로 연다.
pub fn open_local_path(path: &Path) {
    let Ok(canon) = fs::canonicalize(path) else {
        return;
    };
    let _ = Command::new("xdg-open").arg(canon).spawn();
}

/// 중복 실행 방지: abstract unix socket을 잠금으로 사용 (프로세스 종료 시 커널이 자동 해제)
pub fn acquire_single_instance() -> bool {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener};

    let Ok(addr) = SocketAddr::from_abstract_name(b"localman.single-instance") else {
        return true;
    };
    match UnixListener::bind_addr(&addr) {
        Ok(listener) => {
            // drop되면 잠금이 풀리므로 프로세스 수명 동안 유지
            std::mem::forget(listener);
            true
        }
        Err(_) => false,
    }
}
