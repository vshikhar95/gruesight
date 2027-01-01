use anyhow::{Context, Result, bail};
use std::io::{ErrorKind, Write};
use std::path::Path;

/// Vendor the SDK with the game so pinned runs retain the exact code they used.
/// Preflight every name. An interrupted install can be rerun if its completed files match.
pub fn install(game: &Path, example: bool) -> Result<()> {
    let mut files = vec![
        (
            "gruesight-sdk.mjs",
            include_str!("../sdk/js/gruesight-sdk.mjs"),
        ),
        (
            "gruesight-adapter.mjs",
            if example {
                include_str!("../sdk/js/gruesight-adapter.mjs")
            } else {
                include_str!("../sdk/js/adapter-template.mjs")
            },
        ),
        (
            "gruesight.toml",
            if example {
                include_str!("../sdk/js/gruesight.toml")
            } else {
                "adapter = [\"node\", \"gruesight-adapter.mjs\"]\n"
            },
        ),
    ];
    if example {
        files.extend([
            ("game.mjs", include_str!("../sdk/js/game.mjs")),
            ("index.html", include_str!("../sdk/js/index.html")),
        ]);
    }
    std::fs::create_dir_all(game).with_context(|| format!("creating {}", game.display()))?;
    let mut missing = vec![];
    for (name, contents) in files {
        let path = game.join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && std::fs::read(&path)? == contents.as_bytes() => {}
            Ok(_) => bail!(
                "{} already exists and differs from the starter; choose a new directory",
                path.display()
            ),
            Err(e) if e.kind() == ErrorKind::NotFound => missing.push((path, contents)),
            Err(e) => return Err(e).with_context(|| format!("checking {}", path.display())),
        }
    }
    for (path, contents) in missing {
        let mut tmp = tempfile::NamedTempFile::new_in(game)?;
        tmp.write_all(contents.as_bytes())?;
        tmp.persist_noclobber(&path)
            .with_context(|| format!("installing {}", path.display()))?;
    }
    if !example {
        println!(
            "Connect gruesight-adapter.mjs to your game's reset, update and screen functions."
        );
    }
    println!(
        "Adapter installed in {}. Run gruesight lint on this directory.",
        game.display()
    );
    Ok(())
}
