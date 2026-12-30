use std::process::Command;
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};
use crate::i18n::{tr, trf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum DbEngine {
    MariaDb,
    PostgreSql,
}

impl Default for DbEngine {
    fn default() -> Self {
        DbEngine::MariaDb
    }
}

impl DbEngine {
    pub fn label(self) -> &'static str {
        match self {
            DbEngine::MariaDb => "MariaDB/MySQL",
            DbEngine::PostgreSql => "PostgreSQL",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DbInfo {
    pub name: String,
}

/// 저장되는 DB 접속 자격증명 (로컬 개발용 — 평문 저장)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DbCredentials {
    #[serde(default)]
    pub engine: DbEngine,
    pub user: String,
    pub password: String,
}

fn credentials_path() -> PathBuf {
    let mut p = dirs::data_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    p.push("localman");
    let _ = std::fs::create_dir_all(&p);
    p.push("db_credentials.json");
    p
}

/// 저장된 DB 접속 목록을 불러온다. 예전 단일 객체 형식도 호환한다.
pub fn load_db_connections() -> Vec<DbCredentials> {
    let Ok(data) = std::fs::read_to_string(credentials_path()) else {
        return vec![];
    };
    if let Ok(list) = serde_json::from_str::<Vec<DbCredentials>>(&data) {
        return list;
    }
    serde_json::from_str::<DbCredentials>(&data).map(|c| vec![c]).unwrap_or_default()
}

/// DB 접속 정보를 목록에 저장한다. 같은 엔진/사용자는 최신 값으로 갱신한다.
pub fn save_db_connection(engine: DbEngine, user: &str, password: &str) -> Result<Vec<DbCredentials>, String> {
    let mut list = load_db_connections();
    let creds = DbCredentials { engine, user: user.to_string(), password: password.to_string() };
    list.retain(|c| !(c.engine == engine && c.user == user));
    list.insert(0, creds);
    if list.len() > 12 {
        list.truncate(12);
    }
    let data = serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?;
    super::write_atomic_private(&credentials_path(), data.as_bytes())?;
    Ok(list)
}

/// DB 이름 검증: 영문/숫자/밑줄로 시작하고 영문/숫자/밑줄/하이픈만 허용 (1..=64자).
/// 선두 `-`를 원천 차단해 SQL 및 CLI 옵션 인젝션을 모두 방지한다.
pub fn validate_db_name(name: &str) -> Result<&str, String> {
    if name.is_empty() || name.len() > 64 {
        return Err(format!("invalid database name: {name}"));
    }
    let bytes = name.as_bytes();
    if !(bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_') {
        return Err(format!("invalid database name (must start with letter, digit, or _): {name}"));
    }
    if !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-') {
        return Err(format!("invalid database name (only ASCII letters, digits, _, - allowed): {name}"));
    }
    Ok(name)
}

/// DB 사용자 이름 검증 (1..=64자, 선두 `-` 금지, 영문/숫자/`_`/`-`/`.`만 허용).
pub fn validate_db_user(user: &str) -> Result<&str, String> {
    if user.is_empty() || user.len() > 64 {
        return Err(format!("invalid database user: {user}"));
    }
    let bytes = user.as_bytes();
    if bytes[0] == b'-' {
        return Err(format!("invalid database user (leading '-' not allowed): {user}"));
    }
    if !bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'-' | b'.')) {
        return Err(format!("invalid database user: {user}"));
    }
    Ok(user)
}

/// DB 호스트 검증 (`localhost`, `127.0.0.1`, `%`, IP/호스트 패턴만 허용).
pub fn validate_db_host(host: &str) -> Result<&str, String> {
    if host.is_empty() || host.len() > 255 {
        return Err(format!("invalid database host: {host}"));
    }
    if host.starts_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'%' | b'_' | b':'))
    {
        return Err(format!("invalid database host: {host}"));
    }
    Ok(host)
}

