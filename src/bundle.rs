//! Evidence bundles: one folder with everything a judge needs about a tick range.

use crate::config::Game;
use crate::project::Doc;
use crate::protocol::{Manifest, ManifestFile, ManifestKind, TraceRecord};
use crate::render;
use crate::run::{Run, read_jsonl};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Opts {
    pub from: u64,
    pub to: u64,
    pub frames_every: Option<u64>,
    pub frames_at_events: bool,
    pub audio: bool,
    pub video: bool,
}

pub fn parse_range(s: &str) -> Result<(u64, u64)> {
    let (a, b) = s
        .split_once('-')
        .with_context(|| format!("range must be FROM-TO (ticks), got {s:?}"))?;
    let n = |x: &str| {
        x.trim()
            .parse::<u64>()
            .with_context(|| format!("bad tick {x:?} in range {s:?}"))
    };
    let (a, b) = (n(a)?, n(b)?);
    if a > b {
        bail!("range {s:?} runs backwards");
    }
    Ok((a, b))
}

fn write_jsonl<T: serde::Serialize>(path: &Path, rows: impl IntoIterator<Item = T>) -> Result<()> {
    let mut buf = String::new();
    for r in rows {
        buf += &serde_json::to_string(&r)?;
        buf.push('\n');
    }
    std::fs::write(path, buf).with_context(|| format!("writing {}", path.display()))
}

