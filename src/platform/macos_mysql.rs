//! 맥: Homebrew 가 미리 빌드한 MariaDB 를 주지 않는 경우(Intel 맥 등)를 위해
//! MySQL 8.4 LTS 공식 바이너리를 앱 전용 폴더에 설치해 DB 서버로 쓴다.
//!
//! - 설치: 코드에 내장된 공식 SHA-256 핀 목록의 8.4 LTS 아카이브만 cdn.mysql.com 에서 받아 검증 후 푼다
//! - 데이터: <데이터 폴더>/mysql-data, 포트 3306, 소켓 /tmp/mysql.sock (맥 mysql 클라이언트 기본값)
//! - 처음 설치할 때 무작위 32자 root 비밀번호를 생성해 0600 권한 파일(mysql-root.pw) 및 db_credentials.json 에 저장한다

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::i18n::{tr, trf};

const SERIES: &str = "8.4";
pub const SOCKET: &str = "/tmp/mysql.sock";
const PORT: &str = "3306";

#[derive(Debug, Clone, Copy)]
struct PinnedRelease {
    version: &'static str,
    os: &'static str,
    arch: &'static str,
    sha256: &'static str,
}

/// 코드에 내장된 공식 MySQL 8.4 LTS macOS 아카이브 SHA-256 핀 목록.
/// 아카이브와 같은 출처의 체크섬 파일이나 MD5에 의존하지 않고 내장 SHA-256으로만 검증한다.
const PINNED_RELEASES: &[PinnedRelease] = &[
    PinnedRelease {
        version: "8.4.13",
        os: "macos15",
        arch: "arm64",
        sha256: "f324f8950e24d4147470bbc6a6ef0b90ef93b91d3fc74154b3d2ba085b44912a",
    },
    PinnedRelease {
        version: "8.4.11",
        os: "macos15",
        arch: "x86_64",
        sha256: "90e8aea10698d01b978f0179e72e8d5e2cbe9f9bd5771e88b0b75d7c82244d3f",
    },
];

fn data_root() -> PathBuf {
    let mut p = dirs::data_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    p.push("localman");
    p
}

pub fn home() -> PathBuf {
    data_root().join("tools").join("mysql")
}

pub fn bin_dir() -> PathBuf {
    home().join("bin")
}

fn datadir() -> PathBuf {
    data_root().join("mysql-data")
}

fn root_password_path() -> PathBuf {
    data_root().join("mysql-root.pw")
}

/// 암호학적으로 안전한 32자 무작위 비밀번호 생성.
fn generate_random_password() -> String {
    use chacha20poly1305::aead::{OsRng, rand_core::RngCore};
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    (0..32)
        .map(|_| CHARS[(OsRng.next_u32() as usize) % CHARS.len()] as char)
        .collect()
}

