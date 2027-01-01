//! C and Rust code that a Rattle program calls.
//!
//! Rattle's compiler doesn't link such code itself. It writes an object that names the functions that it needs, and a C
//! compiler makes an *image* of that, the code and a C library. Then Rattle's linker adds its own program to the image.
//! Here the C compiler is Zig's, as it brings a C library for Linux and needs nothing else on Windows. Rust code is
//! compiled by Cargo, for Linux too.

use crate::project::{Crate, files_in};
use crate::setup;
use crate::steps::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const C_TARGET: &str = "x86_64-linux-musl";
const RUST_TARGET: &str = "x86_64-unknown-linux-musl";
/// Where a program lists the crates, modules and functions whose foreign contracts it takes for true.
pub const AXIOMS: &str = "axioms.txt";
/// The Rust crates that a Rattle crate calls, as Cargo's `[dependencies]` has them.
pub const RUST_DEPS: &str = "rust-deps.toml";
/// Options for the C compiler, one on each line.
const C_OPTIONS: &str = "options.txt";

/// Whether the crate declares functions of another language. In a comment that doesn't count.
fn calls(of: &Crate, language: &str) -> Result<bool> {
    let sign = format!("extern \"{language}\"");
    for (_, file) in files_in(&of.folder.join("src"))? {
        let text = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        if String::from_utf8_lossy(&text).lines().any(|l| !l.trim_start().starts_with("//") && l.contains(&sign)) { return Ok(true); }
    }
    Ok(false)
}

fn has_foreign_code(of: &Crate) -> Result<bool> {
    Ok(of.folder.join("c").is_dir() || of.folder.join(RUST_DEPS).is_file() || calls(of, "C")? || calls(of, "Rust")?)
}

/// The lines of a list that someone wrote, without comments.
pub fn lines(file: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect()
}

/// The crates with foreign code.
pub fn crates_with<'a>(crates: &'a [Crate]) -> Result<Vec<&'a Crate>> {
    let mut found = Vec::new();
    for c in crates { if has_foreign_code(c)? { found.push(c); } }
    Ok(found)
}

/// What the program `of` takes for true about foreign code. Every crate that has some needs to be named there, as C code
/// can run even if nobody calls it.
pub fn axioms(of: &Path, foreign: &[&Crate]) -> Result<Vec<String>> {
    let (file, mut words) = (of.join(AXIOMS), Vec::new());
    let named = lines(&file);
    for c in foreign {
        if named.iter().any(|path| path.split("::").next() == Some(c.name.as_str())) { continue; }
        return Err(format!("{0} calls C or Rust code, and no proof covers what that does. If you trust what {0} says about it, add a line to {1}: \
            `{0}` for all of it, or names like `{0}::some_function`. Or try the program without a proof, with --unproved.", c.name, file.display()));
    }
    for path in named { words.extend(["--axiom".to_string(), path]); }
    Ok(words)
}

fn run(command: &mut Command, what: &str) -> Result<()> {
    let status = command.status().map_err(|e| format!("{} can't run: {e}", command.get_program().to_string_lossy()))?;
    if status.success() { Ok(()) } else { Err(what.to_string()) }
}

impl Build {
    /// The C compiler, run from the folder that the user's files are named from.
    fn c_compiler(&self, is_plus_plus: bool) -> Result<Command> {
        let zig = setup::zig()?;
        let mut run = Command::new(&zig);
        run.current_dir(&self.here).arg(if is_plus_plus { "c++" } else { "cc" }).args(["-target", C_TARGET, "-fPIE", "-g0"]);
        // A finished program shouldn't tell where on someone's computer it was made. C's `__FILE__` would.
        for (folder, name) in [(self.here.as_path(), "."), (zig.parent().unwrap_or(&zig), "zig")] {
            let folder = folder.to_string_lossy();
            for folder in [folder.replace('\\', "/"), folder.replace('/', "\\")] { run.arg(format!("-ffile-prefix-map={folder}={name}")); }
        }
        Ok(run)
    }

