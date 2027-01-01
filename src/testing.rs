//! Runs a crate's tests, each in a process of its own, and decides as Rattle's `bazel/run_tests.sh` does.

use crate::steps::Result;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const LONGEST: Duration = Duration::from_secs(60);

/// What Rattle's `bazel/harness/protocol.rt` exits with.
const PASSED: i32 = 50;
const RETURNED_AN_ERROR: i32 = 51;
const NO_SUCH_TEST: i32 = 52;
/// What this program exits with after a panic, and when there is no more room.
const PANICKED: i32 = 132;
const NO_ROOM: i32 = 133;

enum End { Status(i32), TimedOut }

/// One test, by its id, and what it wrote to standard error.
fn run_one(program: &Path, id: &str, longest: Duration) -> Result<(End, Vec<u8>)> {
    let this = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(this).arg(program).arg(id).stdin(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let mut errors = child.stderr.take().expect("it was asked for");
    let reader = std::thread::spawn(move || { let mut all = Vec::new(); let _ = errors.read_to_end(&mut all); all });
    let began = Instant::now();
    let end = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? { break End::Status(status.code().unwrap_or(1)); }
        if began.elapsed() > longest {
            let _ = child.kill();
            let _ = child.wait();
            break End::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    Ok((end, reader.join().unwrap_or_default()))
}

/// A panic's message, which follows the last "panicked: " or "panicked at PLACE:" that starts a line, or else the first one.
fn message(errors: &[u8]) -> Option<&[u8]> {
    let errors = errors.strip_suffix(b"\n").unwrap_or(errors);
    let after = |at: usize| -> Option<&[u8]> {
        let rest = errors[at..].strip_prefix(b"panicked")?;
        if let Some(message) = rest.strip_prefix(b": ") { return Some(message); }
        let rest = rest.strip_prefix(b" at ")?;
        let end = rest.iter().position(|b| *b == b'\n')?;
        rest[..end].ends_with(b":").then(|| &rest[end + 1..])
    };
    let starts_a_line = |at: &usize| *at == 0 || errors[at - 1] == b'\n';
    (0..errors.len()).rev().filter(starts_a_line).find_map(after).or_else(|| (0..errors.len()).find_map(after))
}

/// Whether the panic's message has this text, which the compiler's list gives in hexadecimal. With no text, any panic
/// will do, even one without a message.
fn has_message(errors: &[u8], text: &str) -> bool {
    let wanted: Vec<u8> = (0..text.len() / 2).filter_map(|n| u8::from_str_radix(&text[2 * n..2 * n + 2], 16).ok()).collect();
    wanted.is_empty() || message(errors).is_some_and(|m| m.windows(wanted.len()).any(|w| w == wanted))
}

/// Why a test failed, if it did. `expected` is empty or `panics`.
fn reason(expected: &str, text: &str, end: &End, errors: &[u8]) -> Option<String> {
    Some(match (expected, end) {
        ("", End::Status(PASSED)) => return None,
        ("panics", End::Status(PANICKED)) if has_message(errors, text) => return None,
        ("panics", End::Status(PANICKED)) => "panicked without the expected message".into(),
        (_, End::Status(PASSED)) => "didn't panic".into(),
        (_, End::Status(RETURNED_AN_ERROR)) => "returned an error".into(),
        (_, End::Status(PANICKED)) => "panicked".into(),
        (_, End::Status(NO_ROOM)) => "ran out of room".into(),
        (_, End::Status(other)) => format!("status {other}"),
        (_, End::TimedOut) => "timed out".into(),
    })
}

/// Runs the tests of a list, whose lines are `ID NAME [ignored | panics TEXT]`. The result is this program's exit status.
pub fn run(list: &str, programs: &[PathBuf], only: &[String]) -> Result<i32> {
    // The second program is empty if no test does IO.
    let programs: Vec<&PathBuf> = programs.iter().filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() > 0)).collect();
    let (mut passed, mut failed, mut left_out) = (0, 0, 0);
    for line in list.lines() {
        let mut words = line.split(' ');
        let [id, name, expected, text] = [(); 4].map(|()| words.next().unwrap_or(""));
        if !only.is_empty() && !only.iter().any(|word| name.contains(word.as_str())) { left_out += 1; continue; }
        if expected == "ignored" { println!("ignored {name}"); continue; }
        let (mut end, mut errors) = (End::Status(NO_SUCH_TEST), Vec::new());
        for program in &programs {
            (end, errors) = run_one(program, id, LONGEST)?;
            if !matches!(end, End::Status(NO_SUCH_TEST)) { break; }
        }
        match reason(expected, text, &end, &errors) {
            None => { println!("ok      {name}"); passed += 1; }
            Some(why) => {
                let _ = std::io::stderr().write_all(&errors);
                println!("FAILED  {name}: {why}");
                failed += 1;
            }
        }
    }
    println!("{passed} passed, {failed} failed{}", if left_out > 0 { format!(", {left_out} left out") } else { String::new() });
    Ok(i32::from(failed > 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_follows_the_last_panic() {
        assert_eq!(message(b"panicked: first\nnoise\npanicked at src/lib.rs:3:5:\nsecond\n"), Some(&b"second"[..]));
        assert_eq!(message(b"thread panicked: late\n"), Some(&b"late"[..]));
        assert_eq!(message(b"it panicked at once\n"), None);
    }

    #[test]
    fn the_place_is_no_part_of_a_message() {
        assert!(has_message(b"panicked at src/lib.rs:3:5:\nmine\n", "6d696e65"));
        assert!(!has_message(b"panicked at src/lib.rs:3:5:\nmine\n", "6c69622e7273"));
        assert!(has_message(b"", ""));
    }

    #[test]
    fn only_a_test_that_returns_passes() {
        assert!(reason("", "", &End::Status(PASSED), b"").is_none());
        for end in [0, 1, RETURNED_AN_ERROR, NO_SUCH_TEST, PANICKED, NO_ROOM] { assert!(reason("", "", &End::Status(end), b"").is_some(), "{end}"); }
        assert!(reason("panics", "", &End::Status(PASSED), b"").is_some());
        assert!(reason("panics", "", &End::TimedOut, b"").is_some());
    }
}
