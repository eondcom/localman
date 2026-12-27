//! OS와 무관한 핵심 로직. OS별 작업은 전부 `crate::platform`을 거친다.

pub mod apache;
pub mod automation;
pub mod database;
pub mod db_users;
pub mod deploy;
pub mod detect;
pub mod eondctl;
pub mod history;
pub mod jobs;
pub mod integrations;
pub mod lan;
pub mod mamp;
pub mod project;
pub mod pull;
pub mod server;
pub mod settings;
pub mod sftp;
pub mod site_config;
pub mod setup;
pub mod tls;
pub mod tools;
pub mod transfer;
pub mod usage;
#[cfg(test)]
pub(crate) mod test_util;

pub use database::{DbCredentials, DbEngine, list_databases, backup_database, restore_database, import_sql, create_database, drop_database, rename_database, list_users, create_user, drop_user, rename_user, change_user_password, grant_privileges, DbUser, load_db_connections, save_db_connection};
pub use detect::{auto_detect_start_command, auto_detect_next_command, detect_next_app_dir};
pub use integrations::ensure_pma_site;
pub use project::{VhostProject, ProjectType, list_projects, add_project, update_project, remove_project, auto_assign_port, join_dir};
pub use server::{ServerStatus, start_server, stop_server, server_status};
pub use setup::{setup_project, deps_ready};

/// 설정 파일을 원자적으로 쓴다: 같은 폴더의 임시 파일에 쓰고 fsync 후 rename.
///
/// `fs::write` 는 파일을 먼저 비운 뒤 쓰므로, 디스크가 꽉 찬 상태에서 실패하면
/// 원본이 0바이트로 남는다. 2026-09-30 디스크 100% 상태에서 projects.json·
/// db_credentials.json·running.json 이 전부 이렇게 날아가, 프로젝트 편집이
/// "프로젝트를 찾을 수 없습니다" 로 실패했다.
pub fn write_atomic(path: &std::path::Path, data: &[u8]) -> Result<(), String> {
    write_atomic_mode(path, data, None)
}

/// 자격증명, 토큰, 개인키 등 민감 파일을 처음 생성 순간부터 0600 권한으로 원자적 저장한다.
/// O_EXCL(create_new) + mode(0o600)로 임시 파일을 만들어 chmod 레이스 윈도우를 제거한다.
pub fn write_atomic_private(path: &std::path::Path, data: &[u8]) -> Result<(), String> {
    write_atomic_mode(path, data, Some(0o600))
}

fn write_atomic_mode(path: &std::path::Path, data: &[u8], mode: Option<u32>) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let tmp = if mode.is_some() {
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut t = path.as_os_str().to_owned();
        t.push(format!(".tmp.{}.{seq}", std::process::id()));
        std::path::PathBuf::from(t)
    } else {
        let mut t = path.as_os_str().to_owned();
        t.push(".tmp");
        std::path::PathBuf::from(t)
    };

    let result = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true);
        if let Some(m) = mode {
            opts.create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(m);
            }
            #[cfg(not(unix))]
            let _ = m;
        } else {
            opts.create(true).truncate(true);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        // ENOSPC(28)
        let hint = if e.raw_os_error() == Some(28) { format!(" — {}", crate::i18n::tr("디스크 공간 부족")) } else { String::new() };
        return Err(crate::i18n::trf("{0} 저장 실패{1}: {2}", &[&path.display(), &hint, &e]));
    }
    Ok(())
}

/// 사용자 전용 임시 디렉토리(<data_dir>/tmp, 0700). 공유 /tmp 대신 사용한다.
pub fn private_tmp_dir() -> Result<std::path::PathBuf, String> {
    let dir = settings::data_dir().join("tmp");
    ensure_private_dir(&dir)?;
    Ok(dir)
}

/// 디렉토리를 생성하고 Unix 권한을 0700으로 강제한다.
pub fn ensure_private_dir(dir: &std::path::Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !dir.exists() {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true).mode(0o700);
            b.create(dir).map_err(|e| e.to_string())?;
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 사용자 전용 0700 임시 디렉토리 안에 0600 + O_EXCL 원자적 임시 파일을 만든다.
pub fn create_private_temp_file(prefix: &str, suffix: &str) -> Result<(std::path::PathBuf, std::fs::File), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static SEQ: AtomicU64 = AtomicU64::new(0);

    let dir = private_tmp_dir()?;
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let safe_prefix: String = prefix
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let path = dir.join(format!("{safe_prefix}-{}-{nanos}-{seq}{suffix}", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&path).map_err(|e| e.to_string())?;
    Ok((path, file))
}

#[cfg(test)]
mod atomic_tests {
    use super::{create_private_temp_file, ensure_private_dir, write_atomic, write_atomic_private};

    #[test]
    fn write_atomic_replaces_and_leaves_no_tmp() {
        let dir = std::env::temp_dir().join(format!("localman_atomic_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.json");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert!(!dir.join("data.json.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_atomic_failure_keeps_original() {
        let dir = std::env::temp_dir().join(format!("localman_atomic_ro_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.json");
        std::fs::write(&path, b"original").unwrap();
        // 임시 파일 자리를 디렉토리로 막아 쓰기 실패를 만든다
        std::fs::create_dir(dir.join("data.json.tmp")).unwrap();
        assert!(write_atomic(&path, b"new").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_private_enforces_0600_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("localman_priv_{}", std::process::id()));
        ensure_private_dir(&dir).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        let path = dir.join("secret.json");
        write_atomic_private(&path, b"{\"token\":\"abc\"}").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"token\":\"abc\"}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn create_private_temp_file_enforces_0600_and_0700_parent() {
        use std::os::unix::fs::PermissionsExt;
        let (path, file) = create_private_temp_file("unit", ".sql").unwrap();
        drop(file);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        let _ = std::fs::remove_file(&path);
    }
}

/// 오래 걸리는 작업의 진행 상황: (설명, Some((한 양, 전체 양)))
pub type ProgressFn = std::sync::Arc<dyn Fn(String, Option<(u64, u64)>) + Send + Sync>;

/// 진행 상황을 보여줄 곳이 없을 때 (MCP·API)
pub fn no_progress() -> ProgressFn {
    std::sync::Arc::new(|_, _| {})
}