    /// Compiles the C and C++ files of these crates, several at once. Zig keeps what hasn't changed.
    fn c_objects(&self, crates: &[&Crate], out: &Path) -> Result<Vec<(PathBuf, bool)>> {
        let mut jobs = Vec::new();
        for c in crates {
            let folder = c.folder.join("c");
            for (name, path) in files_in(&folder)? {
                let Some(ending) = path.extension().and_then(|e| e.to_str()) else { continue };
                let is_plus_plus = matches!(ending, "cc" | "cpp" | "cxx");
                if !is_plus_plus && !matches!(ending, "c" | "S" | "s") { continue; }
                let object = out.join(&c.name).join(format!("{}.o", name.replace('/', "__")));
                make_folder(&out.join(&c.name))?;
                let mut command = self.c_compiler(is_plus_plus)?;
                command.args(["-O2", "-c", "-o", &from(&self.here, &object), &format!("-I{}", from(&self.here, &folder))]);
                command.args(lines(&folder.join(C_OPTIONS)).iter().filter(|o| !is_for_linking(o))).arg(from(&self.here, &path));
                jobs.push((command, object, is_plus_plus, format!("{}'s c/{name} doesn't compile", c.name)));
            }
        }
        let (next, made) = (AtomicUsize::new(0), jobs.iter().map(|j| (j.1.clone(), j.2)).collect());
        let jobs: Vec<_> = jobs.into_iter().map(std::sync::Mutex::new).collect();
        let work = || -> Result<()> {
            while let Some(job) = jobs.get(next.fetch_add(1, Relaxed)) {
                let job = &mut *job.lock().unwrap();
                run(&mut job.0, &job.3)?;
            }
            Ok(())
        };
        std::thread::scope(|all| {
            let workers: Vec<_> = (0..self.threads.parse().unwrap_or(1).min(jobs.len())).map(|_| all.spawn(work)).collect();
            workers.into_iter().try_for_each(|w| w.join().expect("it doesn't panic"))
        })?;
        Ok(made)
    }

    /// Compiles what Rattle writes to call Rust functions, with the crates that have those.
    fn rust_library(&self, crates: &[&Crate], below: &[Crate], out: &Path) -> Result<Option<PathBuf>> {
        let folder = out.join("rust");
        let (mut parts, mut names) = (String::new(), String::new());
        for c in crates {
            let deps = c.folder.join(RUST_DEPS);
            if !deps.is_file() && !calls(c, "Rust")? { continue; }
            let (shims, count) = (format!("{}_shims", c.name), below.iter().position(|b| b.name == c.name).unwrap_or(below.len()));
            make_folder(&folder.join(&shims).join("src"))?;
            self.shims(c, &below[..count], &folder.join(&shims).join("src/lib.rs"))?;
            // Cargo starts from its own file, and the paths there start from the user's.
            let listed = std::fs::read_to_string(&deps).unwrap_or_default().replace('\r', "");
            let listed = listed.split_inclusive("path = \"").map(|part| {
                // `part` is what follows one path's beginning, and ends with the next one's.
                let is_whole = part.starts_with(['/', '\\']) || part.as_bytes().get(1) == Some(&b':');
                (part, is_whole)
            }).enumerate().map(|(n, (part, is_whole))| if n == 0 || is_whole { part.to_string() } else { format!("{}/{part}", c.folder.display()) }).collect::<String>();
            write(&folder.join(&shims).join("Cargo.toml"), &format!("[package]\nname = \"{shims}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\n{listed}"))?;
            parts += &format!("{shims} = {{ path = \"{shims}\" }}\n");
            names += &format!("pub extern crate {shims};\n");
        }
        if names.is_empty() { return Ok(None); }
        make_folder(&folder.join("src"))?;
        write(&folder.join("src/lib.rs"), &names)?;
        write(&folder.join("Cargo.toml"), &format!("[package]\nname = \"foreign\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\ncrate-type = [\"staticlib\"]\n\n[workspace]\nmembers = [\"*_shims\"]\n\n[dependencies]\n{parts}"))?;

        // Panics name their file, and that shouldn't tell where on someone's computer it was.
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        let flags = [format!("--remap-path-prefix={home}=~"), format!("--remap-path-prefix={}=.", self.here.display()), format!("--remap-path-prefix={}=.", self.here.to_string_lossy().replace('/', "\\"))];
        let mut cargo = Command::new("cargo");
        cargo.current_dir(&folder).args(["build", "--quiet", "--release", "--target", RUST_TARGET]).env("CARGO_ENCODED_RUSTFLAGS", flags.join("\x1f")).env("CARGO_TARGET_DIR", folder.join("target"));
        run(&mut cargo, &format!("the Rust code doesn't compile. It needs Rust (https://rustup.rs) with its Linux target: rustup target add {RUST_TARGET}"))?;
        Ok(Some(folder.join("target").join(RUST_TARGET).join("release/libforeign.a")))
    }

