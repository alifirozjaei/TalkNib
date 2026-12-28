//! Integration tests for verified model installation against a local HTTP server.
//! No external network access is needed.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;

use talknib_model_manager::{
    ControlAction, InstallOutcome, InstallProgress, ModelCatalog, ModelError, ModelManager,
    ModelState, sha256_hex,
};

// ---------------------------------------------------------------------------
// Deterministic test payloads
// ---------------------------------------------------------------------------

fn pseudo_random(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        out.push((state >> 33) as u8);
    }
    out
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[derive(Clone)]
struct Artifact {
    gzip: Vec<u8>,
    sha256: String,
}

impl Artifact {
    fn new(payload: &[u8]) -> Self {
        let gz = gzip(payload);
        Self {
            sha256: sha256_hex(&gz),
            gzip: gz,
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal HTTP server with Range support and fault injection
// ---------------------------------------------------------------------------

type RequestLog = Arc<Mutex<Vec<(String, Option<String>)>>>;

#[derive(Default)]
struct Faults {
    /// Send only this many body bytes, then close the connection.
    truncate_after: Option<usize>,
    /// Corrupt the body of requests for this path (serve garbage of equal length).
    corrupt_path: Option<String>,
}

struct TestServer {
    port: u16,
    files: Arc<HashMap<String, Artifact>>,
    requests: RequestLog,
    faults: Arc<Mutex<Faults>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start(files: HashMap<String, Artifact>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let files = Arc::new(files);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let faults = Arc::new(Mutex::new(Faults::default()));
        let stop = Arc::new(AtomicBool::new(false));

        let files_c = Arc::clone(&files);
        let requests_c = Arc::clone(&requests);
        let faults_c = Arc::clone(&faults);
        let stop_c = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let files = Arc::clone(&files_c);
                        let requests = Arc::clone(&requests_c);
                        let faults = Arc::clone(&faults_c);
                        thread::spawn(move || {
                            handle_connection(stream, &files, &requests, &faults)
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            files,
            requests,
            faults,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn requests(&self) -> Vec<(String, Option<String>)> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    files: &HashMap<String, Artifact>,
    requests: &Mutex<Vec<(String, Option<String>)>>,
    faults: &Mutex<Faults>,
) {
    // On Windows an accepted socket inherits the listener's non-blocking mode.
    // The accept loop polls with a non-blocking listener, so switch the stream
    // back to blocking before reading the request or setting per-stream timeouts.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    // Read until the end of the request headers.
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => return,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    let mut range: Option<(usize,)> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("range")
        {
            let value = value.trim();
            if let Some(rest) = value.strip_prefix("bytes=")
                && let Some(start) = rest.split('-').next()
                && let Ok(start) = start.parse::<usize>()
            {
                range = Some((start,));
            }
        }
    }
    requests
        .lock()
        .unwrap()
        .push((path.clone(), range.map(|_| value_of_range(&buf))));

    let Some(artifact) = files.get(&path) else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    let (faults, _) = {
        let guard = faults.lock().unwrap();
        (
            Faults {
                truncate_after: guard.truncate_after,
                corrupt_path: guard.corrupt_path.clone(),
            },
            (),
        )
    };
    let total = artifact.gzip.len();
    let start = range.map(|(s,)| s).unwrap_or(0);
    if start >= total {
        let _ = stream.write_all(
            b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        return;
    }
    let mut body: Vec<u8> = artifact.gzip[start..].to_vec();
    if faults.corrupt_path.as_deref() == Some(path.as_str()) {
        for b in body.iter_mut() {
            *b ^= 0xA5;
        }
    }
    let status = if start > 0 {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{total}\r\n",
            total - 1
        )
    } else {
        "HTTP/1.1 200 OK\r\n".to_string()
    };
    let header = format!(
        "{status}Content-Type: application/gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if let Some(limit) = faults.truncate_after {
        body.truncate(limit.min(body.len()));
    }
    let mut response = header.into_bytes();
    response.extend_from_slice(&body);
    let _ = stream.write_all(&response);
    let _ = stream.flush();
    // Half-close and drain until the client closes: dropping the socket right
    // after writing can deliver a TCP RST instead of a clean FIN when the
    // client has not finished reading (a test-server artifact, not HTTP).
    let _ = stream.set_nodelay(true);
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut sink = [0u8; 256];
    while let Ok(n) = stream.read(&mut sink) {
        if n == 0 {
            break;
        }
    }
}

fn value_of_range(buf: &[u8]) -> String {
    let text = String::from_utf8_lossy(buf);
    for line in text.split("\r\n") {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("range")
        {
            return value.trim().to_string();
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------
// Manifest builder
// ---------------------------------------------------------------------------

struct Fixture {
    server: TestServer,
    model_payload: Vec<u8>,
    vad_payload: Vec<u8>,
    dir: std::path::PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let model_payload = pseudo_random(150_000, 42);
        let vad_payload = pseudo_random(20_000, 7);
        let mut files = HashMap::new();
        files.insert("/model.tzf.gz".to_string(), Artifact::new(&model_payload));
        files.insert("/vad.onnx.gz".to_string(), Artifact::new(&vad_payload));
        let server = TestServer::start(files);
        static NEXT_DIR: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "talknib-mm-test-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self {
            server,
            model_payload,
            vad_payload,
            dir,
        }
    }

    fn artifact(&self, path: &str) -> Artifact {
        self.server.files.get(path).unwrap().clone()
    }

    fn manager(&self, version: &str, model_sha: &str) -> ModelManager {
        let vad = self.artifact("/vad.onnx.gz");
        let json = serde_json::json!({
            "schema_version": 1,
            "manifest_version": "test",
            "generated_at": "2026-01-01T00:00:00Z",
            "engine": { "name": "tinyasr", "crate_version": "0.1.0", "api_version": 9 },
            "license": "GPL-3.0-or-later",
            "sources": [{ "name": "test", "url": "https://example.org/models", "revision": "test" }],
            "attribution": "test",
            "shared": [{
                "id": "silero-vad",
                "display_name": "Silero VAD",
                "kind": "vad",
                "required": true,
                "version": "1",
                "filename": "vad.onnx.gz",
                "installed_filename": "silero_vad.onnx",
                "download_url": self.server.url("/vad.onnx.gz"),
                "download_size": vad.gzip.len(),
                "installed_size": self.vad_payload.len(),
                "sha256": vad.sha256,
                "license": "MIT",
                "attribution": "test",
                "engine_version": "tinyasr 0.1.0"
            }],
            "models": [{
                "id": "test-model",
                "engine": "tinyasr",
                "display_name": "Test model",
                "languages": ["en"],
                "language_variants": ["en"],
                "version": version,
                "filename": "model.tzf.gz",
                "installed_filename": "model.tzf",
                "download_url": self.server.url("/model.tzf.gz"),
                "download_size": self.artifact("/model.tzf.gz").gzip.len(),
                "installed_size": self.model_payload.len(),
                "sha256": model_sha,
                "license": "GPL-3.0-or-later",
                "attribution": "test",
                "engine_version": "tinyasr 0.1.0",
                "requires": ["silero-vad"],
                "optional": []
            }]
        });
        let catalog = ModelCatalog::from_json_str(&json.to_string()).unwrap();
        ModelManager::new(Arc::new(catalog), self.dir.join("models"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn install_pause_resume_verify_and_delete() {
    let fx = Fixture::new();
    let sha = fx.artifact("/model.tzf.gz").sha256.clone();
    let manager = fx.manager("1", &sha);

    // First attempt pauses halfway through the model download.
    let mut pause_once = true;
    let outcome = manager
        .install_model("test-model", &mut |progress| {
            if let InstallProgress::Downloading {
                downloaded,
                total,
                id,
            } = &progress
                && id == "test-model"
                && pause_once
                && *downloaded * 2 >= *total
            {
                pause_once = false;
                return ControlAction::Pause;
            }
            ControlAction::Continue
        })
        .unwrap();
    match outcome {
        InstallOutcome::Paused { downloaded, total } => {
            assert!(downloaded > 0 && downloaded < total);
        }
        other => panic!("expected Paused, got {other:?}"),
    }
    // The required shared resource is already installed, the model is paused.
    assert!(manager.shared_is_installed("silero-vad"));
    assert!(matches!(
        manager.state("test-model").unwrap(),
        ModelState::Paused { .. }
    ));
    let partial = manager.partial_download_size("test-model");
    assert!(partial > 0);

    // Second attempt resumes with a Range request and completes.
    let outcome = manager
        .install_model("test-model", &mut |_| ControlAction::Continue)
        .unwrap();
    assert_eq!(outcome, InstallOutcome::Installed);
    assert_eq!(manager.state("test-model").unwrap(), ModelState::Installed);
    assert_eq!(manager.partial_download_size("test-model"), 0);

    // The server saw a Range request starting at the paused offset.
    let requests = fx.server.requests();
    let range_requests: Vec<String> = requests
        .iter()
        .filter(|(path, _)| path == "/model.tzf.gz")
        .filter_map(|(_, range)| range.clone())
        .collect();
    assert!(
        range_requests
            .iter()
            .any(|r| r == &format!("bytes={partial}-")),
        "expected Range bytes={partial}-, saw {range_requests:?}"
    );
    // The VAD was downloaded exactly once and reused.
    assert_eq!(
        requests.iter().filter(|(p, _)| p == "/vad.onnx.gz").count(),
        1
    );

    // Installed content and marker.
    let model_file = manager.model_file("test-model").unwrap();
    assert_eq!(std::fs::read(&model_file).unwrap(), fx.model_payload);
    let report = manager.verify_model("test-model").unwrap();
    assert!(report.ok, "verify failed: {report:?}");
    assert_eq!(report.actual_size, fx.model_payload.len() as u64);
    assert_eq!(
        std::fs::read(manager.shared_file("silero-vad").unwrap()).unwrap(),
        fx.vad_payload
    );

    // Storage usage reflects both files and no leftover downloads.
    let usage = manager.storage_usage();
    assert!(usage.models_bytes >= fx.model_payload.len() as u64);
    assert!(usage.shared_bytes >= fx.vad_payload.len() as u64);
    assert_eq!(usage.downloads_bytes, 0);

    // Active model protection.
    manager.set_active_model(Some("test-model")).unwrap();
    assert_eq!(
        manager.delete_model("test-model").unwrap_err(),
        ModelError::ModelInUse("test-model".into())
    );
    assert_eq!(manager.state("test-model").unwrap(), ModelState::Installed);
    manager.set_active_model(None).unwrap();
    manager.delete_model("test-model").unwrap();
    assert_eq!(
        manager.state("test-model").unwrap(),
        ModelState::NotInstalled
    );
    assert_eq!(
        manager.delete_model("test-model").unwrap_err(),
        ModelError::NotInstalled("test-model".into())
    );
    // Shared resources survive model deletion and leave no partial files behind.
    assert!(manager.shared_is_installed("silero-vad"));
}

#[test]
fn interrupted_transfer_keeps_partial_and_resumes() {
    let fx = Fixture::new();
    let sha = fx.artifact("/model.tzf.gz").sha256.clone();
    let manager = fx.manager("1", &sha);

    // Let the first model request be cut off after 70 000 body bytes (more
    // than one read buffer, so the partial file is non-empty on disk).
    fx.server.faults.lock().unwrap().truncate_after = Some(70_000);
    let result = manager.install_model("test-model", &mut |_| ControlAction::Continue);
    assert!(result.is_err(), "truncated transfer must fail: {result:?}");
    assert!(!manager.model_dir("test-model").exists());
    // Depending on how much of the body reached the disk before the connection
    // dropped, the model is resumable (`Paused`) or starts over (`NotInstalled`).
    // Either way it must never look installed.
    let partial = manager.partial_download_size("test-model");
    let total = manager.catalog().model("test-model").unwrap().download_size;
    assert!(partial < total);
    let state = manager.state("test-model").unwrap();
    if partial > 0 {
        assert!(matches!(state, ModelState::Paused { downloaded, .. } if downloaded == partial));
    } else {
        assert_eq!(state, ModelState::NotInstalled);
    }

    // Network recovers: resume finishes the install.
    fx.server.faults.lock().unwrap().truncate_after = None;
    let outcome = manager
        .install_model("test-model", &mut |_| ControlAction::Continue)
        .unwrap();
    assert_eq!(outcome, InstallOutcome::Installed);
    assert!(manager.verify_model("test-model").unwrap().ok);
}

#[test]
fn corrupt_download_never_replaces_a_working_install() {
    let fx = Fixture::new();
    let sha_v1 = fx.artifact("/model.tzf.gz").sha256.clone();
    let manager_v1 = fx.manager("1", &sha_v1);
    manager_v1
        .install_model("test-model", &mut |_| ControlAction::Continue)
        .unwrap();
    assert_eq!(
        manager_v1.state("test-model").unwrap(),
        ModelState::Installed
    );

    // A newer manifest references the same archive name; the server now serves
    // corrupted bytes. The update must fail without touching version 1.
    let manager_v2 = fx.manager("2", &sha_v1);
    fx.server.faults.lock().unwrap().corrupt_path = Some("/model.tzf.gz".into());
    let err = manager_v2
        .install_model("test-model", &mut |_| ControlAction::Continue)
        .unwrap_err();
    match err {
        ModelError::ChecksumMismatch { expected, actual } => {
            assert_eq!(expected, sha_v1);
            assert_ne!(actual, sha_v1);
        }
        other => panic!("expected ChecksumMismatch, got {other:?}"),
    }

    // Version 1 is still intact and still verifies.
    assert_eq!(
        std::fs::read(manager_v2.model_file("test-model").unwrap()).unwrap(),
        fx.model_payload
    );
    assert!(manager_v2.verify_model("test-model").unwrap().ok);
    // The installed files are version 1; against the version 2 manifest the
    // model reports an available update, and no corrupt partial file is kept.
    assert_eq!(
        manager_v2.state("test-model").unwrap(),
        ModelState::UpdateAvailable {
            installed_version: "1".into()
        }
    );
    assert_eq!(manager_v2.partial_download_size("test-model"), 0);
}

#[test]
fn cancel_discards_the_partial_download() {
    let fx = Fixture::new();
    let sha = fx.artifact("/model.tzf.gz").sha256.clone();
    let manager = fx.manager("1", &sha);
    let err = manager
        .install_model("test-model", &mut |progress| match progress {
            InstallProgress::Downloading {
                id,
                downloaded,
                total,
            } if id == "test-model" && downloaded * 2 >= total => ControlAction::Cancel,
            _ => ControlAction::Continue,
        })
        .unwrap_err();
    assert_eq!(err, ModelError::Cancelled);
    assert_eq!(manager.partial_download_size("test-model"), 0);
    assert_eq!(
        manager.state("test-model").unwrap(),
        ModelState::NotInstalled
    );
}

#[test]
fn concurrent_install_of_the_same_model_is_rejected() {
    let fx = Fixture::new();
    let sha = fx.artifact("/model.tzf.gz").sha256.clone();
    let manager = Arc::new(fx.manager("1", &sha));
    let (tx, rx) = std::sync::mpsc::channel();
    let entered = Arc::new(AtomicBool::new(false));

    let m = Arc::clone(&manager);
    let entered_c = Arc::clone(&entered);
    let tx_c = tx.clone();
    let first = thread::spawn(move || {
        m.install_model("test-model", &mut |progress| {
            if matches!(progress, InstallProgress::Downloading { .. })
                && !entered_c.swap(true, Ordering::SeqCst)
            {
                let _ = tx_c.send(());
                // Hold the progress callback until the other thread tried to install.
                thread::sleep(Duration::from_millis(150));
            }
            ControlAction::Continue
        })
    });
    rx.recv().unwrap();
    let second = manager.install_model("test-model", &mut |_| ControlAction::Continue);
    assert_eq!(
        second.unwrap_err(),
        ModelError::AlreadyInProgress("model:test-model".into())
    );
    assert_eq!(first.join().unwrap().unwrap(), InstallOutcome::Installed);
    // Once the first install finished, installing again is a successful no-op.
    assert_eq!(
        manager
            .install_model("test-model", &mut |_| ControlAction::Continue)
            .unwrap(),
        InstallOutcome::Installed
    );
}
