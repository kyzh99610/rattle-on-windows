//! Runs programs built by the Rattle compiler directly on Windows.
//!
//! The program's own machine code runs at full speed. Only its requests to Linux are translated, and the way in
//! which C code finds its thread's data.

mod alarms;
mod bundle;
mod calls;
mod context;
mod display;
mod events;
mod family;
mod files;
mod foreign;
mod graphics;
mod image;
mod known;
mod local;
mod locks;
mod memory;
mod net;
mod newer;
mod pipes;
mod proc;
mod project;
mod rewrite;
mod ptys;
mod rules;
mod segments;
mod setup;
mod shared;
mod signals;
mod sound;
mod steps;
mod system;
mod terminal;
mod testing;
mod tree;
mod unpack;
mod watches;
mod win;

/// How large the first thread's stack may get, which others read as their limit too. RATTLE_WIN_STACK is a number of MB.
pub static STACK_BYTES: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| std::env::var("RATTLE_WIN_STACK").ok().and_then(|text| text.parse::<u64>().ok()).unwrap_or(8).clamp(1, 1 << 20) << 20);

fn main() {
    family::born();
    tree::start();
    display::older::keep();
    let args: Vec<String> = std::env::args().collect();
    let (name, outcome) = if let Some(program) = bundle::own() {
        (args[0].clone(), run(program, args.iter().map(|a| a.clone().into_bytes()).collect()).map(|()| 0))
    } else if let Some(outcome) = project::command(&args[1..]) {
        ("rattle-win".to_string(), outcome)
    } else if let Some((folder, rest)) = in_tree(&args[1..]) {
        (args[1].clone(), run_in(&folder, rest).map(|()| 0))
    } else if let Some(path) = args.get(1) {
        (path.clone(), run_file(path, &args[1..]).map(|()| 0))
    } else {
        eprintln!("{}", project::help());
        std::process::exit(2);
    };
    match outcome {
        Ok(code) => std::process::exit(code),
        Err(problem) => {
            eprintln!("{name}: {problem}");
            std::process::exit(126);
        }
    }
}

/// The Linux system that a command names, and what comes after that.
fn in_tree(args: &[String]) -> Option<(std::path::PathBuf, &[String])> {
    let name = args.first()?;
    if name == "in" && args.len() > 1 { return Some((args[1].clone().into(), &args[2..])); }
    setup::tree_folder(name).map(|folder| (folder, &args[1..]))
}

/// Runs a program of a Linux system, or the shell of its first user.
fn run_in(folder: &std::path::Path, args: &[String]) -> Result<(), String> {
    if !folder.join("etc").is_dir() || !tree::enter(folder) { return Err(format!("there is no Linux system in {}. `rattle-win setup alpine` and `rattle-win setup ubuntu` download one", folder.display())); }
    let users = files::resolve("/etc/passwd").ok().and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
    let shell = users.lines().next().and_then(|line| line.rsplit(':').next()).filter(|s| s.starts_with('/')).unwrap_or("/bin/sh");
    let args = if args.is_empty() { vec![shell.to_string(), "-l".into()] } else { args.to_vec() };
    let (path, args) = family::locate(&args)?;
    run_linux(path, args)
}

/// Runs a program from its file. If that lies in a Linux system, it runs in there.
fn run_file(path: &str, args: &[String]) -> Result<(), String> {
    let mut args = args.to_vec();
    if tree::root().is_none() && let Some(folder) = tree::around(path.as_ref()) { tree::enter(&folder); }
    let full = std::path::absolute(path).map_err(|e| e.to_string())?;
    let full = full.to_string_lossy();
    if let Some(name) = tree::name_of(&full) { args[0] = name; }
    let place = tree::follow(full.into_owned(), true).map_err(|_| "its links lead in a circle".to_string())?;
    run_linux(place.into(), args.into_iter().map(String::into_bytes).collect())
}

fn run_linux(path: std::path::PathBuf, args: Vec<Vec<u8>>) -> Result<(), String> {
    let file = std::fs::read(&path).map_err(|e| e.to_string())?;
    let _ = system::PROGRAM.set(path);
    run(file, args)
}

/// Windows' number of the thread that the program starts on.
pub static FIRST_THREAD: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

fn run(file: Vec<u8>, args: Vec<Vec<u8>>) -> Result<(), String> {
    let image = image::load(&file)?;
    drop(file);
    if calls::is_traced() {
        eprintln!("[loaded at {:#x}: {}]", image.base, image.summary);
    }
    let stack = image::make_stack(&image, &args, &family::variables(), *STACK_BYTES)?;
    prepare();
    context::Context::new(image.start, stack).start(0)
}

/// What the process needs before the program can run in it.
pub fn prepare() {
    let _ = FIRST_THREAD.set(unsafe { win::GetCurrentThreadId() });
    if calls::is_counted() {
        std::thread::spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            eprintln!("[{} now:\n{}{}]", family::number(), signals::what_threads_do(), calls::what_took_long());
        });
    }
    unsafe {
        win::SetConsoleOutputCP(65001);
        win::SetConsoleCP(65001);
        win::AddVectoredExceptionHandler(1, context::on_exception);
        signals::listen_to_console();
        terminal::prepare();
    }
}
