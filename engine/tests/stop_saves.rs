//! A run told to stop from outside is saved, not lost: the process gets a
//! SIGTERM, or the terminal it plays in closes. Linux only, because the pty
//! comes from util-linux's `script`.
#![cfg(target_os = "linux")]

use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const READY: &[u8] = b"nihilurk;ready";
const PATIENCE: Duration = Duration::from_secs(20);

struct Run {
    script: Child,
    pid: String,
    data: PathBuf,
}

impl Run {
    /// Starts the game in a pty and waits until it blocks for its first key.
    fn start(tag: &str, args: &str) -> Self {
        let data = std::env::temp_dir().join(format!("nihilurk-stop-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        let game = env!("CARGO_BIN_EXE_nihilurk");
        let mut script = Command::new("script")
            .arg("-qec")
            .arg(format!(
                "echo $$ > \"$NIHILURK_DATA/pid\"; exec '{game}' {args}"
            ))
            .arg("/dev/null")
            .env("SHELL", "/bin/sh")
            .env("NIHILURK_DATA", &data)
            .env("NIHILURK_READY", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn script");
        let mut screen = BufReader::new(script.stdout.take().unwrap());
        read_until_ready(&mut screen);
        std::thread::spawn(move || std::io::copy(&mut screen, &mut std::io::sink()));
        let pid = std::fs::read_to_string(data.join("pid")).unwrap();
        let pid = pid.trim().to_string();
        Self { script, pid, data }
    }

    fn signal(&self, signal: &str) {
        let sent = Command::new("kill").args([signal, &self.pid]).status();
        assert!(sent.unwrap().success());
    }

    /// Waits for the game itself to be gone, however it was started.
    fn wait_until_gone(&self) {
        let process = Path::new("/proc").join(&self.pid);
        let started = Instant::now();
        while process.exists() {
            assert!(started.elapsed() < PATIENCE, "the game never stopped");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn saves(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != "pid")
            .collect();
        names.sort();
        names
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-KILL", &self.pid])
            .stderr(Stdio::null())
            .status();
        let _ = self.script.kill();
        let _ = self.script.wait();
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

fn read_until_ready(screen: &mut impl Read) {
    let mut seen = Vec::new();
    let mut byte = [0u8];
    while !seen.ends_with(READY) {
        let read = screen.read(&mut byte).unwrap();
        let text = String::from_utf8_lossy(&seen);
        assert_eq!(read, 1, "the game ended before its first key: {text}");
        seen.push(byte[0]);
    }
}

#[test]
fn a_run_asked_to_stop_is_saved() {
    for signal in ["-TERM", "-HUP"] {
        let run = Run::start(&signal[1..], "lurker -s 1");
        run.signal(signal);
        run.wait_until_gone();
        assert_eq!(run.saves(), ["lurker.sav"], "{signal}");
    }
}

#[test]
fn a_run_whose_terminal_closes_is_saved() {
    let mut run = Run::start("closed", "lurker -s 1");
    run.script.kill().unwrap();
    run.script.wait().unwrap();
    run.wait_until_gone();
    assert_eq!(run.saves(), ["lurker.sav"]);
}

#[test]
fn a_run_that_is_not_to_be_saved_stops_without_a_file() {
    let run = Run::start("no-save", "lurker -s 1 -ns");
    run.signal("-TERM");
    run.wait_until_gone();
    assert!(run.saves().is_empty());
}