/// CMS 테이블 접두어 검증 (`^[A-Za-z0-9_]{1,32}$`).
pub fn validate_table_prefix(prefix: &str) -> Result<&str, String> {
    if prefix.is_empty() || prefix.len() > 32 {
        return Err(format!("invalid table prefix: {prefix}"));
    }
    if !prefix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(format!("invalid table prefix: {prefix}"));
    }
    Ok(prefix)
}

/// MariaDB/MySQL 문자열 리터럴 이스케이프 (`\` -> `\\`, `'` -> `\'`, 제어문자 거부).
pub fn mariadb_literal(value: &str) -> Result<String, String> {
    if value.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
        return Err("SQL string literal must not contain NUL or newline characters".into());
    }
    Ok(value.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// 검증된 MariaDB/MySQL 식별자를 백틱으로 감싼다.
fn mariadb_ident(name: &str) -> Result<String, String> {
    let valid = validate_db_name(name)?;
    Ok(format!("`{}`", valid.replace('`', "``")))
}

/// MariaDB/MySQL CLI 명령 생성: 비밀번호는 절대 명령줄(`-p...`)에 넣지 않고 MYSQL_PWD 환경변수로 전달한다.
pub(crate) fn mariadb_command(program: &str, user: &str, password: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(["-u", user]);
    if !password.is_empty() {
        cmd.env("MYSQL_PWD", password);
    }
    cmd
}

#[derive(Debug, Clone)]
pub struct DbUser {
    pub username: String,
    pub host: String,
}

pub fn list_databases(engine: DbEngine, user: &str, password: &str) -> Vec<DbInfo> {
    match engine {
        DbEngine::MariaDb => list_mariadb_databases(user, password),
        DbEngine::PostgreSql => list_postgres_databases(user, password),
    }
}

fn list_mariadb_databases(user: &str, password: &str) -> Vec<DbInfo> {
    let output = mariadb_command("mysql", user, password)
        .args([
            "-e",
            "SHOW DATABASES;",
            "--skip-column-names",
        ])
        .output();

    match output {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| !matches!(*l, "information_schema" | "performance_schema" | "mysql" | "sys"))
                .map(|l| DbInfo { name: l.to_string() })
                .collect()
        }
        _ => vec![],
    }
}

fn list_postgres_databases(user: &str, password: &str) -> Vec<DbInfo> {
    let output = postgres_command(user, password, "postgres")
        .args([
            "-At",
            "-c",
            "SELECT datname FROM pg_database WHERE datistemplate = false ORDER BY datname;",
        ])
        .output();

    match output {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| !matches!(*l, "postgres"))
                .map(|l| DbInfo { name: l.to_string() })
                .collect()
        }
        _ => vec![],
    }
}

