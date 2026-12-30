//! Stamps the core's git sha into the binary (`PLAYTRACE_CORE_SHA`, empty when git is unavailable).
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    // ponytail: a commit made after the last source edit is picked up via .git/HEAD; a dirty-state
    // change that touches no tracked source file is not (cargo clean refreshes it).
    for p in ["build.rs", "src", "Cargo.toml", ".git/HEAD", ".git/index"] {
        println!("cargo:rerun-if-changed={p}");
    }
    let sha = git(&["rev-parse", "HEAD"])
        .filter(|s| !s.is_empty())
        .map(
            |s| match git(&["status", "--porcelain", "--untracked-files=no"]) {
                Some(d) if !d.is_empty() => format!("{s}-dirty"),
                _ => s,
            },
        );
    println!(
        "cargo:rustc-env=PLAYTRACE_CORE_SHA={}",
        sha.unwrap_or_default()
    );
}
