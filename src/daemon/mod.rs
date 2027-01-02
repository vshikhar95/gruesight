//! The run's daemon: the process that holds its engine, its run lock and its commits, behind a Unix socket.
//!
//! One JSON line per request and per reply, tagged by `op`. Requests are served one at a time (a resend of a
//! step queues behind the step that is running; there is no in-flight table). The replies:
//!
//! - `{"op":"step","prior_seq":n,"action":"...","view":{...}}` answers exactly one of
//!   `{"ok":"receipt",<Receipt>}`, `{"ok":"head_moved","head":n,"at_next":<Receipt>}`,
//!   `{"err":"run_closed","end_reason":"...","last":<Receipt or null>}`, `{"err":"stale_sequence","head":n}`,
//!   `{"err":"usage","text":"..."}`. The order of checks is fixed: look the step up at `prior_seq + 1`
//!   (a saved receipt wins, even on a closed run), then the run is closed, then the head is not `prior_seq`,
//!   then the action parses, and only then does anything run.
//! - `{"op":"look","read":"look|look json|hash|layout|help","view":{...}}` answers `{"ok":"view","text","head",
//!   "closed","end_reason"}`; none of the reads is a step.
//! - `{"op":"head"}` answers `{"head","closed","end_reason","last"}`.
//! - `{"op":"close","reason":"turn_cap|closed_by_harness|quit"}` answers `{"closed":true,"already":bool}`; the
//!   daemon then exits.
//! - `{"op":"ping"}` and `{"op":"stop"}`.
//!
//! Fields beyond those (`message`, `stats`, `tick`, `during_call`, `exit`, `code`) are additive: they carry what a
//! client needs to print an error exactly as the one-shot path does. A daemon that is started on a CLOSED run
//! holds the lock and the database but no engine, and answers lookups and `head` from the store.
//!
//! A step's reply is built from the receipt `Run::commit_call` returned, after the commit. The word
//! `closed` is never part of a receipt's text: the client renders it from the receipt's `closed` flag.
//!
//! This file holds the protocol both sides see (`Cmd`, `Request`, `ViewOpts`, `NotesCfg`, `receipt_json`, the socket path, `run`);
//! `client` is the `act`/`close` side, `start` spawns a daemon, `server` is the request loop and `ops` the handlers it calls.

mod client;
mod ops;
mod server;
mod start;

use client::call;
pub use client::{Act, act, answer_saved, close, saved_in};
use server::serve;
use start::start;

use crate::run::Invocation;
use crate::store::commit::Receipt;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A daemon that finds the run's lock held exits with this status (EX_TEMPFAIL) and one line: the run is already
/// served. Its starter then waits for the holder's socket.
pub const EXIT_SERVED: i32 = 75;

#[derive(clap::Subcommand)]
pub enum Cmd {
    /// Keep a live adapter for a run so `act` skips the replay (falls back to replay when not running).
    Start {
        run: PathBuf,
        #[arg(long)]
        game: Option<PathBuf>,
        /// Exit (leaving the run open) after this many seconds without a command.
        #[arg(long, default_value_t = 900)]
        idle_secs: u64,
        /// Seconds to wait for the daemon's replay before giving up (default: the run's `[store] rebuild_secs`).
        #[arg(long)]
        ready_secs: Option<u64>,
    },
    /// Stop the run's daemon (the run stays open).
    Stop { run: PathBuf },
    /// Print whether a daemon serves the run; exits 1 if not.
    Status { run: PathBuf },
    /// Print the path of the run's socket (for tests and scripts).
    #[command(hide = true)]
    Socket {
        run: PathBuf,
        #[arg(long)]
        game: Option<PathBuf>,
    },
    #[command(hide = true)]
    Serve {
        run: PathBuf,
        #[arg(long)]
        game: Option<PathBuf>,
        #[arg(long, default_value_t = 900)]
        idle_secs: u64,
        /// The rebuild timer (set by `start --ready-secs`; default: the run's `[store] rebuild_secs`).
        #[arg(long)]
        ready_secs: Option<u64>,
    },
}

/// `--notes` for a call through the daemon: the notebook file and its game's runs dir.
#[derive(Serialize, Deserialize)]
pub struct NotesCfg {
    pub path: std::path::PathBuf,
    pub runs_dir: std::path::PathBuf,
    /// Whether NOTES shows each note's status tag (`notebook::tags_shown`); a plan's `claims_told`.
    #[serde(default = "tags_default")]
    pub tags: bool,
}

fn tags_default() -> bool {
    true
}

