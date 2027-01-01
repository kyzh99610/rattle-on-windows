//! Checks the proofs of a Rattle crate and makes an `.exe` of it, with Rattle's own compiler and no Bazel.
//!
//! The steps and their options are those of Rattle's `bazel/rules.bzl` and `bazel/proofs.bzl`. Every decision about a
//! proof is the compiler's. This only passes files from one step to the next, and repeats a step if one of them changed.

use crate::win::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// The standard library, each crate after those that it uses.
const LIBRARY: [&str; 7] = ["core", "os", "access", "global", "alloc", "heap", "std"];
const BUILT: &str = "bazel-out/k8-fastbuild/bin/external/rattle+";
/// The logic in the order of its imports: names, and folders in `external/`.
const LOGIC: [(&str, &str); 41] = [
    ("std", "rattle+/antt/lib/src"), ("native", "rattle+/antt/lib/native/src"), ("collections", "rattle+/antt/port/collections/src"),
    ("seplogic", "rattle+/antt/port/seplogic/src"), ("RattleIntegers", "rattle+/logic/semantics/integers/src"),
    ("RattleTrees", "rattle+/logic/semantics/trees/src"), ("RattleIeee", "rattle+/logic/semantics/ieee/src"),
    ("RattleLanguage", "rattle+/logic/semantics/language/src"), ("RattleTypeCheck", "rattle+/logic/guarantees/typecheck/src"),
    ("RattleMemory", "rattle+/logic/semantics/memory/src"), ("RattleDenotation", "rattle+/logic/semantics/denotation/src"),
    ("RattleMachine", "rattle+/logic/semantics/machine/src"), ("RattleGuarantees", "rattle+/logic/guarantees/src"),
    ("RattleLinuxInputs", "rattle+/logic/linux/inputs/src"), ("RattleAssembly", "rattle+/logic/assembly/src"),
    ("RattleRoutines", "rattle+/logic/routines/src"), ("RattleCallTable", "rattle++call_table+call_table/src"),
    ("RattleLinux", "rattle+/logic/linux/calls/src"), ("RattleAssertions", "rattle+/logic/assertions/src"),
    ("RattleTriples", "rattle+/logic/triples/src"), ("RattleOwnership", "rattle+/logic/ownership/src"),
    ("RattleSpecs", "rattle+/logic/specs/src"), ("RattleLinuxSignatures", "rattle+/logic/linux/signatures/src"),
    ("RattleDescriptions", "rattle+/logic/descriptions/src"), ("RattleGenerated", "rattle+/logic/generated/src"),
    ("RattleSep", "rattle+/logic/sep/src"), ("RattleTypes", "rattle+/logic/types/src"), ("RattleContracts", "rattle+/logic/contracts/src"),
    ("RattleStatements", "rattle+/logic/statements/src"), ("RattleCoroutines", "rattle+/logic/coroutines/src"),
    ("RattleTyping", "rattle+/logic/typing/src"), ("RattleFutures", "rattle+/logic/futures/src"), ("RattleGlue", "rattle+/logic/glue/src"),
    ("reals", "rattle+/antt/lib/reals/src"), ("RattleFloats", "rattle+/logic/floats/src"), ("RattleForeign", "rattle+/logic/foreign/src"),
    ("RattleSwapping", "rattle+/logic/swapping/src"), ("text", "rattle+/antt/lib/native-text/src"),
    ("RattleChecker", "rattle+/logic/checker/src"), ("RattleLinuxDescriptors", "rattle+/logic/linux/descriptors/src"),
    ("RattleReordering", "rattle+/logic/reordering/src"),
];
const HOST_LOGIC: (&str, &str) = ("RattleLinuxHost", "rattle+/logic/linux/host/src");

const HELP: &str = "\
rattle-win new FOLDER                 make a small crate to start from
rattle-win check [FOLDER]             check every proof
rattle-win build [FOLDER]             check every proof and write an .exe
rattle-win run [FOLDER] [-- ARGS]     the same, and run it
rattle-win rattle ARGS                run Rattle's compiler itself
rattle-win PROGRAM [ARGS]             run a Linux program that Rattle's compiler made

A crate is a folder with src/main.rt, or src/lib.rt for a library, and with specs/, lemmas/ and proofs/ if
it needs them. Its name is the folder's. If it uses other crates, list their folders in a file `deps.txt`, one on
each line.

