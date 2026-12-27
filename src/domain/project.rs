use serde::{Deserialize, Serialize};

use super::database::DbEngine;
use std::fs;
use std::path::PathBuf;

use super::apache::{remove_vhost, write_vhost};
use super::detect::sync_port_in_command;
use crate::i18n::{tr, trf};
use crate::platform::{ensure_proxy_module, update_hosts};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ProjectType {
    Php,
    Python,
    NextJs,
}

impl Default for ProjectType {
    fn default() -> Self {
        ProjectType::Php
    }
}

impl ProjectType {
    /// dev server를 띄우고 Apache가 프록시하는 타입인지 (PHP는 DocumentRoot 직접 서빙)
    pub fn is_proxied(&self) -> bool {
        matches!(self, ProjectType::Python | ProjectType::NextJs)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VhostProject {
    pub id: String,
    pub name: String,
    pub path: String,
    pub domain: String,
    #[serde(default)]
    pub project_type: ProjectType,
    // PHP: 80 고정, Python/Next.js: dev server 포트
    pub port: u16,
    // Python/Next.js 전용: 실행 명령어 (예: "python app.py", "npx next dev --port 3003")
    #[serde(default)]
    pub start_command: String,
    /// 실행/DocumentRoot 기준이 되는 하위 디렉토리 (path 기준 상대 경로).
    /// 비어 있으면 path 자체를 사용한다. 예: 모노레포의 "app", Laravel의 "public"
    #[serde(default)]
    pub app_dir: String,
    /// 이 사이트가 쓰는 DB. 용량 표시·배포에 쓴다. 없으면 설정 파일에서 자동 감지를 시도한다.
    #[serde(default)]
    pub db: Option<ProjectDb>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectDb {
    pub engine: DbEngine,
    pub name: String,
}

impl VhostProject {
    /// 실제 작업 디렉토리 — app_dir이 있으면 path/app_dir, 없으면 path
    pub fn work_dir(&self) -> String {
        join_dir(&self.path, &self.app_dir)
    }
}

/// base와 상대 하위 경로를 합친다. sub가 비었으면 base 그대로.
pub fn join_dir(base: &str, sub: &str) -> String {
    let sub = sub.trim().trim_matches('/');
    if sub.is_empty() {
        base.trim_end_matches('/').to_string()
    } else {
        format!("{}/{}", base.trim_end_matches('/'), sub)
    }
}

fn data_path() -> PathBuf {
    let mut p = dirs::data_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    p.push("localman");
    fs::create_dir_all(&p).ok();
    p.push("projects.json");
    p
}

pub fn list_projects() -> Vec<VhostProject> {
    let path = data_path();
    let data = fs::read_to_string(&path).unwrap_or_default();
    serde_json::from_str(&data).unwrap_or_default()
}

pub fn auto_assign_port() -> u16 {
    let used: std::collections::HashSet<u16> = list_projects()
        .iter()
        .map(|p| p.port)
        .collect();
    // 등록된 프로젝트 포트뿐 아니라, 등록 안 된 프로그램이 실제로 듣고 있는 포트도 건너뛴다
    (5001u16..6000).find(|p| !used.contains(p) && port_is_free(*p)).unwrap_or(5001)
}

/// 이 포트에 지금 아무도 듣고 있지 않은지.
/// macOS 는 SO_REUSEADDR 때문에 0.0.0.0 에서 듣는 포트도 127.0.0.1 로 bind 가 될 수 있어서,
/// bind 와 함께 127.0.0.1·::1 로 실제 접속이 되는지도 본다(접속되면 누가 듣고 있다).
pub fn port_is_free(port: u16) -> bool {
    use std::net::{SocketAddr, TcpListener, TcpStream};
    let t = std::time::Duration::from_millis(200);
    let answers = |a: SocketAddr| TcpStream::connect_timeout(&a, t).is_ok();
    TcpListener::bind(("127.0.0.1", port)).is_ok()
        && TcpListener::bind(("0.0.0.0", port)).is_ok()
        && !answers(([127, 0, 0, 1], port).into())
        && !answers((std::net::Ipv6Addr::LOCALHOST, port).into())
}

pub fn add_project(mut project: VhostProject) -> Result<(), String> {
    validate_project(&project)?;
    eprintln!("[localman] 프로젝트 추가: {} ({:?})", project.id, project.project_type);
    // 실행 명령의 포트를 vhost가 프록시할 포트와 맞춘다
    if project.project_type == ProjectType::NextJs {
        project.start_command = sync_port_in_command(&project.start_command, project.port);
    }
    // vhost/hosts 먼저 성공한 뒤 projects.json 저장 (실패 시 반쪽 상태 방지)
    if project.project_type.is_proxied() {
        // Next.js는 HMR(웹소켓)까지 프록시해야 하므로 wstunnel 모듈도 필요하다
        ensure_proxy_module(project.project_type == ProjectType::NextJs)?;
    }
    write_vhost(&project)?;
    update_hosts(&project.domain, true)?;
    let mut list = list_projects();
    // 중복 방지
    list.retain(|p| p.id != project.id);
    list.push(project.clone());
    save_projects(&list)?;
    eprintln!("[localman] 프로젝트 추가 완료: {}", project.domain);
    Ok(())
}

pub fn update_project(
    id: &str,
    name: String,
    path: String,
    start_command: String,
    project_type: ProjectType,
    app_dir: String,
) -> Result<(), String> {
    let mut list = list_projects();
    // 충돌 방지를 위해 mutable borrow 전에 다른 프로젝트 포트 수집
    let used_ports: Vec<u16> = list.iter().filter(|x| x.id != id).map(|x| x.port).collect();
    let empty = list.is_empty();
    let p = list.iter_mut().find(|p| p.id == id).ok_or_else(|| {
        if empty {
            // 화면엔 목록이 있는데 파일이 비었다 = 저장 파일이 날아간 것(예: 디스크 꽉 참)
            trf("프로젝트를 찾을 수 없습니다 — {0} 가 비었거나 깨졌습니다 (디스크 공간·백업 확인)", &[&data_path().display()])
        } else {
            tr("프로젝트를 찾을 수 없습니다.").to_string()
        }
    })?;
    let type_changed = p.project_type != project_type;
    p.name = name;
    p.path = path;
    p.start_command = start_command;
    p.app_dir = app_dir;
    // 타입이 바뀌었거나, 프록시 타입인데 포트가 80(PHP 잔재)이면 포트를 다시 잡는다
    let needs_port = type_changed || (project_type.is_proxied() && p.port == 80);
    if needs_port {
        p.port = if project_type.is_proxied() {
            let mut candidate: u16 = 5001;
            while used_ports.contains(&candidate) { candidate += 1; }
            candidate
        } else {
            80
        };
    }
    p.project_type = project_type.clone();
    if project_type == ProjectType::NextJs {
        p.start_command = sync_port_in_command(&p.start_command, p.port);
    }
    let updated = p.clone();
    validate_project(&updated)?;
    save_projects(&list)?;
    if updated.project_type.is_proxied() {
        ensure_proxy_module(updated.project_type == ProjectType::NextJs)?;
    }
    write_vhost(&updated)?;
    eprintln!("[localman] 프로젝트 업데이트: {id} (type_changed={type_changed}, port={})", updated.port);
    Ok(())
}

/// 사이트 주소 형식 검사 (`*.localhost` 아래 한 단계 이상).
fn valid_domain_syntax(domain: &str, allow_pma: bool) -> Result<String, String> {
    if domain.chars().any(|c| c.is_control()) {
        return Err("domain: control characters are not allowed".into());
    }
    let d = domain.trim().trim_end_matches('.').to_lowercase();
    let Some(head) = d.strip_suffix(".localhost") else {
        return Err("domain: must end with .localhost (e.g. v1.yncare.localhost)".into());
    };
    if head.is_empty() || head.len() > 200 {
        return Err("domain: name before .localhost is empty or too long".into());
    }
    for label in head.split('.') {
        let ok = !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !ok {
            return Err(format!("domain: invalid part '{label}' - lowercase letters, digits, - only"));
        }
    }
    if head == "pma" && !allow_pma {
        return Err("domain: pma.localhost is reserved for the DB tool".into());
    }
    Ok(d)
}

/// 사이트 주소 검사 - `*.localhost` 아래 한 단계 이상 (예: `v1.yncare.localhost`).
/// 각 이름 조각은 영문 소문자, 숫자, `-`, 앞뒤 `-` 금지. 브라우저가 `*.localhost` 를 모두 127.0.0.1 로 보낸다.
pub fn valid_domain(domain: &str) -> Result<String, String> {
    valid_domain_syntax(domain, false)
}

/// 프로젝트 ID가 안전한 사이트 식별자(^[a-z0-9][a-z0-9-]{0,62}$)인지 검증한다.
pub fn valid_project_id(id: &str) -> Result<(), String> {
    if !crate::platform::is_valid_site_id(id) {
        return Err(format!("invalid project id '{id}': use lowercase letters, digits, and - (1..63 chars)"));
    }
    Ok(())
}

/// Apache vhost 설정에 삽입될 경로(path, app_dir)의 안전성을 검증한다.
/// 개행/제어문자, 따옴표, 셸 메타문자, 상위 경로(..) 컴포넌트를 모두 거부한다.
pub fn valid_vhost_path(path: &str, allow_empty: bool) -> Result<(), String> {
    use std::path::{Component, Path};
    if path.is_empty() {
        return if allow_empty {
            Ok(())
        } else {
            Err("project path must not be empty".into())
        };
    }
    if path
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '\'' | '$' | '`' | '\\' | ';' | '|' | '<' | '>'))
    {
        return Err("project path contains forbidden characters for Apache vhost config".into());
    }
    let p = Path::new(path);
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("project path must not contain '..' components".into());
    }
    if allow_empty && p.is_absolute() {
        return Err("app_dir must be a relative path".into());
    }
    if !allow_empty {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return Err("project path must not be filesystem root '/'".into());
        }
        if let Some(home) = dirs::home_dir() {
            let home_trimmed = home.to_string_lossy().trim_end_matches('/').to_string();
            if !home_trimmed.is_empty() && trimmed == home_trimmed {
                return Err("project path must not be the home directory itself".into());
            }
        }
    }
    Ok(())
}

