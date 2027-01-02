//! The commands for a Rattle crate: making one, checking its proofs, and making an `.exe` of it or of its tests.

use crate::steps::*;
use crate::{foreign, setup, signals, testing, win::*};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

const HELP: &str = "\
rattle-win setup                      download Rattle's compiler and library, once
rattle-win setup zig                  download Zig, whose C compiler builds the C code of crates that have some
rattle-win new FOLDER                 make a small crate to start from
rattle-win check [FOLDER]             check every proof
rattle-win build [FOLDER]             check every proof and write an .exe
rattle-win run [FOLDER] [-- ARGS]     the same, and run it
rattle-win test [FOLDER] [-- WORD]    prove the #[test] functions and run them, or only those with WORD in their name
rattle-win watch [FOLDER]             check again each time that you save a file
rattle-win rattle ARGS                run Rattle's compiler itself
rattle-win PROGRAM [ARGS]             run a Linux program, whether Rattle's compiler made it or not
rattle-win setup alpine               download Alpine Linux, a small system with shared libraries. Or `ubuntu`
rattle-win alpine [PROGRAM ARGS]      run a program in there, or its shell. Or `ubuntu`
rattle-win setup graphics [FOLDER]    let programs in `ubuntu`, or in another system like it, use the graphics cards
rattle-win unpack ARCHIVE FOLDER      unpack another Linux system, such as one for containers
rattle-win in FOLDER [PROGRAM ARGS]   run a program in there, or its shell
rattle-win kill PID [SIGNAL]          send TERM or another signal to a running program that waits for it

  --release     with build and run: optimize fully, which takes longer
  --unproved    with build, run, test and watch: only compile, in about a second. This checks no proof.

A crate is a folder with src/main.rt, or src/lib.rt for a library, and with specs/, lemmas/ and proofs/ if
it needs them. Its name is the folder's. If it uses other crates, list their folders in a file `deps.txt`, one on
each line. Those that only its tests use go in `test-deps.txt`.

C and C++ files go in a folder `c`, and options for them in `c/options.txt`. Rust crates go in `rust-deps.toml`, written
like Cargo's dependencies. Proofs can't cover such code: a program lists in `axioms.txt` whose contracts it believes.

RATTLE_WIN_MEMORY is the number of GB that one step of a proof may reserve, and RATTLE_WIN_STACK the number of MB that a
program's stack may grow to. RATTLE_WIN_TRACE=1 prints each system call.

The toolchain is the folder `toolchain` beside this program, or the one that RATTLE_TOOLCHAIN names. `setup` can
also take it from a file that you downloaded another way: rattle-win setup FILE";

/// What follows a command: at most one folder, options, and words after `--`.
struct Request<'a> { folder: PathBuf, release: bool, unproved: bool, rest: &'a [String] }

fn request<'a>(args: &'a [String], options: &str, takes_rest: bool) -> Result<Request<'a>> {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let mut found = Request { folder: PathBuf::from("."), release: false, unproved: false, rest: args.get(end + 1..).unwrap_or(&[]) };
    let mut has_folder = false;
    for word in &args[1..end] {
        match word.as_str() {
            "--release" if options.contains("release") => found.release = true,
            "--unproved" if options.contains("unproved") => found.unproved = true,
            _ if word.starts_with('-') => return Err(format!("`{}` has no option {word}\n\n{HELP}", args[0])),
            _ if has_folder => return Err(format!("`{}` takes one folder, and there is also {word}\n\n{HELP}", args[0])),
            _ => (found.folder, has_folder) = (PathBuf::from(word), true),
        }
    }
    if end < args.len() && !takes_rest { return Err(format!("`{}` takes nothing after --\n\n{HELP}", args[0])); }
    Ok(found)
}

