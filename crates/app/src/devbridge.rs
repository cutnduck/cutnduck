//! Debug builds only, and only when CUTNDUCK_DEV_PORT is set: serves the interface and the
//! same commands over HTTP on 127.0.0.1, so the app can be driven from an ordinary browser
//! for automated checks (with the real engine and sound output). Release builds do not
//! contain this.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;

use crate::api::{App, Reply};

/// The app window, once it exists: `POST /eval` runs a script in it (to drive the real
/// window in checks, not just a page served by the bridge).
pub static WINDOW: std::sync::OnceLock<tauri::WebviewWindow> = std::sync::OnceLock::new();

pub fn start(app: Arc<App>, port: u16) {
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("dev bridge: port in use");
    eprintln!("dev bridge: http://127.0.0.1:{port}/");
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let app = app.clone();
            std::thread::spawn(move || {
                if let Err(err) = serve(&app, conn) {
                    eprintln!("dev bridge: {err}");
                }
            });
        }
    });
}

fn ui_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../ui")
}

fn serve(app: &App, mut conn: TcpStream) -> std::io::Result<()> {
    let mut r = BufReader::new(conn.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, target) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or("/").to_string(),
    );
    let mut len = 0usize;
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 || h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
            if k == "content-length" {
                len = v.parse().unwrap_or(0);
            }
            headers.push((k, v));
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    let header = |k: &str| {
        headers
            .iter()
            .find(|h| h.0 == k)
            .map(|h| crate::percent_decode(&h.1))
            .unwrap_or_default()
    };

    let (status, ctype, out): (&str, &str, Vec<u8>) = match (method, target.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => match std::fs::read(ui_dir().join("index.html")) {
            Ok(b) => {
                // in the app window a plugin does this (see main.rs)
                let texts = format!("<head><script>{}</script>", crate::lang::page_script());
                let page = String::from_utf8_lossy(&b).replacen("<head>", &texts, 1);
                ("200 OK", "text/html; charset=utf-8", page.into_bytes())
            }
            Err(err) => ("404 Not Found", "text/plain", err.to_string().into_bytes()),
        },
        ("POST", t) if t.starts_with("/call/") || t.starts_with("/bin/") => {
            let cmd = t.rsplit('/').next().unwrap_or("");
            let args = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
            match app.call(cmd, &args) {
                Ok(Reply::Json(v)) => ("200 OK", "application/json", v.to_string().into_bytes()),
                Ok(Reply::Bytes(b)) => ("200 OK", "application/octet-stream", b),
                Err(err) => ("500 Error", "text/plain; charset=utf-8", err.into_bytes()),
            }
        }
        ("POST", "/eval") => match WINDOW.get() {
            Some(w) => match w.eval(String::from_utf8_lossy(&body)) {
                Ok(()) => ("200 OK", "text/plain", b"ok".to_vec()),
                Err(err) => ("500 Error", "text/plain", err.to_string().into_bytes()),
            },
            None => ("503 Unavailable", "text/plain", b"no window yet".to_vec()),
        },
        // what the person does with the window's own buttons
        ("POST", "/window/maximize" | "/window/unmaximize" | "/window/close") => {
            let r = WINDOW.get().map(|w| match target.as_str() {
                "/window/maximize" => w.maximize(),
                "/window/unmaximize" => w.unmaximize(),
                _ => w.close(),
            });
            match r {
                Some(Ok(())) => ("200 OK", "text/plain", b"ok".to_vec()),
                Some(Err(err)) => ("500 Error", "text/plain", err.to_string().into_bytes()),
                None => ("503 Unavailable", "text/plain", b"no window yet".to_vec()),
            }
        }
        ("POST", "/upload") => match app.upload(
            &header("x-cmd"),
            &header("x-name"),
            &body,
            &serde_json::from_str(&header("x-args")).unwrap_or_default(),
        ) {
            Ok(v) => ("200 OK", "application/json", v.to_string().into_bytes()),
            Err(err) => ("500 Error", "text/plain; charset=utf-8", err.into_bytes()),
        },
        _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
    };
    write!(
        conn,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n",
        out.len()
    )?;
    conn.write_all(&out)?;
    Ok(())
}
