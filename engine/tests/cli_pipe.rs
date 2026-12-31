//! The listing flags print and exit without the alternate screen, so they get
//! piped into `head`. A reader that hangs up early is not an error.

use std::process::{Command, Stdio};

/// Runs `nihilurk <flag>` with stdout wired to a pipe nobody reads, so the
/// first write fails with a broken pipe.
fn run_into_closed_pipe(flag: &str) -> (bool, String) {
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let out = Command::new(env!("CARGO_BIN_EXE_nihilurk"))
        .arg(flag)
        .stdout(Stdio::from(writer))
        .stderr(Stdio::piped())
        .output()
        .expect("spawn nihilurk");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_listing_into_a_closed_pipe_exits_quietly() {
    for flag in ["-content", "-help", "-scores"] {
        let (ok, stderr) = run_into_closed_pipe(flag);
        assert!(ok, "{flag} failed: {stderr}");
        assert!(stderr.is_empty(), "{flag} spoke on stderr: {stderr}");
    }
}

#[test]
fn leaderboard_longhand_prints_what_scores_prints() {
    let dir = std::env::temp_dir().join(format!("nihilurk-lb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let run = |flag: &str| {
        Command::new(env!("CARGO_BIN_EXE_nihilurk"))
            .arg(flag)
            .current_dir(&dir)
            .output()
            .expect("spawn nihilurk")
    };
    let short = run("-scores");
    let long = run("--leaderboard");
    std::fs::remove_dir_all(&dir).ok();
    assert!(long.status.success());
    assert_eq!(short.stdout, long.stdout);
}

#[test]
fn bad_arguments_are_refused() {
    let cases: [(&[&str], &str); 8] = [
        (&["-bogus"], "-bogus"),
        (&["-s", "-5"], "-s -5"),
        (&["-s", "abc"], "-s abc"),
        (&["-s"], "-s"),
        (&["--anim-rate", "fast"], "-anim-rate fast"),
        (&["-anim-rate", "NaN"], "-anim-rate NaN"),
        (&["-b", "-am"], "-b -am"),
        (&["-pride"], "-pride"),
    ];
    for (args, quoted) in cases {
        let out = Command::new(env!("CARGO_BIN_EXE_nihilurk"))
            .args(args)
            .output()
            .expect("spawn nihilurk");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim(),
            format!("invalid argument {quoted}. Please see -help for more information"),
            "{args:?}"
        );
        assert!(!out.status.success(), "{args:?} exited as if it worked");
    }
}

/// An argument that is not UTF-8 is refused like any other bad one.
#[cfg(target_os = "linux")]
#[test]
fn an_argument_that_is_not_utf_8_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let out = Command::new(env!("CARGO_BIN_EXE_nihilurk"))
        .arg(std::ffi::OsStr::from_bytes(b"bae\xff"))
        .output()
        .expect("spawn nihilurk");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("invalid argument bae"), "{stderr}");
    assert_eq!(out.status.code(), Some(1));
}

/// Every other refusal tells the shell it failed, too.
#[test]
fn a_refusal_exits_with_a_failure() {
    let cases: [&[&str]; 5] = [
        &["-fast", "-endless"],
        &["-am", "no such thing"],
        &["-b", "nihil", "-am", "dragon"],
        &["-ns", "stray"],
        &["-keymap", "/nonexistent/keymap.txt"],
    ];
    for args in cases {
        let out = Command::new(env!("CARGO_BIN_EXE_nihilurk"))
            .args(args)
            .output()
            .expect("spawn nihilurk");
        assert_eq!(out.status.code(), Some(1), "{args:?}");
    }
}

#[test]
fn fast_and_endless_cannot_be_combined() {
    for args in [["-fast", "-endless"], ["--endless", "--bullet"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_nihilurk"))
            .args(args)
            .output()
            .expect("spawn nihilurk");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("-fast") && stderr.contains("-endless") && stderr.contains("one"),
            "{args:?} said: {stderr}"
        );
    }
}

#[test]
fn a_name_with_control_characters_or_over_thirteen_characters_is_refused() {
    let dir = std::env::temp_dir().join(format!("nihilurk-name-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    for name in [
        "bae\x1b[31m",
        "abcdefghijklmn",
        "nul",
        "CON",
        "leaderboard",
        "Leaderboard",
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_nihilurk"))
            .arg(name)
            .env("NIHILURK_DATA", &dir)
            .output()
            .expect("spawn nihilurk");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("name"),
            "{name:?} was not refused: {stderr}"
        );
        assert!(!stderr.contains('\x1b'), "the refusal echoed an escape");
        assert_eq!(out.status.code(), Some(1), "{name:?}");
    }
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    std::fs::remove_dir_all(&dir).ok();
    assert!(
        left.is_empty(),
        "a refused name still wrote files: {left:?}"
    );
}