The toolchain is the folder `toolchain` beside this program, or the one that RATTLE_TOOLCHAIN names.";

type Result<T> = std::result::Result<T, String>;

/// Runs one of the commands above. `None` means that it's none of them.
pub fn command(args: &[String]) -> Option<Result<i32>> {
    let folder = || PathBuf::from(args.get(1).filter(|a| *a != "--").map_or(".", |a| a));
    Some(match args.first().map(String::as_str) {
        Some("help" | "--help" | "-h") => { println!("{HELP}"); Ok(0) }
        Some("new") if args.len() == 2 => new(&folder()).map(|()| 0),
        Some("check") if args.len() < 3 => make(&folder(), false).map(|_| 0),
        Some("build") if args.len() < 3 => make(&folder(), true).map(|exe| { println!("{}", exe.display()); 0 }),
        Some("run") => make(&folder(), true).and_then(|exe| {
            let rest = args.iter().position(|a| a == "--").map_or(&[][..], |n| &args[n + 1..]);
            Ok(Command::new(&exe).args(rest).status().map_err(|e| format!("{}: {e}", exe.display()))?.code().unwrap_or(1))
        }),
        Some("rattle") => toolchain().and_then(|t| compiler(&t, None).args(&args[1..]).status().map_err(|e| e.to_string())).map(|s| s.code().unwrap_or(1)),
        Some("new" | "check" | "build") => Err(format!("too many or too few words\n\n{HELP}")),
        _ => return None,
    })
}

pub fn help() -> &'static str { HELP }

fn toolchain() -> Result<PathBuf> {
    let folder = match std::env::var_os("RATTLE_TOOLCHAIN") {
        Some(folder) => PathBuf::from(folder),
        None => std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("toolchain"),
    };
    if !folder.join(BUILT).join("rattle").is_file() {
        return Err(format!("there is no Rattle toolchain in {}. Unpack one there, or set RATTLE_TOOLCHAIN to its folder.", folder.display()));
    }
    full(&folder)
}

/// Rattle's compiler, run by this same program. `in_folder` is where its paths start, if that isn't here.
fn compiler(toolchain: &Path, in_folder: Option<&Path>) -> Command {
    let mut run = Command::new(std::env::current_exe().expect("Windows knows where this program is"));
    run.arg(toolchain.join(BUILT).join("rattle"));
    if let Some(folder) = in_folder { run.current_dir(folder); }
    run
}

/// The whole path with `/`, and without the `\\?\` that Windows puts before it.
fn full(path: &Path) -> Result<PathBuf> {
    let text = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?.to_string_lossy().replace('\\', "/");
    Ok(PathBuf::from(text.strip_prefix("//?/").unwrap_or(&text)))
}

struct Crate { name: String, folder: PathBuf, root: PathBuf, is_library: bool }

fn read_crate(folder: &Path) -> Result<Crate> {
    let folder = full(folder)?;
    let name = folder.file_name().map_or(String::new(), |n| n.to_string_lossy().replace('-', "_"));
    if !name.starts_with(|c: char| c.is_ascii_lowercase()) || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
        return Err(format!("a crate's folder needs a name of small letters, digits and _, unlike `{name}`"));
    }
    let root = ["main.rt", "main.rs", "lib.rt", "lib.rs"].map(|f| folder.join("src").join(f)).into_iter().find(|f| f.is_file())
        .ok_or_else(|| format!("{} has no src/main.rt or src/lib.rt", folder.display()))?;
    Ok(Crate { is_library: root.file_stem().is_some_and(|s| s == "lib"), name, folder, root })
}

/// The crate and those that it uses, each after the ones that it needs itself.
fn all_crates(folder: &Path, above: &mut Vec<PathBuf>, found: &mut Vec<Crate>) -> Result<()> {
    let this = read_crate(folder)?;
    if found.iter().any(|c| c.folder == this.folder) { return Ok(()); }
    if above.contains(&this.folder) { return Err(format!("{} uses itself", this.name)); }
    if !above.is_empty() && !this.is_library { return Err(format!("{} is a program, so no other crate can use it", this.name)); }
    above.push(this.folder.clone());
    if let Ok(deps) = std::fs::read_to_string(this.folder.join("deps.txt")) {
        for line in deps.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) { all_crates(&this.folder.join(line), above, found)?; }
    }
    above.pop();
    if found.iter().any(|c| c.name == this.name) || LIBRARY.contains(&this.name.as_str()) { return Err(format!("two crates are named `{}`, so rename one", this.name)); }
    found.push(this);
    Ok(())
}

