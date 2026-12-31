//! `respaldo uninstall` takes away only what Respaldo made on this machine.

use crate::{
    Output,
    backup::lock,
    config::{self, ARCHIVES, PROGRAM, home, read_app, remove_file, secrets},
    cron, prompt,
};
use anyhow::{Context, Result};
use respaldo_protocol::{valid_hash, valid_name, warn};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// Also works when the configuration cannot be read.
pub fn run(path: &Path, everything: bool, yes: bool) -> Result<Output> {
    let config = config::load(path)
        .inspect_err(|e| warn(format!("respaldo: {e:#}. So if `state_dir` is in the configuration, that folder stays")))
        .ok();
    let state =
        config.as_ref().map_or_else(|| Ok(home()?.join(".local/state/respaldo")), |c| anyhow::Ok(c.state.clone()))?;
    let mut apps: BTreeSet<&str> = config.iter().flat_map(|config| config.apps.keys().map(String::as_str)).collect();
    apps.insert(ARCHIVES);
    let folder = path.parent().context("bad configuration path")?;
    warn("This removes the program and what starts it. Your backups stay on the server.");
    if everything {
        warn(format!(
            "It also removes the configuration in {}, with the PASSWORDS that open your backups. Only somebody who has \
             the server or a copy of the passwords can open the backups after that.",
            folder.display()
        ));
    } else {
        warn(format!("The configuration stays in {}, with the passwords.", folder.display()));
    }
    prompt::confirm("Remove it?", yes)?;
    // Not in the middle of a backup.
    let _locks = config.iter().flat_map(|c| apps.iter().map(|app| lock(c, app))).collect::<Result<Vec<_>>>()?;
    if let Err(e) = cron::uninstall(path) {
        warn(format!("respaldo: {e:#}. If something starts `respaldo tick` by itself, take it away by hand"));
    }

    // Other files can be in the same folders, when a person has chosen them.
    remove(&state.join("cache"), |name| valid_hash(name) || name == "CACHEDIR.TAG")?;
    remove(&state.join("tmp"), |name| name.starts_with("restic-") || name.starts_with("doctor-"))?;
    remove(&state, |name| {
        let is_socket = name.strip_suffix(".sock").is_some_and(|process| process.parse::<u32>().is_ok());
        let ours = is_socket || ["cron.log", "respaldo-restic"].contains(&name) || name.starts_with("respaldo.");
        let of_app = |end: &str| name.strip_suffix(end).is_some_and(|app| apps.contains(app));
        ours || everything && [".lock", ".schedule", ".last"].iter().any(|end| of_app(end))
    })?;
    if everything {
        let [apps, databases, passwords] = ["apps", "databases", "passwords"].map(|name| path.with_file_name(name));
        // Also when `config.toml` cannot be read.
        for file in fs::read_dir(&apps).into_iter().flatten() {
            let file = file?.path();
            if let Ok(app) = read_app(&file) {
                secrets(path, &app).iter().chain([&file]).try_for_each(|file| remove_file(file))?;
            }
        }
        let is_password = |name: &str| fs::read_to_string(passwords.join(name)).is_ok_and(|text| valid_hash(&text));
        remove(&passwords, |name| valid_name(name) && is_password(name))?;
        for name in ["link.toml", "machine.key", "new.key", "terms-accepted"] {
            remove_file(&path.with_file_name(name))?;
        }
        remove_file(path)?;
        [&apps, &databases, folder].into_iter().for_each(|folder| _ = fs::remove_dir(folder)); // only when empty
        if folder.exists() {
            warn(format!("{} stays, because something else is in it", folder.display()));
        }
    }
    let beside = ["old", "new"].map(|end| PROGRAM.with_added_extension(end));
    for file in beside.into_iter().chain([PROGRAM.with_file_name("respaldo-restic")]).filter(|file| file.exists()) {
        fs::remove_file(file)?;
    }
    let program: &PathBuf = &PROGRAM;
    fs::remove_file(program).with_context(|| format!("cannot remove {}", program.display()))?;
    let text = if everything { "Respaldo is removed" } else { "Respaldo is removed. Its configuration stays" };
    Ok(Output::new(text, json!({"program": program, "configuration_removed": everything})))
}

/// Removes some of the files of a folder, and the folder itself if nothing else is in it.
fn remove(folder: &Path, which: impl Fn(&str) -> bool) -> Result<()> {
    if !folder.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if which(&entry.file_name().to_string_lossy()) {
            let path = entry.path();
            match entry.file_type()?.is_dir() {
                true => fs::remove_dir_all(&path).with_context(|| format!("cannot remove {}", path.display()))?,
                false => remove_file(&path)?,
            }
        }
    }
    let _ = fs::remove_dir(folder);
    Ok(())
}