/// Build the bundle and return its directory. The old bundle is replaced only once the new one is complete.
pub fn run(run_dir: &Path, game: Option<&Path>, o: &Opts) -> Result<PathBuf> {
    if o.frames_every == Some(0) {
        bail!("--frames-every must be >= 1");
    }
    if o.video && Command::new("ffmpeg").arg("-version").output().is_err() {
        bail!("--video needs ffmpeg on PATH (ffmpeg is a plugin; install it or drop --video)");
    }
    let game = Game::for_run(run_dir, game)?;
    let doc = Doc::load(run_dir)?;
    let mut notes = vec![];
    let (from, mut to) = (o.from, o.to);
    if from > doc.end {
        bail!("tick {from} is past the end of the run (tick {})", doc.end);
    }
    if to > doc.end {
        notes.push(format!(
            "range clamped: the run ends at tick {}, not {to}",
            doc.end
        ));
        to = doc.end;
    }
    let in_range = |t: u64| (from..=to).contains(&t);

    // Which ticks to sample, and which to render.
    let std_ticks: Vec<u64> = doc
        .beats
        .iter()
        .filter(|b| b.std.is_some() && in_range(b.ev.tick))
        .map(|b| b.ev.tick)
        .collect();
    let step = o.frames_every.or(o.video.then_some(2));
    let video_ticks: Vec<u64> = step
        .map(|s| (from..=to).step_by(s as usize).collect())
        .unwrap_or_default();
    let mut frame_ticks: BTreeSet<u64> = video_ticks.iter().copied().collect();
    if o.frames_at_events {
        frame_ticks.extend([from, to]);
        frame_ticks.extend(&std_ticks);
    }
    let sampled: Vec<u64> = if frame_ticks.is_empty() {
        BTreeSet::from_iter([from, to].into_iter().chain(std_ticks))
            .into_iter()
            .collect()
    } else {
        frame_ticks.iter().copied().collect()
    };

    let bundles = run_dir.join("bundles");
    let name = format!("{from}-{to}");
    let (dir, tmp) = (bundles.join(&name), bundles.join(format!(".{name}.tmp")));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    let mut files: Vec<ManifestFile> = vec![];
    let mut add = |path: &str, kind, tick, ticks, description: String| -> Result<()> {
        let bytes = std::fs::metadata(tmp.join(path))
            .with_context(|| format!("missing bundle file {path}"))?
            .len();
        files.push(ManifestFile {
            path: path.into(),
            kind,
            tick,
            ticks,
            bytes,
            description,
        });
        Ok(())
    };

    // trace slice
    let records: Vec<TraceRecord> = read_jsonl(&run_dir.join("trace.jsonl"))?;
    let slice: Vec<&TraceRecord> = records
        .iter()
        .filter(|r| match r {
            TraceRecord::Header(_) => true,
            TraceRecord::Event(e) => in_range(e.tick),
        })
        .collect();
    write_jsonl(&tmp.join("trace.jsonl"), &slice)?;
    add(
        "trace.jsonl",
        ManifestKind::Trace,
        None,
        None,
        format!(
            "Run header plus the {} trace events with ticks {from}..{to}, in file order.",
            slice.len() - 1
        ),
    )?;

    // perception + layout from one replay
    let (r, replayed) = Run::replay_with(run_dir, &game, &sampled, true)?;
    r.abandon();
    write_jsonl(
        &tmp.join("perception.jsonl"),
        replayed.observed.iter().map(|s| &s.perception),
    )?;
    add(
        "perception.jsonl",
        ManifestKind::Perception,
        None,
        None,
        format!(
            "What the player perceived (text, UI, entities) at each of the {} sampled ticks, one JSON per line.",
            sampled.len()
        ),
    )?;
    if !replayed.observed.is_empty() && replayed.observed.iter().all(|s| s.layout.is_some()) {
        write_jsonl(
            &tmp.join("layout.jsonl"),
            replayed.observed.iter().filter_map(|s| s.layout.as_ref()),
        )?;
        add("layout.jsonl", ManifestKind::Layout, None, None, "Screen layout (sprites, text, camera, rects) at the same sampled ticks, one JSON per line.".into())?;
    } else {
        notes.push("no layout.jsonl: the adapter lacks the layout capability".into());
    }

    // check findings in range
    match std::fs::read_to_string(run_dir.join("checks.json")) {
        Ok(text) => {
            let report: Value = serde_json::from_str(&text).context("parsing checks.json")?;
            let checks: Vec<Value> = report["checks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let found: Vec<&Value> = c["findings"]
                        .as_array()?
                        .iter()
                        .filter(|f| f["tick"].as_u64().is_some_and(in_range))
                        .collect();
                    let mut c = c.clone();
                    c["findings"] = json!(found);
                    (!found.is_empty()).then_some(c)
                })
                .collect();
            let n: usize = checks
                .iter()
                .map(|c| c["findings"].as_array().map_or(0, Vec::len))
                .sum();
            let out = json!({"run": doc.id, "from": from, "to": to, "checks": checks});
            std::fs::write(
                tmp.join("checks.json"),
                serde_json::to_string_pretty(&out)? + "\n",
            )?;
            add(
                "checks.json",
                ManifestKind::Checks,
                None,
                None,
                format!(
                    "{n} check finding(s) in ticks {from}..{to} from `playtrace check` (name, status, severity, findings with tick/reason/evidence); checks with none here are omitted."
                ),
            )?;
        }
        Err(_) => notes.push("no checks.json: run `playtrace check` first".into()),
    }

    // frames
    if !frame_ticks.is_empty() {
        let list: Vec<u64> = frame_ticks.iter().copied().collect();
        let rendered = render::frames(&game, run_dir, &list, false)?;
        std::fs::create_dir_all(tmp.join("frames"))?;
        for (t, src) in list.iter().zip(&rendered) {
            let rel = format!("frames/{t}.png");
            std::fs::copy(src, tmp.join(&rel))
                .with_context(|| format!("copying {}", src.display()))?;
            add(
                &rel,
                ManifestKind::Frame,
                Some(*t),
                None,
                format!(
                    "Rendered game frame at tick {t} ({:.2} s).",
                    *t as f64 / f64::from(doc.header.tick_rate)
                ),
            )?;
        }
    }

    // audio
    let want_audio = o.audio || (o.video && game.cfg.renderer().audio.is_some());
    if want_audio {
        let wav = render::audio(&game, run_dir, from, to)?;
        std::fs::copy(&wav, tmp.join("audio.wav"))
            .with_context(|| format!("copying {}", wav.display()))?;
        add(
            "audio.wav",
            ManifestKind::Audio,
            None,
            Some([from, to]),
            format!("Rendered audio for ticks {from}..{to}."),
        )?;
    }

    // video
    if o.video {
        let step = step.unwrap_or(2);
        let secs = step as f64 / f64::from(doc.header.tick_rate);
        let mut list = String::new();
        for t in &video_ticks {
            list += &format!(
                "file '{}'\nduration {secs}\n",
                tmp.join(format!("frames/{t}.png")).display()
            );
        }
        if let Some(t) = video_ticks.last() {
            list += &format!("file '{}'\n", tmp.join(format!("frames/{t}.png")).display());
        }
        std::fs::write(tmp.join("list.txt"), list)?;
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
            "list.txt",
        ]);
        if want_audio {
            cmd.args(["-i", "audio.wav"]);
        }
        cmd.args([
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
        ]);
        if want_audio {
            cmd.args(["-c:a", "aac", "-shortest"]);
        }
        let out = cmd
            .arg("video.mp4")
            .current_dir(&tmp)
            .output()
            .context("running ffmpeg")?;
        if !out.status.success() {
            bail!(
                "ffmpeg failed ({}):\n{}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        std::fs::remove_file(tmp.join("list.txt"))?;
        add(
            "video.mp4",
            ManifestKind::Video,
            None,
            Some([from, to]),
            format!(
                "Video of ticks {from}..{to}: a frame every {step} ticks ({:.0} fps){}.",
                1.0 / secs,
                if want_audio {
                    ", with audio"
                } else {
                    ", no audio"
                }
            ),
        )?;
        if !want_audio {
            notes.push("video has no audio: no [renderer] audio command".into());
        }
    }

    let h = &doc.header;
    let s = |t: u64| t as f64 / f64::from(h.tick_rate);
    let manifest = Manifest {
        run: doc.id.clone(),
        game: h.game.clone(),
        game_version: h.game_version.clone(),
        git: h.git.clone(),
        seed: h.seed,
        start: h.start.clone(),
        mode: h.mode,
        tick_rate: h.tick_rate,
        from,
        to,
        from_s: s(from),
        to_s: s(to),
        created: humantime::format_rfc3339_seconds(std::time::SystemTime::now()).to_string(),
        files,
        sampled_ticks: sampled,
        notes,
    };
    std::fs::write(
        tmp.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&tmp, &dir).with_context(|| format!("moving bundle into {}", dir.display()))?;
    Ok(dir)
}