/// All files in a folder, if there is one, with their paths from it, in order.
fn files_in(folder: &Path) -> Result<Vec<(String, PathBuf)>> {
    let (mut found, mut todo) = (Vec::new(), vec![(String::new(), folder.to_path_buf())]);
    while let Some((start, folder)) = todo.pop() {
        let Ok(list) = std::fs::read_dir(&folder) else { continue };
        for entry in list {
            let entry = entry.map_err(|e| e.to_string())?;
            let (name, path) = (format!("{start}{}", entry.file_name().to_string_lossy()), entry.path());
            if path.is_dir() { todo.push((name + "/", path)); } else { found.push((name, path)); }
        }
    }
    found.sort();
    Ok(found)
}

fn antt_files(of: &Crate, folder: &str, start: &str) -> Result<Vec<(String, PathBuf)>> {
    let files = files_in(&of.folder.join(folder))?;
    if let Some((name, _)) = files.iter().find(|(name, _)| !name.ends_with(".antt")) { return Err(format!("{folder}/ may have only .antt files, but there is {name}")); }
    Ok(files.into_iter().map(|(name, path)| (format!("{start}{name}"), path)).collect())
}

/// `here` is the folder that the compiler runs in and that the user's files are named from. Finished programs hold
/// those names, which shouldn't tell where on someone's computer they were made.
struct Build { toolchain: PathBuf, here: PathBuf, out: PathBuf, threads: String, began: Instant }

