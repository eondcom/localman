//! 리눅스·맥이 함께 쓰는 POSIX 작업: 프로세스 그룹, /etc/hosts, root 소유 로그 파일.

use std::fs;
use std::os::unix::process::CommandExt; // process_group
use std::path::Path;
use std::process::Command;

use crate::i18n::tr;

/// 명령을 새 프로세스 그룹의 리더로 띄우고 detach 한다. 자식 PID 를 돌려준다.
///
/// 표준입출력은 물려주지 않는다: 입력은 닫고, 출력은 `log` 파일(덧붙이기)로, 없으면 버린다.
/// 물려주면 `LocalMan --mcp` 에서 띄운 서버가 MCP 응답 채널에 로그를 섞고(프로토콜 깨짐),
/// MCP 가 끝나도 파이프를 쥐고 있어 부른 쪽이 끝을 못 받는다(2026-10-09 yasul-web 으로 멈춤).
pub fn spawn_in_new_group(program: &str, args: &[&str], dir: &str, log: Option<&Path>) -> Result<u32, String> {
    use std::process::Stdio;
    let (out, err) = match log {
        Some(path) => {
            if let Some(d) = path.parent() {
                let _ = fs::create_dir_all(d);
            }
            let f = fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let f2 = f.try_clone().map_err(|e| e.to_string())?;
            (Stdio::from(f), Stdio::from(f2))
        }
        None => (Stdio::null(), Stdio::null()),
    };
    let child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        // 자식을 새 프로세스 그룹의 리더로 만든다(pgid == 자식 pid).
        // 그래야 나중에 `kill -- -pgid` 한 방으로 그 서버가 파생시킨
        // vite·chromedriver·Chrome, npx 가 띄운 next-server 까지 통째로 정리할 수 있다.
        // 그러지 않으면 래퍼만 죽고 dev server 가 포트를 계속 물고 있어 재시작이 실패한다.
        .process_group(0)
        .spawn()
        .map_err(|e| crate::i18n::trf("실행 실패: {0}", &[&e]))?;
    let pid = child.id();
    // 서버가 끝나면 이 스레드가 회수(wait)해 좀비로 남지 않게 한다.
    // (SIGCHLD 를 SIG_IGN 으로 두는 방법은 Command::output() 까지 ECHILD 로
    //  실패시켜 systemctl·brew·mysql 호출 결과를 전부 잃게 만든다)
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
    Ok(pid)
}

/// 프로세스 그룹 전체에 시그널을 보낸다 (`kill -SIG -- -PGID`).
///
/// 단일 PID 로는 `npm run dev` 가 띄운 vite, uvicorn 이 띄운 chromedriver 처럼
/// 손자 프로세스가 남는다. 그룹째 보내야 실제로 정리된다.
pub fn signal_group(pgid: u32, sig: &str) -> Result<(), String> {
    let out = Command::new("kill")
        .arg(format!("-{sig}"))
        .arg("--")
        .arg(format!("-{pgid}"))
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    // 이미 다 죽어서 그룹이 없는 경우는 성공으로 친다.
    if err.contains("No such process") {
        Ok(())
    } else {
        Err(err)
    }
}

/// hosts 한 줄에 이 호스트 이름이 정확히 있는지 (주석 제외, 부분 문자열은 아님)
pub(crate) fn hosts_line_has(line: &str, domain: &str) -> bool {
    let line = line.split('#').next().unwrap_or("");
    line.split_whitespace().skip(1).any(|h| h.eq_ignore_ascii_case(domain))
}

/// hosts 내용에 이 주소를 넣거나 뺀 결과 (바뀔 것이 없으면 None)
pub(crate) fn hosts_with(hosts: &str, domain: &str, add: bool) -> Option<String> {
    let has = hosts.lines().any(|l| hosts_line_has(l, domain));
    if add {
        if has { return None; }
        Some(format!("{}\n127.0.0.1\t{domain}\n", hosts.trim_end_matches('\n')))
    } else {
        if !has { return None; }
        Some(hosts.lines().filter(|l| !hosts_line_has(l, domain)).collect::<Vec<_>>().join("\n") + "\n")
    }
}