/// What shapes the text of one call: the per-call view options of `act`.
#[derive(Serialize, Deserialize, Default)]
pub struct ViewOpts {
    #[serde(default)]
    pub strict: bool,
    /// `--facts` of this call.
    #[serde(default)]
    pub facts: Option<String>,
    /// `--notes`: the notebook to show, resolved by the client.
    #[serde(default)]
    pub notes: Option<NotesCfg>,
    /// `--experience-since-fork`.
    #[serde(default)]
    pub exp_since_fork: bool,
    /// The client's command line and agent session (the call runs in this process).
    #[serde(default)]
    pub invocation: Option<Invocation>,
    /// The caller's player session (`player_sessions.n`).
    #[serde(default)]
    pub session: Option<u64>,
}

fn default_read() -> String {
    "look".into()
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Step {
        prior_seq: u64,
        action: String,
        #[serde(default)]
        view: ViewOpts,
    },
    Look {
        #[serde(default = "default_read")]
        read: String,
        #[serde(default)]
        view: ViewOpts,
    },
    Head,
    Close {
        reason: String,
    },
    Ping,
    Stop,
}

// ---------------------------------------------------------------- the socket

/// The run's socket, inside a private directory: `<workspace>/sockets` (only the workspace's owner can create things in it, so no other
/// local user can plant a fake socket or squat the name), or, when that socket path would be over 100 bytes (macOS `sun_path` is 104),
/// `/tmp/gruesight-sockets-<uid>`. No environment variable is consulted: the relay, the connector and a player's scrubbed environment
/// must all name the same directory. The directory is created 0700; an existing one that is a symlink, not ours, or open to
/// group/others is refused (in the `/tmp` fallback a squatted directory therefore fails closed: the daemon will not start). The name is
/// `pt-<first 16 hex of sha256(realpath(workspace) + run id)>.sock`: stable across builds, and independent of the run directory's path.
fn socket_path(workspace: &Path, run_id: &str) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let mut key = workspace.as_os_str().as_bytes().to_vec();
    key.extend_from_slice(run_id.as_bytes());
    let name = format!("pt-{}.sock", &crate::notebook::sha_hex(&key)[..16]);
    // The directory choice is made from the canonical path, so `ws` and `ws/.` agree.
    let canon = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let mut base = canon.join("sockets");
    if base.join(&name).as_os_str().len() > 100 {
        base = Path::new("/tmp").join(format!("gruesight-sockets-{uid}"));
    }
    if base.join(&name).as_os_str().len() > 100 {
        bail!(
            "socket path {} is too long for a Unix socket (macOS sun_path is 104 bytes)",
            base.join(&name).display()
        );
    }
    private_dir(&base, uid)?;
    Ok(base.join(name))
}

/// Create `base` (mode 0700) if missing and refuse it unless it is a real directory of ours closed to group and others.
fn private_dir(base: &Path, uid: u32) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(base) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).with_context(|| format!("creating {}", base.display())),
    }
    let meta = std::fs::symlink_metadata(base)?;
    if !meta.is_dir() || meta.uid() != uid || meta.permissions().mode() & 0o077 != 0 {
        bail!(
            "{} is not a private directory of uid {uid} (want owner us, mode 0700, not a symlink); refusing to use it",
            base.display()
        );
    }
    Ok(())
}

/// The socket of the daemon that serves the run in `dir`.
pub(crate) fn socket_for(dir: &Path, game: Option<&Path>) -> Result<PathBuf> {
    let (workspace, id) = crate::workspace::locate(dir, game)?;
    socket_path(&workspace, &id)
}

// ---------------------------------------------------------------- the commands

pub fn run(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Start {
            run,
            game,
            idle_secs,
            ready_secs,
        } => start(&run, game.as_deref(), idle_secs, ready_secs),
        Cmd::Stop { run } => {
            match call(&run, None, &Request::Stop) {
                Some(_) => println!("stopped"),
                None => println!("not running"),
            }
            Ok(())
        }
        Cmd::Status { run } => match call(&run, None, &Request::Ping) {
            Some(r) => {
                println!("running at tick {}", r["tick"]);
                Ok(())
            }
            None => {
                println!("not running");
                std::process::exit(1)
            }
        },
        Cmd::Socket { run, game } => {
            println!("{}", socket_for(&run, game.as_deref())?.display());
            Ok(())
        }
        Cmd::Serve {
            run,
            game,
            idle_secs,
            ready_secs,
        } => serve(&run, game.as_deref(), idle_secs, ready_secs),
    }
}

// ---------------------------------------------------------------- the handlers

fn receipt_json(r: &Receipt) -> Value {
    let mut v = serde_json::to_value(r).expect("a receipt serializes");
    v["ok"] = json!("receipt");
    v
}