/// Runs one of the commands above. `None` means that it's none of them.
pub fn command(args: &[String]) -> Option<Result<i32>> {
    Some(match args.first()?.as_str() {
        "help" | "--help" | "-h" => { println!("{HELP}"); Ok(0) }
        "--version" | "-V" => { println!("rattle-win {}", env!("CARGO_PKG_VERSION")); Ok(0) }
        "setup" if matches!(args.len(), 2 | 3) && args[1] == "zig" => setup::setup_zig(args.get(2).map(String::as_str)).map(|()| 0),
        "setup" if matches!(args.len(), 2 | 3) && args[1] == "graphics" => crate::graphics::connect(args.get(2).map(String::as_str)).map(|()| 0),
        "setup" if matches!(args.len(), 2 | 3) && setup::tree_folder(&args[1]).is_some() => setup::setup_tree(&args[1], args.get(2).map(String::as_str)).map(|()| 0),
        "unpack" if args.len() == 3 => crate::unpack::unpack(Path::new(&args[1]), Path::new(&args[2])).map(|count| { println!("{count} files. Now try:\n  rattle-win in {}", args[2]); 0 }),
        "setup" if args.len() < 3 => setup::setup(args.get(1).map(String::as_str)).map(|()| 0),
        "new" if args.len() == 2 => new(Path::new(&args[1])).map(|()| 0),
        "setup" | "new" | "unpack" => Err(format!("too many or too few words\n\n{HELP}")),
        "check" => request(args, "", false).and_then(|r| check(&r.folder)).map(|()| 0),
        "build" => request(args, "release unproved", false).and_then(|r| make(&r)).map(|exe| { println!("{}", exe.to_string_lossy().replace('/', "\\")); 0 }),
        "run" => request(args, "release unproved", true).and_then(|r| {
            let exe = make(&r)?;
            Ok(Command::new(&exe).args(r.rest).status().map_err(|e| format!("{}: {e}", exe.display()))?.code().unwrap_or(1))
        }),
        "test" => request(args, "unproved", true).and_then(|r| test(&r)),
        "watch" => request(args, "unproved", false).and_then(|r| watch(&r)),
        "rattle" => toolchain().and_then(|t| compiler(&t, None).args(&args[1..]).status().map_err(|e| e.to_string())).map(|s| s.code().unwrap_or(1)),
        // Not for everyday use.
        "places" if args.len() == 2 => std::fs::read(&args[1]).map_err(|e| e.to_string()).and_then(|file| crate::image::list_places(&file)).map(|all| { for (at, what) in all { println!("{at:x} {what}"); } 0 }),
        "kill" if matches!(args.len(), 2 | 3) => kill(&args[1], args.get(2).map_or("TERM", String::as_str)).map(|()| 0),
        _ => return None,
    })
}

/// Only reaches programs that run on `rattle-win` and read this signal. Windows' own `taskkill` ends any.
fn kill(process: &str, signal: &str) -> Result<()> {
    const MAY_SET: u32 = 2;
    let name = signal.trim_start_matches('-').to_uppercase();
    let number = match name.strip_prefix("SIG").unwrap_or(&name) { "HUP" => 1, "INT" => 2, "QUIT" => 3, "USR1" => 10, "USR2" => 12, "TERM" => 15, other => other.parse().unwrap_or(0) };
    let Ok(id) = process.parse::<u32>() else { return Err(format!("`{process}` isn't the number of a process")) };
    if !(1..32).contains(&number) { return Err(format!("there is no signal {signal}. Known are HUP, INT, QUIT, USR1, USR2 and TERM")); }
    unsafe {
        let event = OpenEventW(MAY_SET, 0, signals::event_name(id, number).as_ptr());
        if event == 0 { return Err(format!("process {id} doesn't wait for this signal. `taskkill /F /PID {id}` ends a program without asking")); }
        SetEvent(event);
        CloseHandle(event);
    }
    Ok(())
}

pub fn help() -> &'static str { HELP }

fn toolchain() -> Result<PathBuf> {
    let folder = setup::folder()?;
    if !folder.join(BUILT).join("rattle").is_file() {
        return Err(format!("there is no Rattle toolchain in {} yet. `rattle-win setup` downloads it: about 350 MB, and 3 GB once it's unpacked.", folder.display()));
    }
    full(&folder)
}