/// 프로젝트 전체 필드(id, domain, path, app_dir, work_dir)가 Apache vhost 생성에 안전한지 검증한다.
pub fn validate_project(p: &VhostProject) -> Result<(), String> {
    valid_project_id(&p.id)?;
    let normalized = valid_domain_syntax(&p.domain, p.id == "pma")?;
    if normalized != p.domain {
        return Err(format!("domain must be normalized lowercase .localhost: {}", p.domain));
    }
    valid_vhost_path(&p.path, false)?;
    valid_vhost_path(&p.app_dir, true)?;
    valid_vhost_path(&p.work_dir(), false)?;
    Ok(())
}

/// 사이트 주소만 바꾼다 — 옛 hosts 줄을 빼고 vhost(·https 인증서)를 새 주소로 다시 쓴 뒤 저장.
/// 프로젝트 id(설정 파일 이름)는 그대로라 dev 서버·DB 연결은 영향 없다.
pub fn set_project_domain(id: &str, domain: &str) -> Result<VhostProject, String> {
    let domain = valid_domain(domain)?;
    let mut list = list_projects();
    if let Some(o) = list.iter().find(|p| p.id != id && p.domain == domain) {
        return Err(format!("domain {domain} is already used by project {}", o.id));
    }
    let p = list.iter_mut().find(|p| p.id == id).ok_or_else(|| tr("프로젝트를 찾을 수 없습니다.").to_string())?;
    let old = std::mem::replace(&mut p.domain, domain.clone());
    let updated = p.clone();
    // vhost 를 먼저 — Apache 설정 검사에 실패하면 아무것도 바꾸지 않는다
    write_vhost(&updated)?;
    if old != domain {
        update_hosts(&old, false)?;
    }
    update_hosts(&domain, true)?;
    save_projects(&list)?;
    eprintln!("[localman] 사이트 주소 변경: {id} {old} → {domain}");
    Ok(updated)
}