/// 프로젝트 ID가 안전한 사이트 식별자(^[a-z0-9][a-z0-9-]{0,62}$)인지 검증한다.
pub fn is_valid_site_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 63
        && !id.starts_with('-')
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// 브라우저로 열 수 있는 안전한 HTTP/HTTPS URL인지 검증한다.
pub fn is_allowed_http_url(url: &str) -> bool {
    let rest = if let Some(r) = url.strip_prefix("http://") {
        r
    } else if let Some(r) = url.strip_prefix("https://") {
        r
    } else {
        return false;
    };
    !rest.is_empty() && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// hosts 항목에 쓸 수 있는 안전한 `*.localhost` 도메인인지 검증하고 정규화한다.
pub fn valid_hosts_domain(domain: &str) -> Result<String, String> {
    if domain.chars().any(|c| c.is_control() || c.is_whitespace() || c == '#') {
        return Err(format!("invalid hosts domain: {domain}"));
    }
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let Some(head) = d.strip_suffix(".localhost") else {
        return Err(format!("hosts domain must end with .localhost: {domain}"));
    };
    if head.is_empty() || d.len() > 253 {
        return Err(format!("invalid hosts domain length: {domain}"));
    }
    for label in head.split('.') {
        let ok = !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !ok {
            return Err(format!("invalid hosts domain label '{label}' in {domain}"));
        }
    }
    Ok(d)
}

/// 고정 루트 헬퍼를 stdin 입력과 함께 실행한다.
pub(crate) fn run_privileged_helper(args: &[&str], stdin_data: Option<&[u8]>) -> Result<std::process::Output, String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut cmd = Command::new("sudo");
    cmd.arg("-n").arg(super::PRIVILEGED_HELPER).args(args);
    cmd.stdin(if stdin_data.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if let Some(data) = stdin_data {
        if let Some(mut w) = child.stdin.take() {
            w.write_all(data).map_err(|e| e.to_string())?;
        }
    }
    child.wait_with_output().map_err(|e| e.to_string())
}

pub fn update_hosts(domain: &str, add: bool) -> Result<(), String> {
    let normalized = valid_hosts_domain(domain)?;
    let hosts = fs::read_to_string("/etc/hosts").map_err(|e| e.to_string())?;
    if hosts_with(&hosts, &normalized, add).is_none() {
        return Ok(());
    }

    let op = if add { "add" } else { "remove" };
    let out = run_privileged_helper(&["hosts", op, &normalized], None)?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("/etc/hosts update failed (re-run install-sudoers.sh): {err}"))
    }
}