/// `folder` has its specs/, lemmas/ and proofs/, if there are any, and `out` gets what is made of it. `library` names the
/// crates of the standard library that its code can use.
#[derive(Clone)]
pub struct Crate { pub name: String, pub library: Vec<&'static str>, pub folder: PathBuf, pub root: PathBuf, pub out: PathBuf, pub is_library: bool, pub keeps_tests: bool }

impl Crate {
    pub fn made(&self, kind: &str) -> PathBuf { self.out.join(format!("{}.{kind}", self.name)) }
}

fn read_crate(folder: &Path) -> Result<Crate> {
    let folder = full(folder)?;
    let name = folder.file_name().map_or(String::new(), |n| n.to_string_lossy().replace('-', "_"));
    if !name.starts_with(|c: char| c.is_ascii_lowercase()) || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
        return Err(format!("a crate's folder needs a name of small letters, digits and _, unlike `{name}`"));
    }
    let root = ["main.rt", "main.rs", "lib.rt", "lib.rs"].map(|f| folder.join("src").join(f)).into_iter().find(|f| f.is_file())
        .ok_or_else(|| format!("{} has no src/main.rt or src/lib.rt", folder.display()))?;
    Ok(Crate { library: vec!["core", "std"], is_library: root.file_stem().is_some_and(|s| s == "lib"), keeps_tests: false, out: folder.join("target"), name, folder, root })
}

/// The crate and those that it uses, each after the ones that it needs itself. All of them go in its own `target`.
fn crates_of(folder: &Path, with_tests: bool) -> Result<Vec<Crate>> {
    let mut found = Vec::new();
    add_crates(folder, with_tests, &mut Vec::new(), &mut found)?;
    let out = found.last().expect("it holds at least the folder's own crate").out.clone();
    for c in &mut found { c.out.clone_from(&out); }
    Ok(found)
}

fn add_crates(folder: &Path, with_tests: bool, above: &mut Vec<PathBuf>, found: &mut Vec<Crate>) -> Result<()> {
    let mut this = read_crate(folder)?;
    if found.iter().any(|c| c.folder == this.folder) { return Ok(()); }
    if above.contains(&this.folder) { return Err(format!("{} uses itself", this.name)); }
    if !above.is_empty() && !this.is_library { return Err(format!("{} is a program, so no other crate can use it", this.name)); }
    above.push(this.folder.clone());
    for list in if with_tests { &["deps.txt", "test-deps.txt"][..] } else { &["deps.txt"] } {
        let Ok(deps) = std::fs::read_to_string(this.folder.join(list)) else { continue };
        for line in deps.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            match LIBRARY.iter().find(|&&l| l == line) { Some(one) => if !this.library.contains(one) { this.library.push(one) }, None => add_crates(&this.folder.join(line), false, above, found)? }
        }
    }
    above.pop();
    if found.iter().any(|c| c.name == this.name) || LIBRARY.contains(&this.name.as_str()) { return Err(format!("two crates are named `{}`, so rename one", this.name)); }
    found.push(this);
    Ok(())
}