/// 사이트와 DB 연결만 바꾼다 (vhost 는 그대로).
pub fn set_project_db(id: &str, db: Option<ProjectDb>) -> Result<(), String> {
    let mut list = list_projects();
    let p = list.iter_mut().find(|p| p.id == id).ok_or_else(|| tr("프로젝트를 찾을 수 없습니다.").to_string())?;
    p.db = db;
    save_projects(&list)
}

pub fn remove_project(id: &str) -> Result<(), String> {
    let mut list = list_projects();
    if let Some(p) = list.iter().find(|p| p.id == id).cloned() {
        update_hosts(&p.domain, false)?;
        remove_vhost(&p)?;
    }
    list.retain(|p| p.id != id);
    save_projects(&list)
}

fn save_projects(list: &[VhostProject]) -> Result<(), String> {
    let data = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    super::write_atomic(&data_path(), data.as_bytes())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::test_util::project;

    #[test]
    fn domain_rules() {
        assert_eq!(valid_domain("v1.yncare.localhost").unwrap(), "v1.yncare.localhost");
        assert_eq!(valid_domain("API-V1.Yncare.localhost.").unwrap(), "api-v1.yncare.localhost");
        assert!(valid_domain("yncare.localhost").is_ok());
        for bad in ["yncare.test", ".localhost", "a..b.localhost", "-a.localhost", "a_b.localhost", "pma.localhost", "x y.localhost"] {
            assert!(valid_domain(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn port_is_free_sees_listeners_on_any_address() {
        // 0.0.0.0 에서 듣는 포트 — macOS 에선 127.0.0.1 bind 만으로는 못 잡는 경우
        let l = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(!port_is_free(port));
        drop(l);
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        assert!(!port_is_free(l.local_addr().unwrap().port()));
    }

    #[test]
    fn join_dir_handles_empty_and_slashes() {
        assert_eq!(join_dir("/srv/app", ""), "/srv/app");
        assert_eq!(join_dir("/srv/app/", ""), "/srv/app");
        assert_eq!(join_dir("/srv/app", "web"), "/srv/app/web");
        assert_eq!(join_dir("/srv/app/", "/web/"), "/srv/app/web");
        assert_eq!(join_dir("/srv/app", "apps/web"), "/srv/app/apps/web");
    }

    #[test]
    fn work_dir_falls_back_to_path() {
        assert_eq!(project(ProjectType::NextJs, "/srv/x", "", 5001).work_dir(), "/srv/x");
        assert_eq!(project(ProjectType::NextJs, "/srv/x", "app", 5001).work_dir(), "/srv/x/app");
    }

    /// 기존 projects.json(= app_dir 필드가 없는 형식)이 그대로 읽혀야 한다
    #[test]
    fn deserializes_legacy_project_json_without_app_dir() {
        let raw = r#"[{"id":"kpop","name":"kpop","path":"/home/dell/dev/kpop",
            "domain":"kpop.localhost","project_type":"Python","port":5004,
            "start_command":"venv/bin/python3 app.py"}]"#;
        let list: Vec<VhostProject> = serde_json::from_str(raw).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].app_dir, "");
        assert_eq!(list[0].work_dir(), "/home/dell/dev/kpop");
        assert_eq!(list[0].project_type, ProjectType::Python);
    }

    #[test]
    fn validate_project_rejects_vhost_injection_and_traversal() {
        let mut p = project(ProjectType::Php, "/srv/app", "public", 80);
        assert!(validate_project(&p).is_ok());

        // Quote / CRLF / Apache directive injection in path and app_dir
        for bad_path in [
            "/srv/app\"\nErrorLog \"|/bin/sh -c id",
            "/srv/app\r\nServerAlias evil.localhost",
            "/srv/app$evil",
            "/srv/app`id`",
            "/srv/../etc",
            "/",
            "",
        ] {
            p.path = bad_path.into();
            assert!(validate_project(&p).is_err(), "path should be rejected: {bad_path:?}");
        }
        if let Some(home) = dirs::home_dir() {
            p.path = home.to_string_lossy().to_string();
            assert!(validate_project(&p).is_err(), "home dir itself should be rejected");
        }
        p.path = "/srv/app".into();

        for bad_app_dir in ["pub\"lic", "pub\nlic", "../outside", "/abs/path"] {
            p.app_dir = bad_app_dir.into();
            assert!(validate_project(&p).is_err(), "app_dir should be rejected: {bad_app_dir:?}");
        }
        p.app_dir = "public".into();

        // Bad project IDs
        for bad_id in ["../evil", "a b", "Upper", "-dash", "a\nb", ""] {
            p.id = bad_id.into();
            assert!(validate_project(&p).is_err(), "id should be rejected: {bad_id:?}");
        }
    }
}