/// DB 가 디스크에서 차지하는 크기(바이트). 못 읽으면 None.
pub fn database_size(engine: DbEngine, user: &str, password: &str, db_name: &str) -> Option<u64> {
    let db_name = validate_db_name(db_name).ok()?;
    let out = match engine {
        DbEngine::MariaDb => {
            let escaped = mariadb_literal(db_name).ok()?;
            mariadb_command("mysql", user, password)
                .args([
                    "--skip-column-names",
                    "-e",
                    &format!(
                        "SELECT COALESCE(SUM(data_length + index_length), 0) FROM information_schema.tables WHERE table_schema = '{escaped}';"
                    ),
                ])
                .output()
                .ok()?
        }
        DbEngine::PostgreSql => postgres_command(user, password, "postgres")
            .args(["-At", "-c", &format!("SELECT pg_database_size('{}');", pg_literal(db_name))])
            .output()
            .ok()?,
    };
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

pub fn create_database(engine: DbEngine, user: &str, password: &str, db_name: &str) -> Result<(), String> {
    validate_db_name(db_name)?;
    match engine {
        DbEngine::MariaDb => create_mariadb_database(user, password, db_name),
        DbEngine::PostgreSql => create_postgres_database(user, password, db_name),
    }
}

fn create_mariadb_database(user: &str, password: &str, db_name: &str) -> Result<(), String> {
    let ident = mariadb_ident(db_name)?;
    let output = mariadb_command("mysql", user, password)
        .args([
            "-e",
            &format!("CREATE DATABASE {ident} CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;"),
        ])
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

fn create_postgres_database(user: &str, password: &str, db_name: &str) -> Result<(), String> {
    validate_db_name(db_name)?;
    let sql = format!("CREATE DATABASE {} ENCODING 'UTF8';", pg_ident(db_name));
    run_postgres_sql(user, password, "postgres", &sql)
}

pub fn drop_database(engine: DbEngine, user: &str, password: &str, db_name: &str) -> Result<(), String> {
    validate_db_name(db_name)?;
    match engine {
        DbEngine::MariaDb => drop_mariadb_database(user, password, db_name),
        DbEngine::PostgreSql => drop_postgres_database(user, password, db_name),
    }
}

pub fn rename_database(engine: DbEngine, user: &str, password: &str, old_name: &str, new_name: &str) -> Result<(), String> {
    validate_db_name(old_name)?;
    validate_db_name(new_name)?;
    match engine {
        DbEngine::MariaDb => Err(tr("MariaDB/MySQL은 안전한 DB 이름 변경을 직접 지원하지 않습니다. 새 DB 생성 후 덤프/복원으로 이관하세요.").to_string()),
        DbEngine::PostgreSql => {
            let sql = format!("ALTER DATABASE {} RENAME TO {};", pg_ident(old_name), pg_ident(new_name));
            run_postgres_sql(user, password, "postgres", &sql)
        }
    }
}

fn drop_mariadb_database(user: &str, password: &str, db_name: &str) -> Result<(), String> {
    let ident = mariadb_ident(db_name)?;
    let output = mariadb_command("mysql", user, password)
        .args(["-e", &format!("DROP DATABASE {ident};")])
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

fn drop_postgres_database(user: &str, password: &str, db_name: &str) -> Result<(), String> {
    validate_db_name(db_name)?;
    let sql = format!("DROP DATABASE {};", pg_ident(db_name));
    run_postgres_sql(user, password, "postgres", &sql)
}

pub fn backup_database(engine: DbEngine, user: &str, password: &str, db_name: &str, output_path: &str) -> Result<(), String> {
    validate_db_name(db_name)?;
    match engine {
        DbEngine::MariaDb => backup_mariadb_database(user, password, db_name, output_path),
        DbEngine::PostgreSql => backup_postgres_database(user, password, db_name, output_path),
    }
}

fn backup_mariadb_database(user: &str, password: &str, db_name: &str, output_path: &str) -> Result<(), String> {
    validate_db_name(db_name)?;
    let output = mariadb_command("mysqldump", user, password)
        .args(["--single-transaction", "--", db_name])
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        std::fs::write(output_path, &output.stdout).map_err(|e| e.to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

fn backup_postgres_database(user: &str, password: &str, db_name: &str, output_path: &str) -> Result<(), String> {
    let output = postgres_dump_command(user, password, db_name)
        .args(["--no-owner", "--no-privileges"])
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        std::fs::write(output_path, &output.stdout).map_err(|e| e.to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

pub fn list_users(engine: DbEngine, user: &str, password: &str) -> Vec<DbUser> {
    match engine {
        DbEngine::MariaDb => list_mariadb_users(user, password),
        DbEngine::PostgreSql => list_postgres_users(user, password),
    }
}

fn list_mariadb_users(user: &str, password: &str) -> Vec<DbUser> {
    let output = mariadb_command("mysql", user, password)
        .args([
            "-e",
            "SELECT User, Host FROM mysql.user WHERE User != '' ORDER BY User, Host;",
            "--skip-column-names",
        ])
        .output();

    match output {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|l| {
                    let parts: Vec<&str> = l.splitn(2, '\t').collect();
                    if parts.len() == 2 {
                        Some(DbUser {
                            username: parts[0].to_string(),
                            host: parts[1].to_string(),
                        })
                    } else {
                        None
                    }
                })
                .collect()
        }
        _ => vec![],
    }
}

fn list_postgres_users(user: &str, password: &str) -> Vec<DbUser> {
    let output = postgres_command(user, password, "postgres")
        .args([
            "-At",
            "-c",
            "SELECT rolname FROM pg_roles WHERE rolcanlogin = true ORDER BY rolname;",
        ])
        .output();

    match output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| DbUser { username: l.to_string(), host: "local".to_string() })
            .collect(),
        _ => vec![],
    }
}

pub fn create_user(engine: DbEngine, admin: &str, admin_pw: &str, new_user: &str, new_pw: &str, host: &str) -> Result<(), String> {
    validate_db_user(new_user)?;
    if new_pw.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
        return Err("password must not contain NUL or newline characters".into());
    }
    match engine {
        DbEngine::MariaDb => {
            validate_db_host(host)?;
            create_mariadb_user(admin, admin_pw, new_user, new_pw, host)
        }
        DbEngine::PostgreSql => create_postgres_user(admin, admin_pw, new_user, new_pw),
    }
}

fn create_mariadb_user(admin: &str, admin_pw: &str, new_user: &str, new_pw: &str, host: &str) -> Result<(), String> {
    let sql = format!(
        "CREATE USER '{}'@'{}' IDENTIFIED BY '{}'; FLUSH PRIVILEGES;",
        mariadb_literal(validate_db_user(new_user)?)?,
        mariadb_literal(validate_db_host(host)?)?,
        mariadb_literal(new_pw)?,
    );
    run_mariadb_sql(admin, admin_pw, &sql)
}

fn create_postgres_user(admin: &str, admin_pw: &str, new_user: &str, new_pw: &str) -> Result<(), String> {
    validate_db_user(new_user)?;
    let sql = format!("CREATE USER {} WITH PASSWORD '{}';", pg_ident(new_user), pg_literal(new_pw));
    run_postgres_sql(admin, admin_pw, "postgres", &sql)
}

pub fn drop_user(engine: DbEngine, admin: &str, admin_pw: &str, target_user: &str, host: &str) -> Result<(), String> {
    validate_db_user(target_user)?;
    match engine {
        DbEngine::MariaDb => {
            validate_db_host(host)?;
            drop_mariadb_user(admin, admin_pw, target_user, host)
        }
        DbEngine::PostgreSql => drop_postgres_user(admin, admin_pw, target_user),
    }
}

pub fn rename_user(engine: DbEngine, admin: &str, admin_pw: &str, target_user: &str, host: &str, new_user: &str) -> Result<(), String> {
    validate_db_user(target_user)?;
    validate_db_user(new_user)?;
    match engine {
        DbEngine::MariaDb => {
            validate_db_host(host)?;
            let u1 = mariadb_literal(target_user)?;
            let u2 = mariadb_literal(new_user)?;
            let h = mariadb_literal(host)?;
            let sql = format!("RENAME USER '{u1}'@'{h}' TO '{u2}'@'{h}'; FLUSH PRIVILEGES;");
            run_mariadb_sql(admin, admin_pw, &sql)
        }
        DbEngine::PostgreSql => {
            let sql = format!("ALTER USER {} RENAME TO {};", pg_ident(target_user), pg_ident(new_user));
            run_postgres_sql(admin, admin_pw, "postgres", &sql)
        }
    }
}

pub fn change_user_password(engine: DbEngine, admin: &str, admin_pw: &str, target_user: &str, host: &str, new_pw: &str) -> Result<(), String> {
    validate_db_user(target_user)?;
    if new_pw.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
        return Err("password must not contain NUL or newline characters".into());
    }
    match engine {
        DbEngine::MariaDb => {
            validate_db_host(host)?;
            let sql = format!(
                "ALTER USER '{}'@'{}' IDENTIFIED BY '{}'; FLUSH PRIVILEGES;",
                mariadb_literal(target_user)?,
                mariadb_literal(host)?,
                mariadb_literal(new_pw)?,
            );
            run_mariadb_sql(admin, admin_pw, &sql)
        }
        DbEngine::PostgreSql => {
            let sql = format!("ALTER USER {} WITH PASSWORD '{}';", pg_ident(target_user), pg_literal(new_pw));
            run_postgres_sql(admin, admin_pw, "postgres", &sql)
        }
    }
}

fn drop_mariadb_user(admin: &str, admin_pw: &str, target_user: &str, host: &str) -> Result<(), String> {
    let sql = format!(
        "DROP USER '{}'@'{}'; FLUSH PRIVILEGES;",
        mariadb_literal(validate_db_user(target_user)?)?,
        mariadb_literal(validate_db_host(host)?)?,
    );
    run_mariadb_sql(admin, admin_pw, &sql)
}

fn drop_postgres_user(admin: &str, admin_pw: &str, target_user: &str) -> Result<(), String> {
    validate_db_user(target_user)?;
    let sql = format!("DROP USER {};", pg_ident(target_user));
    run_postgres_sql(admin, admin_pw, "postgres", &sql)
}

pub fn grant_privileges(engine: DbEngine, admin: &str, admin_pw: &str, target_user: &str, host: &str, db_name: &str) -> Result<(), String> {
    validate_db_user(target_user)?;
    validate_db_name(db_name)?;
    match engine {
        DbEngine::MariaDb => {
            validate_db_host(host)?;
            grant_mariadb_privileges(admin, admin_pw, target_user, host, db_name)
        }
        DbEngine::PostgreSql => grant_postgres_privileges(admin, admin_pw, target_user, db_name),
    }
}

fn grant_mariadb_privileges(admin: &str, admin_pw: &str, target_user: &str, host: &str, db_name: &str) -> Result<(), String> {
    let sql = format!(
        "GRANT ALL PRIVILEGES ON {}.* TO '{}'@'{}'; FLUSH PRIVILEGES;",
        mariadb_ident(db_name)?,
        mariadb_literal(validate_db_user(target_user)?)?,
        mariadb_literal(validate_db_host(host)?)?,
    );
    run_mariadb_sql(admin, admin_pw, &sql)
}

fn grant_postgres_privileges(admin: &str, admin_pw: &str, target_user: &str, db_name: &str) -> Result<(), String> {
    let user_ident = pg_ident(target_user);
    let sql = format!(
        "GRANT ALL PRIVILEGES ON DATABASE {} TO {};",
        pg_ident(db_name),
        user_ident,
    );
    run_postgres_sql(admin, admin_pw, "postgres", &sql)?;

    let schema_sql = format!(
        "GRANT USAGE, CREATE ON SCHEMA public TO {0}; GRANT ALL PRIVILEGES ON ALL TABLES IN SCHEMA public TO {0}; GRANT ALL PRIVILEGES ON ALL SEQUENCES IN SCHEMA public TO {0}; ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT ALL ON TABLES TO {0}; ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT ALL ON SEQUENCES TO {0};",
        user_ident,
    );
    run_postgres_sql(admin, admin_pw, db_name, &schema_sql)
}

pub fn restore_database(engine: DbEngine, user: &str, password: &str, db_name: &str, sql_path: &str) -> Result<(), String> {
    // 기존 DB로 복원. 파일을 stdin으로 스트리밍하고 mysql의 실제 에러를 stderr로 잡는다.
    // (예전 구현은 Rust가 stdin에 write_all 하다가 mysql이 먼저 죽으면 "broken pipe"만 보였다.)
    import_sql(engine, user, password, db_name, sql_path, false)
}

/// SQL 덤프 파일을 가져와 데이터베이스로 복원한다.
///
/// - `create_db`가 true이면 대상 DB를 `IF NOT EXISTS`로 먼저 생성한다.
/// - 파일은 통째로 메모리에 올리지 않고 mysql의 stdin으로 스트리밍한다(대용량/바이너리 안전).
/// - 확장자가 `.gz`이면 `gunzip -c`로 압축을 풀며 파이프한다.
pub fn import_sql(
    engine: DbEngine,
    user: &str,
    password: &str,
    db_name: &str,
    sql_path: &str,
    create_db: bool,
) -> Result<(), String> {
    use std::process::Stdio;

    if db_name.trim().is_empty() {
        return Err(tr("대상 데이터베이스 이름이 비어 있습니다.").to_string());
    }
    validate_db_name(db_name)?;
    let path = Path::new(sql_path);
    if !path.exists() {
        return Err(tr("SQL 파일을 찾을 수 없습니다.").to_string());
    }

    // 1) 필요 시 대상 DB 생성
    if create_db {
        create_database_if_not_exists(engine, user, password, db_name)?;
    }

    // 2) 입력 파일 열기
    let file = std::fs::File::open(path).map_err(|e| trf("파일 열기 실패: {0}", &[&e]))?;
    let is_gzip = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gz"))
        .unwrap_or(false);

    // 파이프라인: 파일 [→ gunzip] → sed(collation 호환 치환) → mysql
    //
    // 3) (gzip이면) 압축 해제 단계
    let mut gunzip_child: Option<std::process::Child> = None;
    let sed_stdin: Stdio = if is_gzip {
        let mut gunzip = Command::new("gunzip")
            .arg("-c")
            .stdin(Stdio::from(file))
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| trf("gunzip 실행 실패(설치 여부 확인): {0}", &[&e]))?;
        let out = gunzip
            .stdout
            .take()
            .ok_or_else(|| tr("gunzip 출력 파이프 생성 실패").to_string())?;
        gunzip_child = Some(gunzip);
        Stdio::from(out)
    } else {
        Stdio::from(file)
    };

    // 4) sed: 덤프 정리
    //    (a) Mac Adminer가 내보낼 때 SQL 앞에 끼어든 PHP 경고/HTML 노이즈 제거
    //        (예: "<br /><b>Warning</b>: PHP Request Startup: Input variables exceeded 1000...")
    //        → 줄 맨 앞(^)에서 시작하는 것만 지우므로 INSERT 데이터 안의 HTML은 보존된다.
    //    (b) MySQL 8.x collation/charset을 MariaDB 호환으로 치환 ("Unknown collation" 방지)
    let sed_script = concat!(
        r"/^<br ?\/>[[:space:]]*$/d", "\n",
        "/^<b>Warning/d\n",
        "/^<b>Notice/d\n",
        "/^<b>Deprecated/d\n",
        "/^<b>Fatal error/d\n",
        "/^<b>Parse error/d\n",
        "/^Warning: /d\n",
        "/^Notice: /d\n",
        "s/utf8mb4_0900_ai_ci/utf8mb4_unicode_ci/g\n",
        "s/utf8mb4_0900_as_cs/utf8mb4_unicode_ci/g\n",
        "s/utf8mb4_0900_bin/utf8mb4_bin/g",
    );
    let mut sed_child = Command::new("sed")
        // 바이트 단위로 처리한다. UTF-8 로캘이면 맥(BSD) sed 는 _binary 값 같은 이진 바이트에서
        // "illegal byte sequence" 로 멈추고, 그 뒤 덤프가 잘린 채 mysql 에 들어간다.
        .env("LC_ALL", "C")
        .arg("-E")
        .arg(sed_script)
        .stdin(sed_stdin)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| trf("sed 실행 실패: {0}", &[&e]))?;
    let sed_stdout = sed_child
        .stdout
        .take()
        .ok_or_else(|| tr("sed 출력 파이프 생성 실패").to_string())?;

    // 5) DB 클라이언트 실행 (sed 출력을 stdin으로)
    let db_child = match engine {
        DbEngine::MariaDb => mariadb_command("mysql", user, password)
            .args(["--default-character-set=utf8mb4", "--", db_name])
            .stdin(Stdio::from(sed_stdout))
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| trf("mysql 실행 실패: {0}", &[&e]))?,
        DbEngine::PostgreSql => {
            let mut cmd = postgres_command(user, password, db_name);
            cmd.args(["-v", "ON_ERROR_STOP=1"])
                .stdin(Stdio::from(sed_stdout))
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| trf("psql 실행 실패: {0}", &[&e]))?
        }
    };

    // 6) 완료 대기 및 에러 수집
    let db_out = db_child
        .wait_with_output()
        .map_err(|e| e.to_string())?;
    // sed·gunzip 이 중간에 실패하면 mysql 은 잘린 입력을 정상 종료로 받는다 → 반드시 따로 확인한다
    let sed_status = sed_child.wait().map_err(|e| e.to_string())?;
    let gz_status = match gunzip_child {
        Some(mut gz) => Some(gz.wait().map_err(|e| e.to_string())?),
        None => None,
    };
    if !sed_status.success() {
        return Err(tr("덤프 정리(sed) 중 실패해 가져오기가 중간에 끊겼습니다. 일부 표만 들어갔을 수 있습니다.").into());
    }
    if gz_status.is_some_and(|s| !s.success()) {
        return Err(tr("압축 풀기(gunzip) 중 실패해 가져오기가 중간에 끊겼습니다. 일부 표만 들어갔을 수 있습니다.").into());
    }

    if db_out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&db_out.stderr).trim().to_string();
        if err.is_empty() {
            Err(tr("가져오기 실패 (원인 불명)").to_string())
        } else {
            Err(err)
        }
    }
}