    /// Makes the image of a program: the functions that `objects` import, all foreign code of its crates, and a C library.
    /// The last crate is the program.
    pub fn image(&self, crates: &[Crate], foreign: &[&Crate], objects: &[PathBuf]) -> Result<PathBuf> {
        let (last, below) = crates.split_last().expect("there is a crate");
        let out = last.out.join("foreign");
        make_folder(&out)?;
        let (imports, image) = (out.join(format!("{}.imports.o", last.name)), out.join(format!("{}.image", last.name)));
        self.imports(last, objects, &imports)?;
        let code = self.c_objects(foreign, &out)?;
        let rust = self.rust_library(foreign, below, &out)?;

        let (support, made) = (out.join("support.c"), out.join("support.o"));
        write(&support, include_str!("support.c"))?;
        run(self.c_compiler(false)?.args(["-O2", "-c", "-o", &from(&self.here, &made), &from(&self.here, &support)]), "what this program adds to C code doesn't compile")?;

        let mut link = self.c_compiler(code.iter().any(|c| c.1))?;
        link.args(["-static-pie", "-Wl,--wrap=main", "-o", &from(&self.here, &image), &from(&self.here, &imports), &from(&self.here, &made)]).args(code.iter().map(|c| from(&self.here, &c.0)));
        if let Some(library) = rust { link.arg(from(&self.here, &library)).arg("-lunwind"); }
        for c in foreign { link.args(lines(&c.folder.join("c").join(C_OPTIONS)).iter().filter(|o| is_for_linking(o))); }
        run(&mut link, &format!("the C code of {} doesn't link", last.name))?;
        let problem = |e: std::io::Error| format!("{}: {e}", image.display());
        let small = without_debug(&std::fs::read(&image).map_err(problem)?).ok_or_else(|| format!("{} isn't a whole ELF file", image.display()))?;
        std::fs::write(&image, small).map_err(problem)?;
        Ok(image)
    }
}

/// The same ELF file without what debuggers read. That takes most of the room, and names folders on this computer. Zig can
/// only leave it out together with the symbols, and those tell the loader what is code.
fn without_debug(file: &[u8]) -> Option<Vec<u8>> {
    const HEADER: usize = 64;
    const NO_BITS: u32 = 8;
    const IN_MEMORY: u64 = 2;
    fn get<const N: usize>(file: &[u8], at: usize) -> Option<[u8; N]> { file.get(at..at.checked_add(N)?)?.try_into().ok() }
    let word = |at| get(file, at).map(u64::from_le_bytes);
    let (table, count, names) = (word(40)? as usize, u16::from_le_bytes(get(file, 60)?) as usize, u16::from_le_bytes(get(file, 62)?) as usize);
    let names = word(table + names * HEADER + 24)? as usize;
    let mut headers = file.get(table..table + count * HEADER)?.to_vec();
    let kept_in_memory = |n: usize| -> Option<bool> { Some(word(table + n * HEADER + 8)? & IN_MEMORY != 0) };
    let content = |n: usize| -> Option<std::ops::Range<usize>> {
        let at = table + n * HEADER;
        let size = if u32::from_le_bytes(get(file, at + 4)?) == NO_BITS { 0 } else { word(at + 32)? as usize };
        let start = word(at + 24)? as usize;
        Some(start..start.checked_add(size)?)
    };

    // What the program has in memory stays where it is. The rest follows.
    let mut end = HEADER;
    for n in 0..count { if kept_in_memory(n)? { end = end.max(content(n)?.end); } }
    let (programs, size, programs_count) = (word(32)? as usize, u16::from_le_bytes(get(file, 54)?) as usize, u16::from_le_bytes(get(file, 56)?) as usize);
    for n in 0..programs_count { end = end.max((word(programs + n * size + 8)? + word(programs + n * size + 32)?) as usize); }
    let mut out = file.get(..end.max(programs + programs_count * size))?.to_vec();
    for n in 0..count {
        let header = n * HEADER;
        if kept_in_memory(n)? { continue; }
        let name = names + u32::from_le_bytes(get(file, table + header)?) as usize;
        if file.get(name..)?.starts_with(b".debug") {
            // An empty entry keeps the numbers of the others.
            headers[header..header + HEADER].fill(0);
            continue;
        }
        out.resize(out.len().next_multiple_of(16), 0);
        let start = out.len() as u64;
        out.extend_from_slice(file.get(content(n)?)?);
        if n != 0 { headers[header + 24..header + 32].copy_from_slice(&start.to_le_bytes()); }
    }
    out.resize(out.len().next_multiple_of(16), 0);
    let table = out.len() as u64;
    out[40..48].copy_from_slice(&table.to_le_bytes());
    out.extend(headers);
    Some(out)
}

fn is_for_linking(option: &str) -> bool { option.starts_with("-l") || option.starts_with("-L") || option.starts_with("-Wl,") || option.ends_with(".a") }

/// Leaves the file alone if it has this text already, so that Cargo doesn't start over.
fn write(path: &Path, text: &str) -> Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) { return Ok(()); }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}
