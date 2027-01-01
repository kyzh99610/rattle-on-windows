//! Unpacks an archive with a Linux system into a folder, with its links and its permissions.

use crate::steps::Result;
use crate::{setup, tree};
use std::io::{BufReader, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

const BLOCK: usize = 512;

fn text(field: &[u8]) -> String { String::from_utf8_lossy(field.split(|&b| b == 0).next().unwrap_or(field)).into_owned() }

/// Numbers are octal digits, or the bytes themselves if the first one says so.
fn number(field: &[u8]) -> u64 {
    if field[0] & 0x80 != 0 { return field[1..].iter().fold(0, |n, &b| n << 8 | b as u64); }
    field.iter().filter(|b| (b'0'..=b'7').contains(b)).fold(0, |n, &b| n << 3 | (b - b'0') as u64)
}

/// The path and the link of the next file, if the archive has them in the newer, longer form.
fn long_names(all: &[u8], path: &mut Option<String>, link: &mut Option<String>, size: &mut Option<u64>) {
    let mut left = all;
    while let Some(space) = left.iter().position(|&b| b == b' ') {
        let Some(line) = std::str::from_utf8(&left[..space]).ok().and_then(|n| n.parse::<usize>().ok()).and_then(|n| left.get(space + 1..n)) else { return };
        let line = String::from_utf8_lossy(line);
        match line.trim_end_matches('\n').split_once('=') {
            Some(("path", value)) => *path = Some(value.into()),
            Some(("linkpath", value)) => *link = Some(value.into()),
            Some(("size", value)) => *size = value.parse().ok(),
            _ => {}
        }
        left = &left[space + 1 + line.len()..];
    }
}

/// Where something from the archive goes. Links in the archive can lead elsewhere in the tree, but never out of it.
fn place(name: &str) -> Result<PathBuf> {
    let name = name.trim_start_matches("./").trim_matches('/');
    if name.split('/').any(|part| part == "..") { return Err(format!("the archive has a file with a strange name: {name}")); }
    tree::follow(tree::absolute(&format!("//{name}")), false).map(PathBuf::from).map_err(|_| format!("the archive's links lead in a circle: {name}"))
}

/// The folder is empty or doesn't exist yet. Returns how many files it has then.
pub fn unpack(archive: &Path, folder: &Path) -> Result<usize> {
    let problem = |e: std::io::Error| format!("{}: {e}", archive.display());
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    tree::tell_cases_apart(folder);
    if !tree::enter(folder) { return Err(format!("{} can't be used", folder.display())); }
    // Windows' own tar reads all kinds of archives, and gives this one the plain form. It can't make the links itself.
    let mut from = PathBuf::from("@").into_os_string();
    from.push(archive);
    let mut tar = setup::windows_own("tar.exe").args(["--format=pax", "-cf", "-"]).arg(from).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("tar.exe, which comes with Windows, can't run: {e}"))?;
    let mut input = BufReader::with_capacity(1 << 20, tar.stdout.take().unwrap());
    // It complains about each file whose group has no name, though it has read the file. That is only worth showing if
    // something goes wrong.
    let mut errors = tar.stderr.take().unwrap();
    let said = std::thread::spawn(move || { let mut text = vec![]; let _ = errors.read_to_end(&mut text); String::from_utf8_lossy(&text).into_owned() });
    let (mut count, mut header) = (0, [0u8; BLOCK]);
    let (mut path, mut link, mut size) = (None, None, None);
    while input.read_exact(&mut header).is_ok() && header[0] != 0 {
        let length = size.take().unwrap_or_else(|| number(&header[124..136]));
        let rest = length.next_multiple_of(BLOCK as u64) - length;
        let skip = |input: &mut BufReader<_>, size: u64| std::io::copy(&mut input.by_ref().take(size), &mut std::io::sink()).map(|_| ()).map_err(problem);
        if let kind @ (b'x' | b'g' | b'L' | b'K') = header[156] {
            let mut all = vec![0; length as usize];
            input.read_exact(&mut all).map_err(problem)?;
            skip(&mut input, rest)?;
            match kind { b'x' => long_names(&all, &mut path, &mut link, &mut size), b'L' => path = Some(text(&all)), b'K' => link = Some(text(&all)), _ => {} }
            continue;
        }
        let prefix = if &header[257..262] == b"ustar" { text(&header[345..500]) } else { String::new() };
        let name = path.take().unwrap_or_else(|| if prefix.is_empty() { text(&header[..100]) } else { format!("{prefix}/{}", text(&header[..100])) });
        let target = link.take().unwrap_or_else(|| text(&header[157..257]));
        let to = place(&name)?;
        let wrong = |e: std::io::Error| format!("{}: {e}", to.display());
        let mode = number(&header[100..108]) as u32 & 0o7777;
        let wide = || to.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
        let owner = [number(&header[108..116]) as u32, number(&header[116..124]) as u32];
        let keep_owner = || if owner != [0; 2] { tree::set_owner_of(&wide(), owner, header[156] == b'2'); };
        if header[156] != b'5' && let Some(parent) = to.parent() { std::fs::create_dir_all(parent).map_err(wrong)?; }
        match header[156] {
            b'5' => {
                std::fs::create_dir_all(&to).map_err(wrong)?;
                if mode != 0o755 { tree::set_mode_of(&wide(), 0o040000, mode, false); }
            }
            b'2' => tree::make_link(&target, &to.to_string_lossy()).map_err(|e| wrong(std::io::Error::from_raw_os_error(e as i32)))?,
            b'1' => std::fs::hard_link(place(&target)?, &to).map_err(wrong)?,
            0 | b'0' | b'7' => {
                let mut file = std::fs::File::create(&to).map_err(wrong)?;
                let mut left = input.by_ref().take(length);
                if std::io::copy(&mut left, &mut file).map_err(wrong)? != length { return Err(format!("{} is cut short", archive.display())); }
                file.flush().map_err(wrong)?;
                if mode != 0o644 { tree::set_mode(std::os::windows::io::AsRawHandle::as_raw_handle(&file) as _, 0o100000, mode); }
                let _ = file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(number(&header[136..148])));
                drop(file);
                keep_owner();
                skip(&mut input, rest)?;
                count += 1;
                continue;
            }
            // Devices and pipes. Programs here find those in `/dev` without files.
            _ => {}
        }
        keep_owner();
        skip(&mut input, length + rest)?;
        count += 1;
    }
    let _ = std::io::copy(&mut input, &mut std::io::sink());
    let (ended, said) = (tar.wait(), said.join().unwrap_or_default());
    let problems: Vec<&str> = said.lines().filter(|line| !line.contains("translate") && !line.contains("previous errors")).collect();
    if ended.is_err() || count == 0 || !problems.is_empty() { return Err(format!("Windows' tar.exe can't read {}. {}", archive.display(), problems.join("\n"))); }
    for name in ["dev/shm", "dev/pts", "proc", "sys", "tmp", "root", "run"] { let _ = std::fs::create_dir_all(place(name)?); }
    Ok(count)
}