/// All files in a folder, if there is one, with their paths from it, in order.
pub fn files_in(folder: &Path) -> Result<Vec<(String, PathBuf)>> {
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

pub fn antt_files(of: &Crate, folder: &str, start: &str) -> Result<Vec<(String, PathBuf)>> {
    let files = files_in(&of.folder.join(folder))?;
    if let Some((name, _)) = files.iter().find(|(name, _)| !name.ends_with(".antt")) { return Err(format!("{folder}/ may have only .antt files, but there is {name}")); }
    Ok(files.into_iter().map(|(name, path)| (format!("{start}{name}"), path)).collect())
}

fn start(crates: &[Crate]) -> Result<Build> { Build::new(toolchain()?, crates[crates.len() - 1].folder.clone()) }

/// Checks crates of which each may use those before it.
fn prove(build: &Build, crates: &[Crate]) -> Result<()> {
    for (n, c) in crates.iter().enumerate() {
        build.check(c, &crates[..n], &[])?;
        println!("{} is proved, after {:.1} s", c.name, build.seconds());
    }
    Ok(())
}

/// Checks a crate and all that it uses. For a program, this includes the proof about the finished machine code.
fn check(folder: &Path) -> Result<()> {
    let crates = crates_of(folder, false)?;
    let build = start(&crates)?;
    prove(&build, &crates)?;
    let last = crates.last().expect("there is a crate");
    if last.is_library { return Ok(()); }
    verify(&build, &crates, &last.folder, &[], &last.made("verdict"))?;
    println!("the finished program is verified, after {:.1} s", build.seconds());
    Ok(())
}

/// Checks the last of these crates as a whole program, and writes it. If it calls foreign code, `listed_in` has the file
/// that says what to believe about that.
fn verify(build: &Build, crates: &[Crate], listed_in: &Path, options: &[String], output: &Path) -> Result<()> {
    let ((last, below), foreign) = (crates.split_last().expect("there is a crate"), foreign::crates_with(crates)?);
    if foreign.is_empty() { return build.verdict(last, below, options, None, output); }
    let axioms = foreign::axioms(listed_in, &foreign)?;
    let image = build.image(crates, &foreign, &build.objects(crates, &[])?)?;
    build.verdict(last, below, &[options, &axioms].concat(), Some(&image), output)?;
    let shown = |path: &Path| from(&build.here, path).replace('/', "\\");
    println!("This proof believes the C and Rust functions that {} names. What they promise is in {}.axioms", shown(&listed_in.join(foreign::AXIOMS)), shown(output));
    Ok(())
}

/// Compiles crates and links them, and checks no proof.
fn compile(build: &Build, crates: &[Crate], release: bool, output: &Path) -> Result<()> {
    let foreign = foreign::crates_with(crates)?;
    if foreign.is_empty() { return build.compile_only(crates, &levels(release), output); }
    link(build, crates, &foreign, &levels(release), output)
}

fn link(build: &Build, crates: &[Crate], foreign: &[&Crate], options: &[String], output: &Path) -> Result<()> {
    let objects = build.objects(crates, options)?;
    let image = if foreign.is_empty() { None } else { Some(build.image(crates, foreign, &objects)?) };
    build.link(crates.last().expect("there is a crate"), &objects, image.as_deref(), output)
}

fn levels(release: bool) -> Vec<String> { if release { vec!["-O3".into(), "--whole-program".into()] } else { Vec::new() } }

/// The same, and writes an `.exe`. An unproved one goes in a folder of its own, so that nobody takes it for a proved one.
fn make(of: &Request) -> Result<PathBuf> {
    let crates = crates_of(&of.folder, false)?;
    let last = crates.last().expect("there is a crate");
    if last.is_library { return Err(format!("{} is a library, so there is no program to make. `check` and `test` are for those.", last.name)); }
    let out = match (of.release, of.unproved) {
        (false, false) => last.out.clone(),
        (true, false) => last.out.join("release"),
        (false, true) => last.out.join("unproved"),
        (true, true) => last.out.join("unproved/release"),
    };
    let (build, program, exe) = (start(&crates)?, out.join(format!("{}.verdict", last.name)), out.join(format!("{}.exe", last.name)));
    if of.unproved {
        let program = out.join(format!("{}.linux", last.name));
        compile(&build, &crates, of.release, &program)?;
        crate::bundle::write(&program, &exe)?;
        return Ok(exe);
    }
    prove(&build, &crates)?;
    verify(&build, &crates, &last.folder, &levels(of.release), &program)?;
    println!("the finished program is verified, after {:.1} s", build.seconds());
    crate::bundle::write(&program, &exe)?;
    Ok(exe)
}

/// Proves a crate together with its tests, and runs those. Rattle's own harness calls them. It's a program that uses the
/// crate as a library, and a second one is for the tests that do IO.
fn test(of: &Request) -> Result<i32> {
    let mut crates = crates_of(&of.folder, true)?;
    let build = start(&crates)?;
    let mut tested = crates.pop().expect("there is a crate");
    (tested.out, tested.is_library, tested.keeps_tests) = (tested.out.join("tests"), true, true);
    if !of.unproved { prove(&build, &crates)?; }
    else { for (n, c) in crates.iter().enumerate() { build.code(c, &crates[..n])?; } }

    let list = build.test_list(&tested, &crates)?;
    if !of.unproved {
        build.check(&tested, &crates, &[])?;
        println!("{} is proved with its tests, after {:.1} s", tested.name, build.seconds());
    }

    let sources = build.needs("external/rattle+/bazel/harness/plain.rt")?.with_file_name("");
    let mut programs = Vec::new();
    crates.push(tested.clone());
    for (kind, root, has_proofs) in [("harness", "plain.rt", false), ("io_harness", "with_io.rt", true)] {
        let harness = Crate {
            name: format!("{}_{kind}", tested.name), root: sources.join(root), is_library: false, keeps_tests: false, ..tested.clone()
        };
        // The proofs there are only for the second program. The first one gets a folder that doesn't exist.
        let harness = Crate { folder: sources.join(if has_proofs { "" } else { "none" }), ..harness };
        if of.unproved {
            let program = harness.made("unproved");
            link(&build, &[&crates[..], &[harness]].concat(), &foreign::crates_with(&crates)?, &[], &program)?;
            programs.push(program);
        } else {
            let program = harness.made("verdict");
            let options = if has_proofs { vec!["--if-io-tests".to_string(), from(&build.here, &tested.made("rti"))] } else { Vec::new() };
            build.check(&harness, &crates, &options)?;
            verify(&build, &[&crates[..], &[harness]].concat(), &tested.folder, &options, &program)?;
            programs.push(program);
        }
    }
    println!("{}, after {:.1} s", if of.unproved { "the tests are compiled, and nothing is proved" } else { "the programs that run the tests are verified" }, build.seconds());
    drop(build);
    testing::run(&list, &programs, of.rest)
}

/// When each file of a crate and of those that it uses was last written.
fn times(folder: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
    let folders = crates_of(folder, false).map_or_else(|_| vec![folder.to_path_buf()], |all| all.into_iter().map(|c| c.folder).collect());
    let files = folders.iter().flat_map(|f| {
        let inside = ["src", "specs", "lemmas", "proofs", "c"].into_iter().flat_map(|part| files_in(&f.join(part)).unwrap_or_default());
        inside.map(|file| file.1).chain(["deps.txt", foreign::AXIOMS, foreign::RUST_DEPS].map(|list| f.join(list))).collect::<Vec<_>>()
    });
    files.map(|file| { let time = std::fs::metadata(&file).and_then(|m| m.modified()).ok(); (file, time) }).collect()
}

fn watch(of: &Request) -> Result<i32> {
    let once = || -> Result<()> {
        let crates = crates_of(&of.folder, false)?;
        let (build, (last, below)) = (start(&crates)?, crates.split_last().expect("there is a crate"));
        if of.unproved {
            if last.is_library { return Err("with --unproved, `watch` is only for programs".into()); }
            compile(&build, &crates, false, &last.out.join("unproved").join(format!("{}.linux", last.name)))?;
            println!("{} compiles, after {:.1} s. Nothing is proved.", last.name, build.seconds());
            return Ok(());
        }
        prove(&build, below)?;
        build.trial(last, below)?;
        println!("{} passes its trial, after {:.1} s. Only `check` and `build` check everything.", last.name, build.seconds());
        Ok(())
    };
    crates_of(&of.folder, false)?;
    toolchain()?;
    loop {
        let before = times(&of.folder);
        if let Err(problem) = once() { eprintln!("rattle-win: {problem}"); }
        println!("Save a file to check again, or press Ctrl+C to stop.\n");
        while times(&of.folder) == before { std::thread::sleep(Duration::from_millis(200)); }
        // An editor may write a file in several goes.
        std::thread::sleep(Duration::from_millis(50));
    }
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
    for (file, text) in [("src/main.rt", MAIN), ("proofs/Lib.antt", PROOFS), (".gitignore", "/target/\n"), (".gitattributes", "# The proof checker takes no Windows line ends.\n* text=auto eol=lf\n")] {
        let path = folder.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).and_then(|()| std::fs::write(&path, text)).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!("Now try: rattle-win run {}", folder.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> { line.split(' ').map(String::from).collect() }

    #[test]
    fn options_go_before_or_after_the_folder() {
        for line in ["run --release game -- --unproved x", "run game --release -- --unproved x"] {
            let words = words(line);
            let it = request(&words, "release unproved", true).unwrap();
            assert_eq!((it.folder.to_str(), it.release, it.unproved, it.rest.len()), (Some("game"), true, false, 2));
        }
    }

    #[test]
    fn what_a_command_does_not_know_is_refused() {
        for line in ["check --release", "build a b", "build --fast", "build a -- b"] {
            let words = words(line);
            assert!(request(&words, if words[0] == "check" { "" } else { "release unproved" }, false).is_err(), "{line}");
        }
    }
}