fn create_database_if_not_exists(engine: DbEngine, user: &str, password: &str, db_name: &str) -> Result<(), String> {
    match engine {
        DbEngine::MariaDb => create_mariadb_database_if_not_exists(user, password, db_name),
        DbEngine::PostgreSql => create_postgres_database_if_not_exists(user, password, db_name),
    }
}

fn create_mariadb_database_if_not_exists(user: &str, password: &str, db_name: &str) -> Result<(), String> {
    let ident = mariadb_ident(db_name)?;
    let output = mariadb_command("mysql", user, password)
        .args([
            "-e",
            &format!(
                "CREATE DATABASE IF NOT EXISTS {ident} CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;"
            ),
        ])
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

fn run_mariadb_sql(user: &str, password: &str, sql: &str) -> Result<(), String> {
    let output = mariadb_command("mysql", user, password)
        .args(["-e", sql])
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

fn create_postgres_database_if_not_exists(user: &str, password: &str, db_name: &str) -> Result<(), String> {
    let check_sql = format!("SELECT 1 FROM pg_database WHERE datname = '{}';", pg_literal(db_name));
    let output = postgres_command(user, password, "postgres")
        .args(["-At", "-c", &check_sql])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).to_string());
    }
    if String::from_utf8_lossy(&output.stdout).trim() == "1" {
        return Ok(());
    }
    create_postgres_database(user, password, db_name)
}

