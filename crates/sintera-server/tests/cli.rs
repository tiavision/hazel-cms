//! The standalone binary, run as a process.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_sintera"));
    c.env(
        "SINTERA_CMS__MODELS_DIR",
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../models"),
    );
    c.env_remove("SINTERA_CONFIG").env_remove("SINTERA_LISTEN");
    c
}

#[test]
fn openapi_prints_both_specs() {
    for (flag, path) in [
        ("--public", "/api/v1/pages"),
        ("--admin", "/admin/api/collections/pages/entries"),
    ] {
        let out = bin()
            .args(["openapi", flag])
            .env("SINTERA_CMS__BASE_PATH", "/cms")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let spec: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(spec["openapi"], "3.1.0");
        assert_eq!(spec["servers"][0]["url"], "/cms");
        assert!(spec["paths"].get(path).is_some(), "{flag} lacks {path}");
    }
}

#[test]
fn check_models_reports_and_fails_on_errors() {
    let out = bin().arg("check-models").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("pages") && text.contains("tree") && text.contains("2 model(s) OK"),
        "{text}"
    );

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("bad.yaml"), "fields: {}").unwrap();
    let out = bin()
        .arg("check-models")
        .env("SINTERA_CMS__MODELS_DIR", dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("bad.yaml"));
}

#[test]
fn config_file_and_unknown_keys() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sintera.toml");
    std::fs::write(&file, "listen = \"127.0.0.1:0\"\n[cms]\nbase_path = \"/content\"\n").unwrap();
    let out = bin().args(["openapi", "--config"]).arg(&file).output().unwrap();
    let spec: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(spec["servers"][0]["url"], "/content");

    std::fs::write(&file, "lisen = \"x\"\n").unwrap();
    let out = bin().args(["openapi", "--config"]).arg(&file).output().unwrap();
    assert!(
        !out.status.success(),
        "a misspelt key is an error, not silently ignored"
    );
}

struct Server {
    child: Child,
    addr: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(data: &std::path::Path, base: &str) -> Server {
    let mut child = bin()
        .arg("serve")
        .env("SINTERA_LISTEN", "127.0.0.1:0")
        .env("SINTERA_CMS__DATA_DIR", data)
        .env("SINTERA_CMS__BASE_PATH", base)
        .env("RUST_LOG", "warn")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = line
        .trim()
        .strip_prefix("sintera listening on http://")
        .unwrap_or_else(|| panic!("unexpected: {line}"));
    let addr = url.split('/').next().unwrap().to_owned();
    Server { child, addr }
}

/// Creates an API key with the CLI.
fn api_key(data: &std::path::Path, scopes: &[&str]) -> String {
    let mut c = bin();
    c.args(["api-key", "create", "--name", "test"])
        .env("SINTERA_CMS__DATA_DIR", data);
    for s in scopes {
        c.args(["--scope", s]);
    }
    let out = c.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A minimal HTTP/1.1 client, enough for these tests.
fn request(addr: &str, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    request_with(addr, method, path, body, None)
}

fn request_with(addr: &str, method: &str, path: &str, body: Option<&str>, key: Option<&str>) -> (u16, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    let body = body.unwrap_or("");
    let mut ct = if body.is_empty() {
        String::new()
    } else {
        "Content-Type: application/json\r\n".to_owned()
    };
    if let Some(k) = key {
        ct.push_str(&format!("Authorization: Bearer {k}\r\n"));
    }
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{ct}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status = out[9..12].parse().unwrap();
    let body = out
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (status, body)
}

#[test]
fn serves_crud_and_keeps_data_across_restarts() {
    let data = tempfile::tempdir().unwrap();
    let key = api_key(data.path(), &["write:pages"]);
    assert!(key.starts_with("sintera_"), "{key}");
    let id = {
        let server = start(data.path(), "/cms");
        let new_page = Some(r#"{"data":{"title":"Hello"}}"#);
        let path = "/cms/admin/api/collections/pages/entries";
        let (status, _) = request(&server.addr, "POST", path, new_page);
        assert_eq!(status, 401, "the admin API needs a key or a session");
        let (status, body) = request_with(&server.addr, "POST", path, new_page, Some(&key));
        assert_eq!(status, 201, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let id = v["id"].as_str().unwrap().to_owned();
        let (status, _) = request_with(
            &server.addr,
            "POST",
            &format!("/cms/admin/api/collections/pages/entries/{id}/publish"),
            None,
            Some(&key),
        );
        assert_eq!(status, 200);
        let (status, _) = request(&server.addr, "GET", "/admin/api/models", None);
        assert_eq!(status, 404, "nothing is served outside the base path");
        id
    };
    assert!(data.path().join("sintera.db").exists());

    let server = start(data.path(), "/cms");
    let (status, body) = request(&server.addr, "GET", "/cms/api/v1/pages/by-path?path=hello", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(&id));
}

#[test]
fn import_then_export() {
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes");
    std::fs::create_dir_all(notes.join("guides")).unwrap();
    std::fs::write(notes.join("guides/setup.md"), "# Setup\n\nSee [[Start]].\n").unwrap();
    std::fs::write(notes.join("start.md"), "Hello.\n").unwrap();
    let data = dir.path().join("data");
    let run = |args: &[&str]| {
        let out = bin().args(args).env("SINTERA_CMS__DATA_DIR", &data).output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let from = notes.to_str().unwrap();
    let (ok, err) = run(&["import", "--from", from, "--collection", "pages", "--dry-run"]);
    assert!(ok && err.contains("Dry run, nothing written: 3 created"), "{err}");
    let (ok, err) = run(&["import", "--from", from, "--collection", "pages", "--publish"]);
    assert!(
        ok && err.contains("3 created, 0 updated, 0 unchanged, 3 published"),
        "{err}"
    );
    let out = dir.path().join("out");
    let (ok, err) = run(&["export", "--out", out.to_str().unwrap()]);
    assert!(ok, "{err}");
    let setup = std::fs::read_to_string(out.join("pages/guides/setup.md")).unwrap();
    assert!(
        setup.contains("title: Setup") && setup.contains("See [Start](../start.md)."),
        "{setup}"
    );
    // A file in no collection folder fails the run.
    std::fs::write(out.join("stray.md"), "x").unwrap();
    let (ok, err) = run(&["import", "--from", out.to_str().unwrap()]);
    assert!(!ok && err.contains("skipped: stray.md"), "{err}");
}