/// sudo 폴백 없이 로그 파일의 마지막 `max_lines`줄만 직접 읽는다 (서버 로그, 예약 작업 로그용).
pub fn read_log_direct(path: &str, max_lines: usize) -> Result<String, String> {
    if !Path::new(path).exists() {
        return Err(format!("{}\n{path}", tr("로그 파일이 아직 없습니다:")));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    Ok(crate::domain::eondctl::strip_ansi(&tail_lines(&String::from_utf8_lossy(&bytes), max_lines)))
}

/// 로그 파일의 마지막 `max_lines`줄을 읽어 반환한다.
///
/// macOS에서는 httpd가 사용자 권한으로 동작하므로 sudo 폴백을 전혀 사용하지 않는다.
/// Linux에서는 권한 오류가 난 경우 오직 root 소유 `/var/log/apache2/{id}.error.log`에 대해서만
/// 고정 루트 헬퍼(`read-log <id> <lines>`)로 폴백한다.
pub fn read_log(path: &str, max_lines: usize) -> Result<String, String> {
    if !Path::new(path).exists() {
        // vhost ErrorLog 안내는 Apache 에러 로그에만 (서버 출력/예약 작업 로그는 실행해야 생긴다)
        let hint = if path.ends_with(".error.log") {
            format!("\n\n{}", tr("(프로젝트를 한 번 '수정 → 저장'하면 vhost에 전용 ErrorLog가 추가됩니다.)"))
        } else {
            String::new()
        };
        return Err(format!("{}\n{path}{hint}", tr("로그 파일이 아직 없습니다:")));
    }

    match std::fs::read(path) {
        Ok(bytes) => Ok(crate::domain::eondctl::strip_ansi(&tail_lines(&String::from_utf8_lossy(&bytes), max_lines))),
        Err(direct_err) => {
            #[cfg(target_os = "macos")]
            {
                Err(format!("cannot read log file directly: {direct_err}"))
            }
            #[cfg(target_os = "linux")]
            {
                let Some(site_id) = super::apache_error_log_id(path) else {
                    return Err(format!("cannot read log file without elevated privileges: {direct_err}"));
                };
                let clamped = max_lines.clamp(1, 10000).to_string();
                let out = run_privileged_helper(&["read-log", &site_id, &clamped], None)?;
                if out.status.success() {
                    Ok(crate::domain::eondctl::strip_ansi(&String::from_utf8_lossy(&out.stdout)))
                } else {
                    Err(format!(
                        "{}\n{}",
                        tr("로그를 읽을 수 없습니다 (권한). sudoers 설정이 필요할 수 있습니다."),
                        String::from_utf8_lossy(&out.stderr).trim()
                    ))
                }
            }
        }
    }
}

/// 로그 파일을 비운다(truncate). 검증된 Apache 에러 로그만 허용한다.
/// macOS는 사용자 권한 O_NOFOLLOW로 직접 비우고, Linux는 고정 루트 헬퍼를 사용한다.
pub fn clear_log(path: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err(tr("비울 로그 파일이 없습니다.").to_string());
    }
    let Some(site_id) = super::apache_error_log_id(path) else {
        return Err("refusing to clear non-Apache log path".to_string());
    };
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x0100;
        let _ = site_id;
        fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .custom_flags(O_NOFOLLOW)
            .open(path)
            .map(|_| ())
            .map_err(|e| format!("failed to truncate log file: {e}"))
    }
    #[cfg(target_os = "linux")]
    {
        let out = run_privileged_helper(&["clear-log", &site_id], None)?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(format!(
                "{}\n{err}",
                tr("로그를 비우지 못했습니다. install-sudoers.sh를 다시 실행해 truncate 규칙을 추가하세요.")
            ))
        }
    }
}

/// 문자열에서 마지막 n줄만 추출한다.
fn tail_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}


#[cfg(test)]
mod tests {
    use super::*;