fn run_postgres_sql(user: &str, password: &str, db_name: &str, sql: &str) -> Result<(), String> {
    let output = postgres_command(user, password, db_name)
        .args(["-v", "ON_ERROR_STOP=1", "-c", sql])
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

/// 이 계정으로 PostgreSQL 에 붙는지. 비밀번호를 묻지 않게(-w) 하고 입력은 닫는다 — 막히면 false.
pub fn postgres_can_connect(user: &str, password: &str) -> bool {
    postgres_command(user, password, "postgres")
        .args(["-w", "-At", "-c", "SELECT 1"])
        .stdin(std::process::Stdio::null())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn postgres_command(user: &str, password: &str, db_name: &str) -> Command {
    let mut cmd = Command::new("psql");
    cmd.args(["-h", "127.0.0.1", "-U", user, "-d", db_name]);
    if !password.is_empty() {
        cmd.env("PGPASSWORD", password);
    }
    cmd
}

fn postgres_dump_command(user: &str, password: &str, db_name: &str) -> Command {
    let mut cmd = Command::new("pg_dump");
    cmd.args(["-h", "127.0.0.1", "-U", user, "-d", db_name]);
    if !password.is_empty() {
        cmd.env("PGPASSWORD", password);
    }
    cmd
}

fn pg_ident(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn pg_literal(value: &str) -> String {
    value.replace('\'', "''")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_db_names_users_hosts_and_prefixes() {
        assert!(validate_db_name("my_app-1").is_ok());
        assert!(validate_db_name("_private").is_ok());
        for bad in [
            "",
            "-eSELECT 1",
            "a`; DROP DATABASE x;--",
            "a\\' OR 1=1--",
            "../evil",
            "db name",
            "db;drop",
        ] {
            assert!(validate_db_name(bad).is_err(), "db should be rejected: {bad}");
        }

        assert!(validate_db_user("app_user.1").is_ok());
        for bad in ["", "-admin", "u' OR '1'='1", "u;drop", "u\\x"] {
            assert!(validate_db_user(bad).is_err(), "user should be rejected: {bad}");
        }

        assert!(validate_db_host("localhost").is_ok());
        assert!(validate_db_host("127.0.0.1").is_ok());
        assert!(validate_db_host("192.168.%").is_ok());
        for bad in ["", "-h", "localhost' OR '1'='1", "host;drop"] {
            assert!(validate_db_host(bad).is_err(), "host should be rejected: {bad}");
        }

        assert!(validate_table_prefix("wp_").is_ok());
        assert!(validate_table_prefix("rx_2").is_ok());
        for bad in ["", "wp_' OR 1=1--", "wp-dash", "wp`"] {
            assert!(validate_table_prefix(bad).is_err(), "prefix should be rejected: {bad}");
        }
    }

    #[test]
    fn mariadb_literal_escapes_backslash_and_quotes_and_rejects_newlines() {
        assert_eq!(mariadb_literal("a'b\\c").unwrap(), "a\\'b\\\\c");
        assert!(mariadb_literal("pw\nDROP TABLE x;").is_err());
        assert!(mariadb_literal("pw\0x").is_err());
    }

    #[test]
    fn mariadb_command_uses_env_not_cmdline_password() {
        let cmd = mariadb_command("mysql", "root", "s3cr3t!");
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect();
        assert!(!args.iter().any(|a| a.contains("s3cr3t!") || a.starts_with("-p")));
        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().to_string(), v.map(|x| x.to_string_lossy().to_string())))
            .collect();
        assert!(envs.contains(&("MYSQL_PWD".to_string(), Some("s3cr3t!".to_string()))));
    }

    #[test]
    fn rejects_sqli_before_spawning_mysql() {
        assert!(create_database(DbEngine::MariaDb, "root", "pw", "a`; DROP DATABASE x;--").is_err());
        assert!(create_database(DbEngine::MariaDb, "root", "pw", "-eSELECT 1").is_err());
        assert!(create_user(DbEngine::MariaDb, "root", "pw", "u' OR 1=1--", "pw", "localhost").is_err());
        assert!(create_user(DbEngine::MariaDb, "root", "pw", "okuser", "pw\nDROP", "localhost").is_err());
        assert!(grant_privileges(DbEngine::MariaDb, "root", "pw", "okuser", "localhost", "../evil").is_err());
    }
}
