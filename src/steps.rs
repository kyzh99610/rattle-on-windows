//! The steps of Rattle's compiler that check a crate's proofs and make a program of it, with no Bazel.
//!
//! The steps and their options are those of Rattle's `bazel/rules.bzl` and `bazel/proofs.bzl`. Every decision about a
//! proof is the compiler's. This only passes files from one step to the next, and repeats a step if one of them changed.

use crate::project::{Crate, antt_files, files_in};
use crate::win::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime};

pub type Result<T> = std::result::Result<T, String>;

/// The standard library, each crate after those that it uses.
pub const LIBRARY: [&str; 7] = ["core", "os", "access", "global", "alloc", "heap", "std"];
pub const BUILT: &str = "bazel-out/k8-fastbuild/bin/external/rattle+";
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

/// Changes whenever this program, the compiler or the logic does, so that everything is checked again.
fn identity(toolchain: &Path) -> Result<String> {
    let mut all = format!("{} {}\n", env!("CARGO_PKG_VERSION"), toolchain.display());
    for file in ["rattle", "bazel/logic.hashes", "bazel/linux_logic.hashes"] {
        let path = toolchain.join(BUILT).join(file);
        all += &digest(&std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?)?;
    }
    Ok(all)
}

/// Rattle's compiler, run by this same program. `in_folder` is where its paths start, if that isn't here.
pub fn compiler(toolchain: &Path, in_folder: Option<&Path>) -> Command {
    let mut run = Command::new(std::env::current_exe().expect("Windows knows where this program is"));
    run.arg(toolchain.join(BUILT).join("rattle")).env(crate::memory::MAY_VIEW, "1");
    if let Some(folder) = in_folder { run.current_dir(folder); }
    run
}

/// The whole path with `/`, and without the `\\?\` that Windows puts before it.
pub fn full(path: &Path) -> Result<PathBuf> {
    let text = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?.to_string_lossy().replace('\\', "/");
    Ok(PathBuf::from(text.strip_prefix("//?/").unwrap_or(&text)))
}

/// `here` is the folder that the compiler runs in and that the user's files are named from. Finished programs hold
/// those names, which shouldn't tell where on someone's computer they were made.
pub struct Build { pub toolchain: PathBuf, pub identity: String, pub here: PathBuf, pub threads: String, pub began: Instant, known: RefCell<HashMap<PathBuf, Known>>, _alone: std::fs::File }

/// A file's digest, with the time and the size that it had.
type Known = (SystemTime, u64, String);

