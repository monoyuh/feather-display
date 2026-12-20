use feather::client_protocol::SolidLayer;
use feather::ClientSession;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct HeadlessServer {
    child: Child,
    socket_path: PathBuf,
}

impl Drop for HeadlessServer {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.socket_path);
    }
}

fn socket_path(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "feather-{label}-{}-{nonce}.sock",
        std::process::id()
    ))
}

#[test]
fn headless_cli_accepts_native_client_requests_without_hardware() {
    let socket_path = socket_path("native-client");
    let mut server = HeadlessServer {
        child: Command::new(env!("CARGO_BIN_EXE_feather"))
            .args([
                "--serve-headless",
                "1280",
                "720",
                socket_path.to_str().unwrap(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        socket_path,
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut session = loop {
        match ClientSession::connect(&server.socket_path) {
            Ok(session) => break session,
            Err(error) => {
                if let Some(status) = server.child.try_wait().unwrap() {
                    panic!("headless server exited before accepting clients: {status}");
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for headless server: {error}"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
    };

    session
        .set(SolidLayer {
            id: 1,
            x: 10,
            y: 10,
            width: 40,
            height: 30,
            color: [20, 40, 60, 255],
        })
        .unwrap();
    session.request_frame().unwrap();
    session.flush().unwrap();
    session.remove(1).unwrap();
    session
        .upload(2, 20, 20, 2, 2, &[1, 2, 3, 255].repeat(4))
        .unwrap();
    drop(session);
    assert!(server.child.try_wait().unwrap().is_none());
}

#[test]
fn headless_cli_rejects_dimensions_over_pixel_memory_budget() {
    let socket_path = socket_path("invalid-size");
    let output = Command::new(env!("CARGO_BIN_EXE_feather"))
        .args([
            "--serve-headless",
            "4096",
            "4096",
            socket_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!socket_path.exists());
}
