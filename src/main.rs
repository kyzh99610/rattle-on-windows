//! Runs programs built by the Rattle compiler directly on Windows.
//!
//! The program's own machine code runs at full speed. Only its requests to Linux are translated, and the way in
//! which C code finds its thread's data.

mod alarms;
mod bundle;
mod calls;
mod context;
mod events;
mod family;
mod files;
mod foreign;
mod image;
mod locks;
mod memory;
mod net;
mod pipes;
mod project;
mod rewrite;
mod rules;
mod setup;
mod shared;
mod signals;
mod steps;
mod system;
mod terminal;
mod testing;
mod win;

/// How large the first thread's stack may get, which others read as their limit too. RATTLE_WIN_STACK is a number of MB.
pub static STACK_BYTES: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| std::env::var("RATTLE_WIN_STACK").ok().and_then(|text| text.parse::<u64>().ok()).unwrap_or(8).clamp(1, 1 << 20) << 20);

fn main() {
    family::born();
    let args: Vec<String> = std::env::args().collect();
    let (name, outcome) = if let Some(program) = bundle::own() {
        (args[0].clone(), run(program, &args).map(|()| 0))
    } else if let Some(outcome) = project::command(&args[1..]) {
        ("rattle-win".to_string(), outcome)
    } else if let Some(path) = args.get(1) {
        let file = std::fs::read(path).map_err(|e| e.to_string());
        if let Ok(full) = std::fs::canonicalize(path) { let _ = system::PROGRAM.set(full); }
        (path.clone(), file.and_then(|f| run(f, &args[1..])).map(|()| 0))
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

/// Windows' number of the thread that the program starts on.
pub static FIRST_THREAD: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

fn run(file: Vec<u8>, args: &[String]) -> Result<(), String> {
    let image = image::load(&file)?;
    drop(file);
    if calls::is_traced() {
        eprintln!("[loaded at {:#x}: {}]", image.base, image.summary);
    }
    let args: Vec<Vec<u8>> = args.iter().map(|a| a.clone().into_bytes()).collect();
    let stack = image::make_stack(&image, &args, &family::variables(), *STACK_BYTES)?;
    prepare();
    context::Context::new(image.entry, stack).start(0)
}

/// What the process needs before the program can run in it.
pub fn prepare() {
    let _ = FIRST_THREAD.set(unsafe { win::GetCurrentThreadId() });
    unsafe {
        win::SetConsoleOutputCP(65001);
        win::SetConsoleCP(65001);
        win::AddVectoredExceptionHandler(1, context::on_exception);
        signals::listen_to_console();
        terminal::prepare();
    }
}