    /// 끝난 dev server 는 좀비로 남지 않아야 하고, 그 와중에도
    /// 다른 명령의 output() 은 종료 코드를 정상으로 받아야 한다.
    #[test]
    fn spawned_server_is_reaped_without_breaking_output() {
        let pid = spawn_in_new_group("true", &[], "/", None).unwrap();
        let mut reaped = false;
        for _ in 0..100 {
            if !crate::platform::process_alive(pid) {
                reaped = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(reaped, "종료된 서버가 좀비로 남았습니다");
        let out = Command::new("true").output().expect("output() 이 실패했습니다");
        assert!(out.status.success());
    }
}

#[cfg(test)]
mod hosts_tests {
    use super::*;

    #[test]
    fn hosts_match_exact_name_only() {
        let h = "127.0.0.1\tlocalhost\n127.0.0.1\tyncare.localhost\n127.0.0.1\tv1.yncare.localhost\n";
        // 빼기: yncare 만 빠지고 v1.yncare 는 남는다
        let out = hosts_with(h, "yncare.localhost", false).unwrap();
        assert!(!out.lines().any(|l| hosts_line_has(l, "yncare.localhost")));
        assert!(out.lines().any(|l| hosts_line_has(l, "v1.yncare.localhost")));
        // 넣기: v1.yncare 가 있어도 yncare 는 따로 들어간다
        let h2 = "127.0.0.1\tv1.yncare.localhost\n";
        assert!(hosts_with(h2, "yncare.localhost", true).unwrap().contains("127.0.0.1\tyncare.localhost"));
        assert!(hosts_with(h2, "v1.yncare.localhost", true).is_none());
        assert!(!hosts_line_has("# 127.0.0.1 yncare.localhost", "yncare.localhost"));
    }

    #[test]
    fn site_id_and_http_url_validation() {
        assert!(is_valid_site_id("demo"));
        assert!(is_valid_site_id("my-app-1"));
        for bad in ["", "../etc", "-dash", "a/b", "Upper", "a b", "a\nb"] {
            assert!(!is_valid_site_id(bad), "site id should be rejected: {bad:?}");
        }

        assert!(is_allowed_http_url("http://demo.localhost"));
        assert!(is_allowed_http_url("https://eond.com/path?a=1"));
        for bad in [
            "file:///System/Applications/Calculator.app",
            "javascript:alert(1)",
            "/etc/hosts",
            "http://",
            "https://demo.localhost\nopen",
            "http://demo.localhost foo",
            "-a Calculator",
        ] {
            assert!(!is_allowed_http_url(bad), "url should be rejected: {bad:?}");
        }
    }

    #[test]
    fn sudoers_scripts_contain_zero_wildcards_no_raw_stdin_vhost_and_no_macos_root_httpd() {
        for rel in ["scripts/macos/install-sudoers.sh", "scripts/linux/install-sudoers.sh"] {
            let content = fs::read_to_string(rel).unwrap_or_else(|e| panic!("read {rel}: {e}"));
            for line in content.lines() {
                if line.contains("NOPASSWD:") {
                    assert!(
                        !line.contains('*'),
                        "{rel} contains wildcard in sudoers rule: {line}"
                    );
                }
            }
            assert!(!content.contains("RULES=/tmp/localman-sudoers"), "{rel} uses fixed /tmp path");
            assert!(!content.contains("/tmp/localman_hosts"), "{rel} references /tmp/localman_hosts");
            assert!(!content.contains("/tmp/localman_vhost_"), "{rel} references /tmp/localman_vhost_");
            assert!(!content.contains("update-hosts)"), "{rel} still accepts arbitrary stdin hosts");
            assert!(!content.contains("dd bs=1024"), "{rel} still pipes raw stdin via dd");
        }

        let mac = fs::read_to_string("scripts/macos/install-sudoers.sh").unwrap();
        let mac_helper = mac
            .split("<< 'HELPER_EOF'\n")
            .nth(1)
            .and_then(|s| s.split("\nHELPER_EOF").next())
            .expect("macOS helper heredoc missing");
        assert!(!mac_helper.contains("httpd-start"), "macOS helper must not run user-owned apachectl as root");
        assert!(!mac_helper.contains("apachectl"), "macOS helper must not execute Homebrew apachectl as root");
        assert!(!mac_helper.contains("homebrew"), "macOS helper must not reference user-owned Homebrew paths");
        assert!(!mac_helper.contains("read-log)"), "macOS helper must not have root read-log TOCTOU");
        assert!(!mac_helper.contains("clear-log)"), "macOS helper must not have root clear-log TOCTOU");
        assert!(!mac_helper.contains("head -c"), "macOS helper must not read stdin");

        let linux = fs::read_to_string("scripts/linux/install-sudoers.sh").unwrap();
        let linux_helper = linux
            .split("<< 'HELPER_EOF'\n")
            .nth(1)
            .and_then(|s| s.split("\nHELPER_EOF").next())
            .expect("Linux helper heredoc missing");
        assert!(linux_helper.contains("render_vhost_block"), "Linux helper must generate vhost from fixed template");
        assert!(linux_helper.contains("install_trusted_ca_from_stdin"), "Linux trust-ca must validate PEM from stdin");
        assert!(linux_helper.contains("verify_ca_pem_file"), "Linux trust-ca must use strict DER CA verification");
        assert!(!linux_helper.contains("-noout -text"), "Linux trust-ca must never scrape openssl -text output");
        assert!(!linux_helper.contains("-noout -ext"), "Linux trust-ca must not scrape openssl -ext text output");
        assert!(!linux_helper.contains("CA_SRC="), "Linux trust-ca must not copy from user path (TOCTOU)");
        assert!(!linux_helper.contains("TLS_CERTS_DIR="), "Linux write-site must not reference user-owned TLS certs");
        assert!(linux_helper.contains("-no-CApath -no-CAstore"), "install-site-cert must restrict openssl verify to CA_DST only");
        // Verify both extracted helper scripts pass bash -n syntax check
        for (name, body) in [("mac-helper", mac_helper), ("linux-helper", linux_helper)] {
            let tmp = crate::domain::test_util::TmpDir::new(name);
            let path = tmp.0.join("helper.sh");
            fs::write(&path, body).unwrap();
            let status = Command::new("bash").args(["-n", "--"]).arg(&path).status().unwrap();
            assert!(status.success(), "{name} failed bash -n");
        }

        // End-to-end regression test of Linux trust-ca verifier against real rcgen CA and nsComment forged CA
        let openssl_bin = ["/opt/homebrew/bin/openssl", "/usr/local/bin/openssl", "/usr/bin/openssl"]
            .into_iter()
            .find(|p| {
                Command::new(p)
                    .arg("version")
                    .output()
                    .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("OpenSSL"))
                    .unwrap_or(false)
            });
        if let Some(openssl_bin) = openssl_bin {
            let tmp = crate::domain::test_util::TmpDir::new("ca-verify-test");
            let funcs = linux_helper
                .split("case \"${1:-}\" in")
                .next()
                .expect("linux helper case block missing")
                .replace("__OPENSSL__", openssl_bin)
                .replace("__USER_HOME__", "/tmp");
            let funcs_path = tmp.0.join("funcs.sh");
            fs::write(&funcs_path, funcs).unwrap();

            // 1) Genuine LocalMan CA generated by tls::ca_params must PASS
            let key = rcgen::KeyPair::generate().unwrap();
            let na = time::OffsetDateTime::now_utc() + time::Duration::days(30);
            let good_ca = crate::domain::tls::ca_params("LocalMan Local CA", na).self_signed(&key).unwrap();
            let good_path = tmp.0.join("good.pem");
            fs::write(&good_path, good_ca.pem()).unwrap();

            let run_verify = |pem_path: &Path| -> bool {
                Command::new("bash")
                    .args([
                        "-c",
                        &format!(
                            "source '{}' && verify_ca_pem_file '{}'",
                            funcs_path.display(),
                            pem_path.display()
                        ),
                    ])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false)
            };

            assert!(run_verify(&good_path), "genuine LocalMan CA must pass verify_ca_pem_file");

            // 2) Forged CA using nsComment newline injection to spoof Name Constraints must FAIL
            let forged_ns = tmp.0.join("forged-nscomment.pem");
            let ok = Command::new(openssl_bin)
                .args([
                    "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                    "-keyout", "/dev/null", "-days", "1",
                    "-subj", "/O=LocalMan/CN=LocalMan Local CA",
                    "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0",
                    "-addext", "2.16.840.1.113730.1.13=DER:16:37:78:0a:20:58:35:30:39:76:33:20:4e:61:6d:65:20:43:6f:6e:73:74:72:61:69:6e:74:73:3a:20:0a:20:50:65:72:6d:69:74:74:65:64:3a:0a:20:44:4e:53:3a:6c:6f:63:61:6c:68:6f:73:74",
                    "-out",
                ])
                .arg(&forged_ns)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(ok, "openssl failed to build nsComment test cert");
            assert!(!run_verify(&forged_ns), "nsComment spoofed CA MUST be rejected");

            // 3) CA with DNS:localhost Permitted but missing IP exclusions must FAIL
            let no_ip_excl = tmp.0.join("no-ip-excl.pem");
            let ok2 = Command::new(openssl_bin)
                .args([
                    "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                    "-keyout", "/dev/null", "-days", "1",
                    "-subj", "/O=LocalMan/CN=LocalMan Local CA",
                    "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0",
                    "-addext", "nameConstraints=critical,permitted;DNS:localhost",
                    "-out",
                ])
                .arg(&no_ip_excl)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(ok2);
            assert!(!run_verify(&no_ip_excl), "CA without IP exclusions MUST be rejected");

            // 4) CA with wrong RFC2253 Subject must FAIL
            let bad_subj = tmp.0.join("bad-subj.pem");
            let ok3 = Command::new(openssl_bin)
                .args([
                    "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                    "-keyout", "/dev/null", "-days", "1",
                    "-subj", "/O=LocalMan/CN=Evil CA",
                    "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0",
                    "-addext", "nameConstraints=critical,permitted;DNS:localhost,excluded;IP:0.0.0.0/0.0.0.0,excluded;IP:0::/0::",
                    "-out",
                ])
                .arg(&bad_subj)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(ok3);
            assert!(!run_verify(&bad_subj), "CA with wrong subject MUST be rejected");

            // 5) Forged CA with real nameConstraints DER containing newline + fake Excluded inside dNSName must FAIL
            //    (Opus R3 proof-of-concept: Permitted dNSName = "localhost\nExcluded:\nIP:0.0.0.0/0.0.0.0\nIP:0:0:0:0:0:0:0:0/0:0:0:0:0:0:0:0")
            let forged_nc_nl = tmp.0.join("forged-nc-newline.pem");
            let payload = b"localhost\nExcluded:\nIP:0.0.0.0/0.0.0.0\nIP:0:0:0:0:0:0:0:0/0:0:0:0:0:0:0:0";
            let mut der = Vec::new();
            // NameConstraints SEQUENCE { [0] { SEQUENCE { [2] IA5String(payload) } } }
            let dns_len = payload.len() as u8;
            let gs_len = dns_len + 2;
            let perm_len = gs_len + 2;
            let seq_len = perm_len + 2;
            der.extend_from_slice(&[0x30, seq_len, 0xa0, perm_len, 0x30, gs_len, 0x82, dns_len]);
            der.extend_from_slice(payload);
            let der_hex = der.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":");
            let ok4 = Command::new(openssl_bin)
                .args([
                    "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                    "-keyout", "/dev/null", "-days", "1",
                    "-subj", "/O=LocalMan/CN=LocalMan Local CA",
                    "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0",
                    "-addext", &format!("2.5.29.30=critical,DER:{der_hex}"),
                    "-out",
                ])
                .arg(&forged_nc_nl)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(ok4, "openssl failed to build R3 dNSName newline forged CA");
            assert!(!run_verify(&forged_nc_nl), "dNSName newline spoofed nameConstraints CA MUST be rejected");
        }

        // hosts domain validation only allows *.localhost
        assert!(valid_hosts_domain("demo.localhost").is_ok());
        assert!(valid_hosts_domain("v1.yncare.localhost").is_ok());
        for bad in ["google.com", "localhost", ".localhost", "a b.localhost", "x.localhost\n1.2.3.4 evil.com"] {
            assert!(valid_hosts_domain(bad).is_err(), "hosts domain should be rejected: {bad:?}");
        }
    }

    #[test]
    fn clear_log_rejects_non_apache_paths() {
        let dir = crate::domain::test_util::TmpDir::new("unix-log-sec");
        dir.write("secret.log", "data");
        let p = dir.0.join("secret.log");
        let err = clear_log(&p.to_string_lossy()).unwrap_err();
        assert!(err.contains("non-Apache"), "unexpected err: {err}");
    }

    #[test]
    fn database_rs_has_no_cmdline_password_flag() {
        let content = fs::read_to_string("src/domain/database.rs").unwrap();
        assert!(!content.contains("-p{password}"), "found -p{{password}} in database.rs");
        assert!(!content.contains("-p{admin_pw}"), "found -p{{admin_pw}} in database.rs");
    }
}
