//! An `.exe` that is this loader with a program behind it.

use std::path::Path;

/// The file's last bytes, after the program and its length.
const MARK: &[u8; 8] = b"RATTLEW1";

/// The program behind this loader, if there is one.
pub fn own() -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(std::env::current_exe().ok()?).ok()?;
    let mut end = [0u8; 16];
    file.seek(SeekFrom::End(-16)).ok()?;
    file.read_exact(&mut end).ok()?;
    if &end[8..] != MARK { return None; }
    let length = u64::from_le_bytes(end[..8].try_into().unwrap());
    file.seek(SeekFrom::End(-16 - i64::try_from(length).ok()?)).ok()?;
    let mut program = vec![0; length as usize];
    file.read_exact(&mut program).ok()?;
    Some(program)
}

pub fn write(program: &Path, to: &Path) -> Result<(), String> {
    let read = |path: &Path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    let mut all = read(&std::env::current_exe().map_err(|e| e.to_string())?)?;
    let program = read(program)?;
    all.extend_from_slice(&program);
    all.extend_from_slice(&(program.len() as u64).to_le_bytes());
    all.extend_from_slice(MARK);
    std::fs::write(to, all).map_err(|e| format!("{}: {e}", to.display()))
}