/// A path from one folder to a file, where both are whole.
fn from(here: &Path, to: &Path) -> String {
    let (a, b): (Vec<_>, Vec<_>) = (here.components().collect(), to.components().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    // Another drive can't be named from here.
    if same == 0 { return to.to_string_lossy().replace('\\', "/"); }
    let up = std::iter::repeat_n("..".to_string(), a.len() - same);
    up.chain(b[same..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned())).collect::<Vec<_>>().join("/")
}

/// What a step is told, and the files that it reads.
struct Step { here: PathBuf, words: Vec<String>, reads: Vec<PathBuf> }

impl Step {
    fn word(&mut self, word: impl Into<String>) -> &mut Step { self.words.push(word.into()); self }
    /// An option with a file that this build made, or that the user wrote.
    fn file(&mut self, option: &str, path: &Path) -> &mut Step {
        if !option.is_empty() { self.words.push(option.into()); }
        self.words.push(from(&self.here, path));
        self.reads.push(path.to_path_buf());
        self
    }
    fn antt(&mut self, option: &str, files: Vec<(String, PathBuf)>) -> &mut Step {
        for (name, path) in files {
            self.words.extend([option.to_string(), format!("{name}={}", from(&self.here, &path))]);
            self.reads.push(path);
        }
        self
    }
}

fn digest(bytes: &[u8]) -> Result<String> {
    const SHA256: usize = 0x41;
    let mut to = [0u8; 32];
    if unsafe { BCryptHash(SHA256, std::ptr::null(), 0, bytes.as_ptr(), bytes.len() as u32, to.as_mut_ptr(), 32) } != 0 { return Err("Windows can't compute a SHA-256".into()); }
    Ok(to.iter().map(|b| format!("{b:02x}")).collect())
}

/// The compiler uses many threads and many GB, so steps take turns, even those of other checks on this computer.
struct Turn(Handle);

impl Turn {
    fn wait() -> Turn {
        let name: Vec<u16> = "Local\\rattle-win-step".encode_utf16().chain([0]).collect();
        let lock = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        unsafe { WaitForSingleObject(lock, u32::MAX) };
        Turn(lock)
    }
}

impl Drop for Turn {
    fn drop(&mut self) { unsafe { ReleaseMutex(self.0); CloseHandle(self.0); } }
}

impl Build {
    fn step(&self) -> Step { Step { here: self.here.clone(), words: Vec::new(), reads: Vec::new() } }

    fn made(&self, of: &Crate, kind: &str) -> PathBuf { self.out.join(format!("{}.{kind}", of.name)) }

    /// Runs a step unless it has run with the same words and the same files before.
    fn run(&self, name: &str, of: &Crate, kind: &str, step: &Step) -> Result<()> {
        let output = self.made(of, kind);
        let mut state = format!("{}\n{name} {:?}\n", self.toolchain.display(), step.words);
        for path in &step.reads {
            state += &digest(&std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?)?;
            state += "\n";
        }
        let (state, stamp) = (digest(state.as_bytes())?, self.made(of, &format!("{kind}.done")));
        if output.exists() && std::fs::read_to_string(&stamp).is_ok_and(|s| s == state) { return Ok(()); }
        let _ = std::fs::remove_file(&stamp);
        let _turn = Turn::wait();
        let status = compiler(&self.toolchain, Some(&self.here)).args([name, "--crate-name", &of.name, "--threads", &self.threads, "--output"])
            .arg(from(&self.here, &output)).args(&step.words).status().map_err(|e| e.to_string())?;
        if !status.success() { return Err(format!("{} was refused, in the step `{name}`", of.name)); }
        std::fs::write(&stamp, state).map_err(|e| format!("{}: {e}", stamp.display()))
    }

    fn library(&self, kind: &str, name: &str) -> String { self.given(&format!("{BUILT}/library/{name}/{name}.{kind}")) }

    /// A file of the toolchain.
    fn given(&self, path: &str) -> String { format!("{}/{path}", self.toolchain.display()) }

    fn logic(&self, step: &mut Step, for_verdict: bool) {
        let add = |step: &mut Step, (name, folder): (&str, &str)| { step.word("--logic").word(format!("{name}={}", self.given(&format!("external/{folder}")))); };
        for one in LOGIC { add(step, one); }
        if for_verdict { add(step, HOST_LOGIC); }
        let linux = if for_verdict { "linux_" } else { "" };
        step.word("--logic-hashes").word(self.given(&format!("{BUILT}/bazel/{linux}logic.hashes"))).word("--checked-logic").word(self.given(&format!("{BUILT}/bazel/checked_{linux}logic")));
    }

    fn interfaces(&self, step: &mut Step, below: &[Crate], with_layouts: bool) {
        for (option, kind) in [("--interface", "rti"), ("--codegen-interface", "rtc")] {
            if kind == "rtc" && !with_layouts { continue; }
            for c in ["core", "std"] { step.word(option).word(self.library(kind, c)); }
            for c in below { step.file(option, &self.made(c, kind)); }
        }
    }

    fn contracts(&self, step: &mut Step, below: &[Crate]) {
        for c in LIBRARY { step.word("--contracts").word(self.library("contracts", c)); }
        for c in below { step.file("--contracts", &self.made(c, "contracts")); }
    }

    /// The crate's own source files, which count though the compiler is only told the first.
    fn source(&self, step: &mut Step, of: &Crate) -> Result<()> {
        step.file("", &of.root);
        step.reads.extend(files_in(&of.folder.join("src"))?.into_iter().map(|f| f.1));
        Ok(())
    }

    /// Everything about one crate. `below` are the crates that it may use, in order.
    fn check(&self, of: &Crate, below: &[Crate]) -> Result<()> {
        let mut specs = antt_files(of, "specs", "")?;
        specs.extend(antt_files(of, "lemmas", "Lemmas/")?);
        let proofs = antt_files(of, "proofs", "")?;

        let mut bodies = self.step();
        self.interfaces(&mut bodies, below, true);
        bodies.word("--export-output").word(from(&self.here, &self.made(of, "rtg")));
        self.source(&mut bodies, of)?;
        if of.is_library {
            let mut interface = self.step();
            self.interfaces(&mut interface, below, true);
            interface.word("--codegen-output").word(from(&self.here, &self.made(of, "rtc")));
            self.source(&mut interface, of)?;
            self.run("interface", of, "rti", &interface)?;
        }
        self.run("bodies", of, "rtb", &bodies)?;

        let mut theorem = self.step();
        self.logic(&mut theorem, false);
        self.interfaces(&mut theorem, below, false);
        self.contracts(&mut theorem, below);
        if of.is_library {
            let mut contracts = self.step();
            self.logic(&mut contracts, false);
            self.interfaces(&mut contracts, below, false);
            self.contracts(&mut contracts, below);
            // This one of the proofs holds impls that the contracts need.
            let impls = proofs.iter().filter(|p| p.0 == "Impls.antt").map(|p| ("../proofs/Impls.antt".to_string(), p.1.clone()));
            contracts.antt("--antt", specs.into_iter().chain(impls).collect());
            self.source(&mut contracts, of)?;
            self.run("contracts", of, "contracts", &contracts)?;
            theorem.file("--contracts", &self.made(of, "contracts"));
        } else {
            theorem.antt("--spec", specs);
        }
        theorem.antt("--antt", proofs);
        self.source(&mut theorem, of)?;
        self.run("theorem", of, "theorem", &theorem)?;
        if of.is_library {
            let mut typing = self.step();
            self.logic(&mut typing, false);
            self.contracts(&mut typing, below);
            typing.file("", &self.made(of, "theorem"));
            self.run("typing", of, "typing", &typing)?;
        }
        println!("{} is proved, after {:.1} s", of.name, self.began.elapsed().as_secs_f64());
        Ok(())
    }

    /// Puts the theorems together and writes the program that they're about.
    fn verdict(&self, program: &Crate, below: &[Crate]) -> Result<PathBuf> {
        let mut step = self.step();
        self.logic(&mut step, true);
        for c in LIBRARY { step.word("--bodies").word(self.library("rtb", c)); }
        for c in below { step.file("--bodies", &self.made(c, "rtb")); }
        step.file("--bodies", &self.made(program, "rtb"));
        for c in LIBRARY { step.word(self.library("theorem", c)); }
        for c in below { step.file("", &self.made(c, "typing")); }
        step.file("", &self.made(program, "theorem"));
        self.run("verdict", program, "verdict", &step)?;
        Ok(self.made(program, "verdict"))
    }
}

/// Checks a crate and all that it uses. For a program, this includes the proof about the finished machine code.
fn make(folder: &Path, writes: bool) -> Result<PathBuf> {
    let (mut crates, mut above) = (Vec::new(), Vec::new());
    all_crates(folder, &mut above, &mut crates)?;
    let last = crates.last().expect("it holds at least the folder's own crate");
    if writes && last.is_library { return Err(format!("{} is a library. `check` is for those.", last.name)); }
    let out = last.folder.join("target");
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(12).to_string();
    let build = Build { toolchain: toolchain()?, here: last.folder.clone(), out, threads, began: Instant::now() };
    for n in 0..crates.len() { build.check(&crates[n], &crates[..n])?; }
    if last.is_library { return Ok(PathBuf::new()); }
    let program = build.verdict(last, &crates[..crates.len() - 1])?;
    println!("the finished program is verified, after {:.1} s", build.began.elapsed().as_secs_f64());
    let exe = build.out.join(format!("{}.exe", last.name));
    if writes { crate::bundle::write(&program, &exe)?; }
    Ok(exe)
}

const MAIN: &str = r#"//! Prints the larger of two numbers, and proves that it is.

fn larger(a: u64, b: u64) -> u64
    ensures { a ≤ result }
    ensures { b ≤ result }
{
    if a < b { b } else { a }
}

#[unconfined]
fn main() {
    println!("{}", larger(19, 23));
}
"#;

const PROOFS: &str = "-- This tactic tries every goal that has no proof of its own here.\npub from Rattle.core.specs.Lemmas.Auto use auto as default_tactic\n";

fn new(folder: &Path) -> Result<()> {
    if folder.exists() { return Err(format!("{} is already there", folder.display())); }
    for (file, text) in [("src/main.rt", MAIN), ("proofs/Lib.antt", PROOFS), (".gitignore", "/target/\n")] {
        let path = folder.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).and_then(|()| std::fs::write(&path, text)).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!("Now try: rattle-win run {}", folder.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_start_from_the_crate() {
        let here = Path::new("C:/work/game");
        assert_eq!(from(here, Path::new("C:/work/game/src/main.rt")), "src/main.rt");
        assert_eq!(from(here, Path::new("C:/work/rules/src/lib.rt")), "../rules/src/lib.rt");
        assert_eq!(from(here, Path::new("D:/rules/src/lib.rt")), "D:/rules/src/lib.rt");
    }

    #[test]
    fn a_known_digest() {
        assert_eq!(digest(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
