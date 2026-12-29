//! `playtrace doctor` with a controlled PATH, HOME and workspace: what fails, what is only missing, and that it changes nothing.

use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// A machine with nothing but the stub programs named, run from `cwd`.
fn doctor(home: &Path, cwd: &Path, programs: &[&str], env: &[(&str, &str)], args: &[&str]) -> Output {
    let bin = home.join("bin");
    let _ = fs::remove_dir_all(&bin);
    fs::create_dir(&bin).unwrap();
    for p in programs {
        fs::write(bin.join(p), "#!/bin/sh\n").unwrap();
        fs::set_permissions(bin.join(p), fs::Permissions::from_mode(0o755)).unwrap();
    }
    Command::new(BIN).arg("doctor").args(args).current_dir(cwd).env_clear().env("HOME", home).env("PATH", &bin).envs(env.iter().copied()).output().unwrap()
}

fn checks(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {o:?}"))
}

fn check<'a>(v: &'a Value, name: &str) -> &'a Value {
    v["checks"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("no {name} in {v}"))
}

#[test]
fn a_bare_machine_fails_on_what_is_required_only() {
    let d = tempfile::tempdir().unwrap();
    let o = doctor(d.path(), Path::new(ROOT), &[], &[("PY", "/nonexistent/python")], &["--json"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    let v = checks(&o);
    assert_eq!(v["ok"], false);
    let failed: Vec<&str> = v["checks"].as_array().unwrap().iter().filter(|c| c["status"] == "failed").map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(failed, ["git", "python"], "run inside the clone, so its Python counts");
    for c in v["checks"].as_array().unwrap() {
        assert_eq!(c["status"] == "ok", c.get("fix").is_none(), "everything that is not ok says how to fix it: {c}");
    }
}

#[test]
fn players_and_keys_are_found_and_the_key_is_not_printed() {
    let d = tempfile::tempdir().unwrap();
    let env = [("OPENROUTER_API_KEY", "sk-or-do-not-print")];
    let v = checks(&doctor(d.path(), d.path(), &["git", "claude", "codex", "node"], &env, &["--json"]));
    assert_eq!(check(&v, "git")["status"], "ok");
    assert_eq!(check(&v, "claude")["status"], "ok");
    assert_eq!(check(&v, "openrouter")["status"], "ok");
    assert_eq!(check(&v, "JavaScript games")["status"], "ok");
    assert_eq!(check(&v, "codex")["fix"], "codex login");
    assert!(!v.to_string().contains("do-not-print"));
    fs::create_dir(d.path().join(".codex")).unwrap();
    fs::write(d.path().join(".codex/auth.json"), "secret").unwrap();
    let text = String::from_utf8(doctor(d.path(), d.path(), &["git", "codex"], &env, &[]).stdout).unwrap();
    assert!(text.contains("signed in") && !text.contains("do-not-print") && !text.contains("secret"), "{text}");
}

#[test]
fn the_workspace_is_read_and_never_made() {
    let d = tempfile::tempdir().unwrap();
    let ws = d.path().join("ws");
    let path = ws.to_str().unwrap();
    let look = || checks(&doctor(d.path(), d.path(), &["git"], &[("PLAYTRACE_WORKSPACE", path)], &["--json"]));
    assert_eq!(check(&look(), "workspace")["fix"], "playtrace workspace init");
    assert!(!ws.exists());
    assert!(Command::new(BIN).args(["workspace", "init"]).env("PLAYTRACE_WORKSPACE", path).status().unwrap().success());
    let db = fs::read(ws.join("playtrace.db")).unwrap();
    assert_eq!(check(&look(), "workspace")["status"], "ok");
    assert_eq!(fs::read(ws.join("playtrace.db")).unwrap(), db);
    fs::write(ws.join("playtrace.db"), "not a database").unwrap();
    assert_eq!(check(&look(), "workspace")["status"], "failed");
    // the home folder is refused as a workspace
    let v = checks(&doctor(d.path(), d.path(), &["git"], &[("PLAYTRACE_WORKSPACE", d.path().to_str().unwrap())], &["--json"]));
    assert_eq!(check(&v, "workspace")["status"], "failed");
}

/// Outside a clone (the plugin's downloaded binary) the experiment scripts are missing, which is not a failure.
#[test]
fn outside_a_clone_only_git_is_required() {
    let d = tempfile::tempdir().unwrap();
    let copy = d.path().join("playtrace");
    fs::copy(BIN, &copy).unwrap();
    let bin = d.path().join("bin");
    fs::create_dir(&bin).unwrap();
    symlink("/bin/sh", bin.join("git")).unwrap();
    let o = Command::new(&copy).args(["doctor", "--json"]).current_dir(d.path()).env_clear().env("HOME", d.path()).env("PATH", &bin).output().unwrap();
    assert!(o.status.success(), "{o:?}");
    assert_eq!(check(&checks(&o), "clone")["status"], "missing");
    // inside the clone the same binary finds it
    let v = checks(&Command::new(&copy).args(["doctor", "--json"]).current_dir(ROOT).env_clear().env("HOME", d.path()).env("PATH", &bin).output().unwrap());
    assert_eq!(check(&v, "clone")["status"], "ok");
}