fn load_root_password() -> Option<String> {
    if let Ok(pw) = fs::read_to_string(root_password_path()) {
        let trimmed = pw.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    crate::domain::database::load_db_connections()
        .into_iter()
        .find(|c| c.engine == crate::domain::database::DbEngine::MariaDb && c.user == "root")
        .map(|c| c.password)
        .filter(|p| !p.is_empty())
}

pub fn installed() -> bool {
    bin_dir().join("mysqld").exists()
}

fn mysqld_args() -> Vec<String> {
    let d = data_root();
    vec![
        format!("--basedir={}", home().display()),
        format!("--datadir={}", datadir().display()),
        format!("--port={PORT}"),
        format!("--socket={SOCKET}"),
        format!("--pid-file={}", d.join("mysql.pid").display()),
        format!("--log-error={}", d.join("mysql.err").display()),
        "--bind-address=127.0.0.1".into(),
        "--mysqlx=OFF".into(),
        "--mysql-native-password=ON".into(),
    ]
}

/// 서버가 응답하는지 확인한다.
pub fn running() -> bool {
    if !installed() {
        return false;
    }
    let mut cmd = Command::new(bin_dir().join("mysqladmin"));
    cmd.args(["--socket", SOCKET, "-u", "root", "ping"]).stdin(Stdio::null());
    if let Some(pw) = load_root_password() {
        cmd.env("MYSQL_PWD", pw);
    }
    cmd.output().map(|o| o.status.success()).unwrap_or(false)
}

fn wait_until(up: bool) -> bool {
    for _ in 0..60 {
        if running() == up {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

pub fn start() -> Result<(), String> {
    if running() {
        return Ok(());
    }
    if !installed() {
        return Err(tr("MySQL이 설치돼 있지 않습니다.").into());
    }
    let args = mysqld_args();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let bin = bin_dir().join("mysqld");
    super::spawn_in_new_group(&bin.to_string_lossy(), &args, &home().to_string_lossy(), None)?;
    if wait_until(true) {
        Ok(())
    } else {
        Err(trf("MySQL이 시작되지 않았습니다. 로그: {0}", &[&data_root().join("mysql.err").display()]))
    }
}

pub fn stop() -> Result<(), String> {
    if !running() {
        return Ok(());
    }
    let mut cmd = Command::new(bin_dir().join("mysqladmin"));
    cmd.args(["--socket", SOCKET, "-u", "root", "shutdown"]);
    if let Some(pw) = load_root_password() {
        cmd.env("MYSQL_PWD", pw);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(trf(
            "MySQL 중지 실패 (root 비밀번호를 바꿨다면 데이터베이스 탭에서 중지하세요): {0}",
            &[&String::from_utf8_lossy(&out.stderr).trim()],
        ));
    }
    if wait_until(false) { Ok(()) } else { Err(tr("MySQL이 멈추지 않았습니다.").into()) }
}

/// 아키텍처에 맞는 내장 SHA-256 핀 릴리스를 선택한다.
fn pinned_release_for(rust_arch: &str) -> Result<PinnedRelease, String> {
    let arch = match rust_arch {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => return Err(format!("unsupported macOS CPU architecture for MySQL install: {other}")),
    };
    PINNED_RELEASES
        .iter()
        .copied()
        .find(|r| r.arch == arch)
        .ok_or_else(|| tr("MySQL 8.4 배포 파일을 찾지 못했습니다.").to_string())
}

/// 내려받은 MySQL 아카이브의 SHA-256 해시를 내장 기대값(64자 hex)과 엄격히 대조한다 (MD5 불허).
pub(crate) fn verify_pinned_sha256(data: &[u8], expected_sha256: &str) -> Result<(), String> {
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid pinned SHA-256 digest".into());
    }
    let actual = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(data));
    if actual == expected {
        Ok(())
    } else {
        Err("MySQL archive SHA-256 checksum mismatch".into())
    }
}

pub fn install() -> Result<String, String> {
    let rel = pinned_release_for(std::env::consts::ARCH)?;
    let file = format!("mysql-{}-{}-{}.tar.gz", rel.version, rel.os, rel.arch);
    let url = format!("https://cdn.mysql.com/Downloads/MySQL-{SERIES}/{file}");

    let tools = data_root().join("tools");
    fs::create_dir_all(&tools).map_err(|e| e.to_string())?;
    let archive = tools.join("mysql.tar.gz");
    let out = Command::new("curl")
        .args(["-fSL", "--retry", "2", "-o"])
        .arg(&archive)
        .arg(&url)
        .output()
        .map_err(|e| trf("curl 실행 실패: {0}", &[&e]))?;
    if !out.status.success() {
        let _ = fs::remove_file(&archive);
        return Err(trf("MySQL 받기 실패: {0}", &[&String::from_utf8_lossy(&out.stderr).trim()]));
    }
    let bytes = fs::read(&archive).map_err(|e| {
        let _ = fs::remove_file(&archive);
        e.to_string()
    })?;
    if let Err(e) = verify_pinned_sha256(&bytes, rel.sha256) {
        let _ = fs::remove_file(&archive);
        return Err(e);
    }
    let out = Command::new("tar").arg("-xzf").arg(&archive).arg("-C").arg(&tools).output().map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&archive);
    if !out.status.success() {
        return Err(trf("압축 풀기 실패: {0}", &[&String::from_utf8_lossy(&out.stderr).trim()]));
    }
    let dir_name = file.trim_end_matches(".tar.gz");
    let link = home();
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(tools.join(dir_name), &link).map_err(|e| e.to_string())?;

    let fresh = !datadir().join("mysql").exists();
    if fresh {
        fs::create_dir_all(datadir()).map_err(|e| e.to_string())?;
        let out = Command::new(bin_dir().join("mysqld"))
            .arg("--initialize-insecure")
            .arg(format!("--basedir={}", home().display()))
            .arg(format!("--datadir={}", datadir().display()))
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(trf("MySQL 데이터 초기화 실패: {0}", &[&String::from_utf8_lossy(&out.stderr).trim()]));
        }
    }
    start()?;
    if fresh {
        use std::io::Write;
        let random_pw = generate_random_password();
        let sql = format!("ALTER USER 'root'@'localhost' IDENTIFIED BY '{random_pw}';\n");
        let mut child = Command::new(bin_dir().join("mysql"))
            .args(["--socket", SOCKET, "-u", "root", "--skip-password"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(mut w) = child.stdin.take() {
            w.write_all(sql.as_bytes()).map_err(|e| e.to_string())?;
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(trf("root 비밀번호 설정 실패: {0}", &[&String::from_utf8_lossy(&out.stderr).trim()]));
        }
        crate::domain::write_atomic_private(&root_password_path(), random_pw.as_bytes())?;
        let _ = crate::domain::database::save_db_connection(
            crate::domain::database::DbEngine::MariaDb,
            "root",
            &random_pw,
        );
    }
    Ok(format!("MySQL {} LTS installed and started (random root password saved to 0600 file)", rel.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_sha256_accepts_valid_and_rejects_md5_or_mismatch() {
        let data = b"mysql archive payload";
        let sha = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(data));
        let md5sum = format!("{:x}", md5::compute(data));
        assert!(verify_pinned_sha256(data, &sha).is_ok());
        // MD5 is no longer accepted
        assert!(verify_pinned_sha256(data, &md5sum).is_err());
        assert!(verify_pinned_sha256(data, "0000000000000000000000000000000000000000000000000000000000000000").is_err());
        assert!(verify_pinned_sha256(data, "").is_err());

        for r in PINNED_RELEASES {
            assert_eq!(r.sha256.len(), 64);
            assert!(r.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        assert!(pinned_release_for("aarch64").is_ok());
        assert!(pinned_release_for("x86_64").is_ok());
    }

    #[test]
    fn random_root_password_is_32_alphanumeric_and_unique() {
        let a = generate_random_password();
        let b = generate_random_password();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, b);
        assert_ne!(a, "root");
    }
}
