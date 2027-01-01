//! An `.exe` that is this loader with a program behind it.

use std::path::Path;

/// The file's last bytes. Before them are the program's parts that aren't empty, a list with the start and the length of
/// each, how many there are, and the length of the whole program. Windows runs no file of over 4 GB, and programs that
/// large are mostly zeros.
const MARK: &[u8; 8] = b"RATTLEW2";
/// Only zeros over at least this length are left out.
const PIECE: usize = 1 << 16;

/// The program behind this loader, if there is one.
pub fn own() -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(std::env::current_exe().ok()?).ok()?;
    let mut end = [0u8; 24];
    file.seek(SeekFrom::End(-24)).ok()?;
    file.read_exact(&mut end).ok()?;
    if &end[16..] != MARK { return None; }
    let word = |bytes: &[u8]| u64::from_le_bytes(bytes.try_into().unwrap()) as usize;
    let (count, length) = (word(&end[..8]), word(&end[8..16]));
    let mut list = vec![0; count.checked_mul(16)?];
    file.seek(SeekFrom::End(-24 - list.len() as i64)).ok()?;
    file.read_exact(&mut list).ok()?;
    let parts: Vec<(usize, usize)> = list.chunks(16).map(|one| (word(&one[..8]), word(&one[8..]))).collect();
    file.seek(SeekFrom::End(-24 - list.len() as i64 - parts.iter().map(|p| p.1 as i64).sum::<i64>())).ok()?;
    let mut program = vec![0; length];
    for (start, size) in parts { file.read_exact(program.get_mut(start..start.checked_add(size)?)?).ok()?; }
    Some(program)
}

pub fn write(program: &Path, to: &Path) -> Result<(), String> {
    let read = |path: &Path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    let mut all = read(&std::env::current_exe().map_err(|e| e.to_string())?)?;
    let program = read(program)?;
    let mut parts: Vec<[usize; 2]> = vec![];
    for (n, piece) in program.chunks(PIECE).enumerate() {
        if piece.iter().all(|&b| b == 0) { continue; }
        all.extend_from_slice(piece);
        match parts.last_mut() { Some([start, size]) if *start + *size == n * PIECE => *size += piece.len(), _ => parts.push([n * PIECE, piece.len()]) }
    }
    let count = [[parts.len(), program.len()]];
    for word in parts.iter().chain(&count).flatten() { all.extend_from_slice(&(*word as u64).to_le_bytes()); }
    all.extend_from_slice(MARK);
    std::fs::write(to, all).map_err(|e| format!("{}: {e}", to.display()))
}
