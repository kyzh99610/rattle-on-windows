//! Makes Rust code of `rules/src/lib.rt`, which Rattle has proved: it leaves out the contracts, each of which is on a
//! line of its own. What is left means the same in both languages.

use std::{env, fs, path::Path};

fn main() {
    const RULES: &str = "rules/src/lib.rt";
    println!("cargo:rerun-if-changed={RULES}");
    let is_contract = |line: &str| ["ensures {", "requires {", "#![", "//!"].iter().any(|start| line.trim_start().starts_with(start));
    let code: Vec<String> = fs::read_to_string(RULES).unwrap().lines().filter(|line| !is_contract(line)).map(|line| line.to_string() + "\n").collect();
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("rules.rs"), code.concat()).unwrap();

    // Only programs with windows need these, and all others start faster without them.
    for library in ["user32", "gdi32", "dwmapi", "imm32", "shell32", "shcore", "advapi32", "ole32"] { println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{library}.dll"); }
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
}