/// A path from one folder to a file, where both are whole.
pub fn from(here: &Path, to: &Path) -> String {
    let (a, b): (Vec<_>, Vec<_>) = (here.components().collect(), to.components().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    // Another drive can't be named from here.
    if same == 0 { return to.to_string_lossy().replace('\\', "/"); }
    let up = std::iter::repeat_n("..".to_string(), a.len() - same);
    up.chain(b[same..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned())).collect::<Vec<_>>().join("/")
}

/// Deletes a file or a folder that this program made, if it's there.
pub fn remove(path: &Path) -> Result<()> {
    let gone = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    match gone {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

/// A file or folder that belongs to another, like `game.theorem.cache`.
fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    PathBuf::from(name)
}

/// How much stack C and Rust code can count on. Rattle gives it 100 KiB, and much C code on Windows expects 1 MiB.
const FOREIGN_STACK: &str = "1048576";

/// What a step is told, and the files that it reads.
pub struct Step { here: PathBuf, words: Vec<String>, reads: Vec<PathBuf> }

impl Step {
    pub fn word(&mut self, word: impl Into<String>) -> &mut Step { self.words.push(word.into()); self }
    /// An option with a file that this build made, or that the user wrote.
    pub fn file(&mut self, option: &str, path: &Path) -> &mut Step {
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

pub fn digest(bytes: &[u8]) -> Result<String> {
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

/// Waits until no other build uses this folder, for example that of a `watch` in another window.
fn alone_in(folder: &Path) -> Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const DENIED: i32 = 5;
    const IN_USE: i32 = 32;
    make_folder(folder)?;
    let (file, mut is_told, mut denied) = (folder.join(".in-use"), false, 0);
    loop {
        match std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).custom_flags(DELETE_ON_CLOSE).open(&file) {
            Ok(file) => return Ok(file),
            Err(e) if e.raw_os_error() == Some(IN_USE) => denied = 0,
            // Windows also says so for a moment while it deletes the file.
            Err(e) if e.raw_os_error() == Some(DENIED) && denied < 20 => { denied += 1; std::thread::sleep(std::time::Duration::from_millis(50)); continue; }
            Err(e) => return Err(format!("{}: {e}", file.display())),
        }
        if !is_told { eprintln!("Waiting for another rattle-win, which builds in {} too", folder.display()); }
        is_told = true;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

impl Build {
    pub fn new(toolchain: PathBuf, here: PathBuf) -> Result<Build> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(12).to_string();
        Ok(Build { _alone: alone_in(&here.join("target"))?, identity: identity(&toolchain)?, toolchain, here, threads, began: Instant::now(), known: RefCell::default() })
    }

    fn step(&self) -> Step { Step { here: self.here.clone(), words: Vec::new(), reads: Vec::new() } }

    /// What a step depends on: this program, the toolchain, its words and its files.
    fn state(&self, name: &str, step: &Step) -> Result<String> {
        let mut state = format!("{}\n{name} {:?}\n", self.identity, step.words);
        for path in &step.reads {
            state += &self.digest_of(path).map_err(|e| format!("{}: {e}", path.display()))?;
            state += "\n";
        }
        digest(state.as_bytes())
    }

    /// Many steps read the same files, and some of those have hundreds of MB. So this reads a file again only once it's written.
    fn digest_of(&self, path: &Path) -> Result<String> {
        let now = std::fs::metadata(path).and_then(|m| Ok((m.modified()?, m.len()))).map_err(|e| e.to_string())?;
        if let Some((time, size, digest)) = self.known.borrow().get(path) && (*time, *size) == now { return Ok(digest.clone()); }
        let digest = digest(&std::fs::read(path).map_err(|e| e.to_string())?)?;
        self.known.borrow_mut().insert(path.to_path_buf(), (now.0, now.1, digest.clone()));
        Ok(digest)
    }

    /// Runs the compiler, and tells whether it agreed.
    fn compile(&self, name: &str, of: &str, output: &Path, words: &[String]) -> Result<bool> {
        let _turn = Turn::wait();
        let status = compiler(&self.toolchain, Some(&self.here)).args([name, "--crate-name", of, "--threads", &self.threads, "--output"])
            .arg(from(&self.here, output)).args(words).status();
        Ok(status.map_err(|e| e.to_string())?.success())
    }

    /// Runs a step unless it has run with the same words and the same files before.
    fn run(&self, name: &str, of: &Crate, output: &Path, step: &Step) -> Result<()> {
        let (state, stamp) = (self.state(name, step)?, beside(output, ".done"));
        if output.exists() && std::fs::read_to_string(&stamp).is_ok_and(|s| s == state) { return Ok(()); }
        // The proof checker trusts the cache beside its output. Rattle's threat model tells of old ones that let false
        // statements through, so each step starts with none, as under Bazel.
        remove(&stamp)?;
        remove(output)?;
        remove(&beside(output, ".cache"))?;
        if !self.compile(name, &of.name, output, &step.words)? { return Err(format!("{} was refused, in the step `{name}`", of.name)); }
        if self.state(name, step)? != state { return Err(format!("a file of {} changed while it was checked, so check it again", of.name)); }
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

    fn interfaces(&self, step: &mut Step, of: &Crate, below: &[Crate]) {
        for (option, kind) in [("--interface", "rti"), ("--codegen-interface", "rtc")] {
            for c in LIBRARY.iter().filter(|c| of.library.contains(c)) { step.word(option).word(self.library(kind, c)); }
            for c in below { step.file(option, &c.made(kind)); }
        }
    }

    fn contracts(&self, step: &mut Step, below: &[Crate]) {
        for c in LIBRARY { step.word("--contracts").word(self.library("contracts", c)); }
        for c in below {
            step.file("--contracts", &c.made("contracts"));
            // The compiler finds these by itself.
            step.reads.extend(["below", "layouts"].map(|kind| c.made(&format!("contracts.{kind}"))));
        }
    }

    /// The crate's own source files, which count though the compiler is only told the first.
    fn source(&self, step: &mut Step, of: &Crate) -> Result<()> {
        if of.keeps_tests { step.word("--tests"); }
        step.file("", &of.root);
        step.reads.extend(files_in(of.root.parent().expect("a crate's root is in a folder"))?.into_iter().map(|f| f.1));
        Ok(())
    }

    /// What other crates read of this one's code. `below` are the crates that it may use, in order.
    pub fn code(&self, of: &Crate, below: &[Crate]) -> Result<()> {
        make_folder(&of.out)?;
        let mut bodies = self.step();
        self.interfaces(&mut bodies, of, below);
        bodies.word("--export-output").word(from(&self.here, &of.made("rtg")));
        self.source(&mut bodies, of)?;
        if of.is_library {
            let mut interface = self.step();
            self.interfaces(&mut interface, of, below);
            interface.word("--codegen-output").word(from(&self.here, &of.made("rtc")));
            self.source(&mut interface, of)?;
            self.run("interface", of, &of.made("rti"), &interface)?;
        }
        self.run("bodies", of, &of.made("rtb"), &bodies)
    }

    /// Everything about one crate. The theorem takes `options`.
    pub fn check(&self, of: &Crate, below: &[Crate], options: &[String]) -> Result<()> {
        self.code(of, below)?;
        let mut specs = antt_files(of, "specs", "")?;
        specs.extend(antt_files(of, "lemmas", "Lemmas/")?);
        let proofs = antt_files(of, "proofs", "")?;

        let mut theorem = self.step();
        for word in options { theorem.word(word); }
        self.logic(&mut theorem, false);
        self.interfaces(&mut theorem, of, below);
        self.contracts(&mut theorem, below);
        if of.is_library {
            let mut contracts = self.step();
            self.logic(&mut contracts, false);
            self.interfaces(&mut contracts, of, below);
            self.contracts(&mut contracts, below);
            // This one of the proofs holds impls that the contracts need.
            let impls = proofs.iter().filter(|p| p.0 == "Impls.antt" || p.0.starts_with("Impls/")).map(|p| (format!("../proofs/{}", p.0), p.1.clone()));
            contracts.antt("--antt", specs.into_iter().chain(impls).collect());
            self.source(&mut contracts, of)?;
            self.run("contracts", of, &of.made("contracts"), &contracts)?;
            theorem.file("--contracts", &of.made("contracts"));
        } else {
            theorem.antt("--spec", specs);
        }
        theorem.antt("--antt", proofs);
        self.source(&mut theorem, of)?;
        self.run("theorem", of, &of.made("theorem"), &theorem)?;
        if of.is_library {
            let mut typing = self.step();
            self.logic(&mut typing, false);
            self.contracts(&mut typing, below);
            typing.file("", &of.made("theorem"));
            self.run("typing", of, &of.made("typing"), &typing)?;
        }
        Ok(())
    }

    /// Puts the theorems together and writes the program that they're about. With foreign code, that joins an image.
    pub fn verdict(&self, program: &Crate, below: &[Crate], options: &[String], image: Option<&Path>, output: &Path) -> Result<()> {
        make_folder(output.parent().expect("it's in a folder"))?;
        let mut step = self.step();
        if let Some(image) = image { step.file("--image", image).word("--foreign-stack").word(FOREIGN_STACK); }
        for word in options { step.word(word); }
        self.logic(&mut step, true);
        for c in LIBRARY { step.word("--bodies").word(self.library("rtb", c)); }
        for c in below { step.file("--bodies", &c.made("rtb")); }
        step.file("--bodies", &program.made("rtb"));
        for c in LIBRARY { step.word(self.library("theorem", c)); }
        for c in below { step.file("", &c.made("typing")); }
        step.file("", &program.made("theorem"));
        self.run("verdict", program, output, &step)
    }

    /// Writes the id and the name of each test, and how it has to end.
    pub fn test_list(&self, of: &Crate, below: &[Crate]) -> Result<String> {
        make_folder(&of.out)?;
        let (mut step, output) = (self.step(), of.made("list"));
        self.interfaces(&mut step, of, below);
        self.source(&mut step, of)?;
        self.run("test-list", of, &output, &step)?;
        std::fs::read_to_string(&output).map_err(|e| format!("{}: {e}", output.display()))
    }

    /// Compiles crates and links them, and checks no proof.
    pub fn compile_only(&self, crates: &[Crate], options: &[String], output: &Path) -> Result<()> {
        self.needs(&format!("{BUILT}/library/core/core.rts"))?;
        make_folder(output.parent().expect("it's in a folder"))?;
        remove(output)?;
        let (mut words, mut names) = (vec!["--unproved".to_string()], String::new());
        words.extend_from_slice(options);
        words.extend(LIBRARY.map(|c| format!("{c}={}", self.library("rti", c))));
        for c in crates {
            words.push(format!("{}={},{}{names}", c.name, from(&self.here, &c.root), c.library.join(",")));
            names += &format!(",{}", c.name);
        }
        let last = &crates.last().expect("there is a crate").name;
        if self.compile("build", last, output, &words)? { Ok(()) } else { Err(format!("{last} doesn't compile")) }
    }

    /// The machine code of each crate, which no theorem covers. With `options`, it's all in one file.
    pub fn objects(&self, crates: &[Crate], options: &[String]) -> Result<Vec<PathBuf>> {
        self.needs(&format!("{BUILT}/library/core/core.rts"))?;
        if let (false, Some((last, below))) = (options.is_empty(), crates.split_last()) {
            for (n, c) in crates.iter().enumerate() { self.code(c, &crates[..n])?; }
            let (mut object, output) = (self.step(), last.made("program.rts"));
            object.file("", &last.made("rtb"));
            for l in LIBRARY { object.word(self.library("rtb", l)); }
            for b in below { object.file("", &b.made("rtb")); }
            for word in options { object.word(word); }
            self.run("object", last, &output, &object)?;
            return Ok(vec![output]);
        }
        for (n, c) in crates.iter().enumerate() {
            self.code(c, &crates[..n])?;
            let mut object = self.step();
            object.file("", &c.made("rtb"));
            for l in LIBRARY { object.word(self.library("rtg", l)); }
            for b in &crates[..n] { object.file("", &b.made("rtg")); }
            self.run("object", c, &c.made("rts"), &object)?;
        }
        Ok(LIBRARY.iter().map(|l| PathBuf::from(self.library("rts", l))).chain(crates.iter().map(|c| c.made("rts"))).collect())
    }

    /// Adds the files that the user's crates made to a step, and those of the toolchain by name only.
    fn add_objects(&self, step: &mut Step, objects: &[PathBuf]) {
        for path in objects { if path.starts_with(&self.toolchain) { step.word(path.to_string_lossy()); } else { step.file("", path); } }
    }

    /// Links such files, for a program that no theorem covers.
    pub fn link(&self, program: &Crate, objects: &[PathBuf], image: Option<&Path>, output: &Path) -> Result<()> {
        make_folder(output.parent().expect("it's in a folder"))?;
        let mut link = self.step();
        link.word("--unproved");
        if let Some(image) = image { link.file("--image", image).word("--foreign-stack").word(FOREIGN_STACK); }
        self.add_objects(&mut link, objects);
        self.run("link", program, output, &link)
    }

    /// Writes an object that names the foreign functions that these call.
    pub fn imports(&self, program: &Crate, objects: &[PathBuf], output: &Path) -> Result<()> {
        let mut step = self.step();
        self.add_objects(&mut step, objects);
        self.run("imports", program, output, &step)
    }

    /// Writes the Rust functions that a crate's `extern "Rust"` blocks call.
    pub fn shims(&self, of: &Crate, below: &[Crate], output: &Path) -> Result<()> {
        let mut step = self.step();
        self.interfaces(&mut step, of, below);
        self.source(&mut step, of)?;
        self.run("shims", of, output, &step)
    }

    /// Checks a crate's contracts and its theorem as its author edits it, as Rattle's `bazel/dev.bzl` does. The proof
    /// checker keeps its cache from one trial to the next, so a trial is fast, and nothing else uses what it leaves.
    pub fn trial(&self, of: &Crate, below: &[Crate]) -> Result<()> {
        let folder = of.out.join("trial");
        make_folder(&folder)?;
        let (output, known) = (folder.join(format!("{}.theorem", of.name)), folder.join("toolchain"));
        if std::fs::read_to_string(&known).is_ok_and(|k| k != self.identity) { remove(&beside(&output, ".cache"))?; }
        std::fs::write(&known, &self.identity).map_err(|e| format!("{}: {e}", known.display()))?;
        remove(&output)?;

        let mut step = self.step();
        step.word("--trial").word("--untracked");
        self.logic(&mut step, false);
        self.interfaces(&mut step, of, below);
        self.contracts(&mut step, below);
        for c in LIBRARY { step.word("--records").word(self.library("contracts.records", c)); }
        for c in below { step.file("--records", &c.made("contracts.records")); }
        step.antt("--spec", antt_files(of, "specs", "")?);
        step.antt("--spec", antt_files(of, "lemmas", "Lemmas/")?);
        step.antt("--antt", antt_files(of, "proofs", "")?);
        self.source(&mut step, of)?;
        if self.compile("theorem", &of.name, &output, &step.words)? { Ok(()) } else { Err(format!("{} was refused", of.name)) }
    }

    /// Stops if the toolchain is older than what needs this file of it.
    pub fn needs(&self, file: &str) -> Result<PathBuf> {
        let path = PathBuf::from(self.given(file));
        if path.is_file() { return Ok(path); }
        Err(format!("the toolchain in {} is an older one, without {file}. `rattle-win setup` gets the one for this version.", self.toolchain.display()))
    }

    pub fn seconds(&self) -> f64 { self.began.elapsed().as_secs_f64() }
}

pub fn make_folder(path: &Path) -> Result<()> { std::fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display())) }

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
