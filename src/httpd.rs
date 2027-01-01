use crate::supervisor::{Options, Shared};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub fn serve(opts: Options, shared: Arc<Shared>, shutdown: Arc<AtomicBool>) -> std::io::Result<()> {
    let listener = TcpListener::bind(&opts.listen)?;
    listener.set_nonblocking(true)?;
    eprintln!("zerotier-ctl: HTTP listening on http://{} (pure Rust controller)", opts.listen);
    let active = Arc::new(AtomicUsize::new(0));

    while !shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                if active.load(Ordering::Relaxed) >= 32 {
                    drop(stream);
                    continue;
                }
                active.fetch_add(1, Ordering::Relaxed);
                let active_c = active.clone();
                let shared_c = shared.clone();
                let opts_c = Options {
                    listen: opts.listen.clone(),
                    data_dir: opts.data_dir.clone(),
                    runtime_dir: opts.runtime_dir.clone(),
                    lan_ip: opts.lan_ip.clone(),
                    lan_bridge: opts.lan_bridge.clone(),
                    pkg_dir: opts.pkg_dir.clone(),
                    zt_bin_override: opts.zt_bin_override.clone(),
                    hooks: opts.hooks,
                };
                thread::spawn(move || {
                    let _ = handle_conn(stream, &opts_c, &shared_c);
                    active_c.fetch_sub(1, Ordering::Relaxed);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(120));
            }
            Err(e) => {
                eprintln!("zerotier-ctl: accept error: {e}");
                thread::sleep(Duration::from_millis(300));
            }
        }
    }
    Ok(())
}

fn handle_conn(mut stream: TcpStream, opts: &Options, shared: &Arc<Shared>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;

    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end;
    loop {
        if let Some(pos) = find_subsequence(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 16 * 1024 {
            write_json(&mut stream, 400, r#"{"ok":false,"error":"请求头过大"}"#)?;
            return Ok(());
        }
        let n = match stream.read(&mut tmp) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(_) => return Ok(()),
        };
        buf.extend_from_slice(&tmp[..n]);
    }

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let raw_path = parts.next().unwrap_or("/").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if content_len > 32 * 1024 {
        write_json(&mut stream, 413, r#"{"ok":false,"error":"请求体过大"}"#)?;
        return Ok(());
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }

    let mut path = raw_path.split('?').next().unwrap_or("/").to_string();
    const UI_ROOT: &str = "/api/v1/rpkg-ui/";
    if let Some(rest) = path.strip_prefix(UI_ROOT) {
        let sub = match rest.find('/') {
            Some(idx) => &rest[idx..],
            None => "/",
        };
        path = if sub.is_empty() { "/".to_string() } else { sub.to_string() };
    }

    match (method.as_str(), path.as_str()) {
        ("GET", "/api/health") | ("GET", "/health") | ("HEAD", "/api/health") | ("HEAD", "/health") => {
            let body = r#"{"ok":true,"controller":"rust"}"#;
            write_response(&mut stream, 200, "application/json; charset=utf-8", body.as_bytes(), method == "HEAD")
        }
        ("GET", "/api/status") => {
            let st = shared.inner.lock().map(|g| g.status.clone()).ok();
            match serde_json::to_vec(&st) {
                Ok(bytes) => write_response(&mut stream, 200, "application/json; charset=utf-8", &bytes, false),
                Err(e) => write_json(&mut stream, 500, &format!(r#"{{"ok":false,"error":"{e}"}}"#)),
            }
        }
        ("POST", "/api/settings") => {
            match serde_json::from_slice::<crate::settings::Settings>(&body) {
                Ok(in_s) => match shared.update_settings(&opts.data_dir, in_s) {
                    Ok(clean) => {
                        let resp = serde_json::json!({"ok": true, "settings": clean}).to_string();
                        write_json(&mut stream, 200, &resp)
                    }
                    Err(e) => write_json(&mut stream, 400, &serde_json::json!({"ok": false, "error": e}).to_string()),
                },
                Err(e) => write_json(&mut stream, 400, &serde_json::json!({"ok": false, "error": format!("配置格式无效: {e}")}).to_string()),
            }
        }
        ("GET", _) | ("HEAD", _) => {
            let name = path.trim_start_matches('/');
            let (ct, content): (&str, &[u8]) = match if name.is_empty() { "index.html" } else { name } {
                "index.html" => ("text/html; charset=utf-8", include_bytes!("../web/index.html").as_slice()),
                "style.css" => ("text/css; charset=utf-8", include_bytes!("../web/style.css").as_slice()),
                "app.js" => ("application/javascript; charset=utf-8", include_bytes!("../web/app.js").as_slice()),
                "assets/ai-badge.svg" => ("image/svg+xml", include_bytes!("../assets/ai-badge.svg").as_slice()),
                _ => {
                    write_json(&mut stream, 404, r#"{"ok":false,"error":"not found"}"#)?;
                    return Ok(());
                }
            };
            write_response(&mut stream, 200, ct, content, method == "HEAD")
        }
        _ => write_json(&mut stream, 405, r#"{"ok":false,"error":"method not allowed"}"#),
    }
}

fn write_json(stream: &mut TcpStream, code: u16, body: &str) -> std::io::Result<()> {
    write_response(stream, code, "application/json; charset=utf-8", body.as_bytes(), false)
}

fn write_response(stream: &mut TcpStream, code: u16, ct: &str, body: &[u8], head_only: bool) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let hdr = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(hdr.as_bytes())?;
    if !head_only {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[allow(dead_code)]
fn _keep_path_type(_: &Path) {}
