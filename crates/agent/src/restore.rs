//! Puts a backup back: into a new folder, or where its files were.

use crate::{
    Output,
    backup::{is_upload, local_time, lock, make, pick, pick_verified, verify},
    browse::{DATABASES, Node, printable, restic, roots},
    config::{Config, home, private_dir},
    link::{Link, Socket},
    prompt,
    restic::{Stop, command, space, spawn, until_stopped, wait},
};
use anyhow::{Context, Result, ensure};
use respaldo_protocol::{BEFORE_RESTORE, Backup, FILES, exactly, is_files, warn};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::stderr,
    iter,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};

/// Restic writes it for each byte of a name that is not UTF-8.
const NOT_TEXT: char = char::REPLACEMENT_CHARACTER;

#[derive(clap::Args)]
pub struct Options {
    /// Folder to restore into. It has to be new or empty
    #[arg(long, conflicts_with = "in_place")]
    pub target: Option<PathBuf>,
    /// Put the files back where they were. What would be overwritten is shown and backed up first
    #[arg(long)]
    pub in_place: bool,
    /// Restore only this file or folder, or without a slash at the start what fits this pattern, such as "*.php"
    #[arg(long, value_name = "PATH", value_parser = wanted)]
    only: Vec<String>,
    /// Restore even if it cannot be proven which machine made the backup
    #[arg(long)]
    unverified: bool,
    /// Overwrite files without asking
    #[arg(long, requires = "in_place")]
    yes: bool,
}

pub async fn run(config: &Config, name: &str, number: Option<u64>, options: &Options) -> Result<Output> {
    until_stopped(restore(config, name, number, options)).await
}

async fn restore(config: &Config, name: &str, number: Option<u64>, options: &Options) -> Result<Output> {
    let app = config.app(name)?;
    // Not next to a backup: for the server the reads of the restore would be those of the backup, and it could
    // delete old data as soon as the backup is done.
    let _lock = lock(config, name)?;
    let link = Link::new(config)?;
    let (backup, finish) = pick(config, &link, name, number).await?;
    ensure!(
        options.target.is_some() || !is_upload(config, &backup),
        "backup {} was uploaded in the browser, so it has no original place. Say where to with --target",
        backup.number
    );
    let proof = verify(config, name, &backup);
    let is_ours = proof.is_ok() && backup.machine == config.machine;
    if !options.unverified {
        proof.context("nothing was restored. To restore it anyway, add --unverified")?;
    }
    let (mut parts, mut changed) = (finish.parts, None);
    let target = match &options.target {
        Some(target) => std::path::absolute(target)?,
        None => {
            if let Some(files) = parts.remove(FILES) {
                changed = in_place(config, &link, name, (&backup, is_ours), &files, options).await?;
            }
            // Only for the databases: they never go where they were.
            free_folder(name, backup.number)?
        }
    };
    if target.exists() {
        let mut entries = target.read_dir().with_context(|| format!("cannot open {}", target.display()))?;
        ensure!(entries.next().is_none(), "{} is not empty. Choose a new folder", target.display());
    } else if !parts.is_empty() {
        private_dir(&target)?; // a backup can hold passwords
    }
    let databases = target.join(DATABASES);
    for (part, snapshot) in parts {
        // The files get their old paths below the target, and the databases a folder of their own.
        let target = if is_files(&part) { &target } else { &databases };
        write_files(config, &link, name, &snapshot, target, &options.only).await?;
    }
    for folder in [&databases, &target] {
        let _ = std::fs::remove_dir(folder); // only when it is empty
    }
    let is_empty = target.read_dir().map_or(true, |mut entries| entries.next().is_none());
    ensure!(
        changed.is_some() || !is_empty,
        "nothing in backup {} fits. To see what is in it: respaldo files {name} {}",
        backup.number,
        backup.number
    );

    let (number, time) = (backup.number, local_time(backup.time_ms));
    let place = options.target.as_ref().map_or("its original place".into(), |_| target.display().to_string());
    let mut text = format!("Restored backup {number} of {time} into {place}");
    let mut commands = vec![];
    for (part, database) in &app.databases {
        let dump = databases.join(database.file_name(part));
        if dump.exists() {
            commands.push(database.import(&dump));
        }
    }
    let databases = databases.exists().then_some(databases);
    if let Some(folder) = &databases {
        text += &format!("\n\nThe databases are in {}, and those in use were not changed.", folder.display());
    }
    if !commands.is_empty() {
        text += &format!(
            " To import them into new ones:\n\n{}\n\nOn shared hosting, make the new database in the panel of the \
             hosting first.",
            commands.join("\n")
        );
    }
    let (overwritten, safety) = changed.unwrap_or_default();
    let json = json!({
        "app": name,
        "backup": number,
        "target": options.target.as_ref().map(|_| &target),
        "overwritten": overwritten,
        "safety_backup": safety,
        "databases": databases,
        "import": commands,
    });
    Ok(Output::new(text, json))
}

/// A new folder in the home folder, with a number at the end from the second one on.
pub fn free_folder(name: &str, backup: u64) -> Result<PathBuf> {
    let first = home()?.join(format!("respaldo-{name}-{backup}"));
    let others = (2..).map(|n| first.with_file_name(format!("respaldo-{name}-{backup}-{n}")));
    iter::once(first.clone()).chain(others).find(|folder| !folder.exists()).context("no free name for a folder")
}

/// For restic everything is a pattern, but a whole path is meant as it is.
fn wanted(only: &str) -> Result<String> {
    ensure!(!only.contains(NOT_TEXT), "this name is not UTF-8. Choose the folder that it is in");
    Ok(if only.starts_with('/') { exactly(Path::new(only)) } else { only.into() })
}

/// Folders on this machine, and what comes back into each of them. The paths of an app start below them, because
/// this user may not be allowed to change the folders above.
fn places(roots: &[PathBuf], only: &[String]) -> BTreeMap<PathBuf, BTreeSet<String>> {
    let mut places = BTreeMap::<_, BTreeSet<_>>::new();
    for root in roots {
        let parent = root.parent().unwrap_or(root);
        let above = exactly(parent);
        let inside = |pattern: &String| match pattern.strip_prefix(above.trim_end_matches('/')) {
            Some(rest) if rest.starts_with('/') => Some(rest.to_string()),
            _ => (!pattern.starts_with('/')).then(|| pattern.clone()),
        };
        let name = root.file_name().map_or("/*".into(), |name| exactly(&Path::new("/").join(name)));
        let patterns: Vec<_> = if only.is_empty() { vec![name] } else { only.iter().filter_map(inside).collect() };
        if !patterns.is_empty() {
            places.entry(parent.to_path_buf()).or_default().extend(patterns);
        }
    }
    places
}

/// The files and links in these places that a restore would replace, and with `same` also those that are already as
/// in the backup. Nothing if the backup has nothing for these places.
async fn try_out(
    config: &Config,
    link: &Arc<Link>,
    name: &str,
    snapshot: &str,
    places: &BTreeMap<PathBuf, BTreeSet<String>>,
    same: bool,
) -> Result<Option<BTreeSet<PathBuf>>> {
    #[derive(Deserialize)]
    struct Step {
        action: String,
        item: String,
    }
    let (mut is_empty, mut files, mut folders) = (true, BTreeSet::new(), BTreeSet::new());
    for (folder, only) in places {
        let mut args = vec!["--dry-run".into(), "--verbose=2".into(), "--target".into(), folder.display().to_string()];
        args.extend(only.iter().map(|pattern| format!("--include={pattern}")));
        args.extend(["--".into(), format!("{snapshot}:{}", folder.display())]);
        let answer = restic(config, link, name, "restore", &args).await?;
        let steps = || answer.lines().filter_map(|line| serde_json::from_str::<Step>(line).ok());
        let place = |step: &Step| folder.join(step.item.trim_start_matches('/'));
        is_empty &= steps().next().is_none();
        for step in steps().filter(|step| same || step.action != "unchanged") {
            let path = place(&step);
            ensure!(
                same || !step.item.contains(NOT_TEXT),
                "nothing was restored. The name {} is not UTF-8, so nobody can see what would be overwritten. Restore \
                 into a new folder instead",
                printable(&path)
            );
            // For a link, or a file where the backup has a link, restic does not say that something is there already.
            match path.symlink_metadata() {
                Ok(there) if there.is_dir() => _ = folders.insert(path),
                Ok(_) => _ = files.insert(path),
                Err(_) => {}
            }
        }
        steps().for_each(|step| _ = place(&step).parent().map(|parent| folders.remove(parent)));
    }
    if !same {
        // Restic does not say what is a folder. Nothing comes back into these, so they can also be files.
        folders.retain(|folder| folder.read_dir().is_ok_and(|mut entries| entries.next().is_some()));
        let mut blocked = BTreeSet::new();
        for some in Vec::from_iter(&folders).chunks(1000) {
            let paths = some.iter().map(|folder| folder.display().to_string());
            let args: Vec<_> = iter::once(snapshot.into()).chain(paths).collect();
            let answer = restic(config, link, name, "ls", &args).await?;
            let nodes = answer.lines().filter_map(|line| serde_json::from_str::<Node>(line).ok());
            blocked.extend(nodes.filter(|node| !node.is_folder()).map(|node| node.path));
        }
        blocked.retain(|path| folders.contains(path));
        ensure!(
            blocked.is_empty(),
            "nothing was restored. There are folders now where the backup has files. Move them away, or restore into a \
             new folder instead:{}",
            some(&blocked)
        );
    }
    Ok((!is_empty).then_some(files))
}

/// The first of many paths, one per line.
fn some(paths: &BTreeSet<PathBuf>) -> String {
    let shown: String = paths.iter().take(20).map(|path| format!("\n  {}", printable(path))).collect();
    shown + if paths.len() > 20 { "\n  ..." } else { "" }
}

/// Returns what was overwritten, and the number of the backup that still has it. Nothing if the backup has nothing
/// that was asked for. The backup comes with whether it is proven that this machine made it.
async fn in_place(
    config: &Config,
    link: &Arc<Link>,
    name: &str,
    (backup, is_ours): (&Backup, bool),
    snapshot: &str,
    options: &Options,
) -> Result<Option<(BTreeSet<PathBuf>, Option<u64>)>> {
    let roots = roots(config, link, name, backup, snapshot).await?;
    let mut places = places(&roots, &options.only);
    let Some(mut overwritten) = try_out(config, link, name, snapshot, &places, false).await? else { return Ok(None) };
    let mut app = config.app(name)?.clone();
    if !is_ours {
        warn(format!(
            "This backup is of another machine, or nothing proves that it is of this one. The server says: {}",
            backup.machine
        ));
        let own: Vec<_> = app.paths.iter().flat_map(|path| [Some(path.clone()), path.canonicalize().ok()]).collect();
        let is_own = |root: &&PathBuf| own.iter().flatten().any(|path| root.starts_with(path));
        let others: BTreeSet<_> = roots.iter().filter(|root| !is_own(root)).cloned().collect();
        if !others.is_empty() {
            let others = format!("These folders do not belong to {name} on this machine:{}", some(&others));
            ensure!(!options.yes, "nothing was restored. {others}\nUse --target, or confirm it without --yes");
            warn(others);
        }
    }
    warn(format!("This is backup {} of {}.", backup.number, local_time(backup.time_ms)));
    match overwritten.len() {
        0 => warn("No file is overwritten. Only what is missing comes back."),
        n => warn(format!("What is missing comes back, and {n} files are overwritten:{}", some(&overwritten))),
    }
    warn("Files that are not in the backup stay as they are.");
    prompt::confirm("Go on?", options.yes)?;
    if !options.yes {
        // There can be new files since the question.
        overwritten = try_out(config, link, name, snapshot, &places, false).await?.unwrap_or_default();
    }
    let mut safety = None;
    if !overwritten.is_empty() {
        warn("First a backup of how it is now...");
        // A link leads to another place by now, or the paths of the app were changed.
        app.paths.extend(roots);
        let made = make(config, name, &app, Some(BEFORE_RESTORE)).await.context(
            "nothing was restored, because first there has to be a backup of how it is now. Without one you can \
             restore into a new folder with --target",
        )?;
        let number = made.json["backup"].as_u64().context("the backup has no number")?;
        let (_, finish) = pick_verified(config, link, name, Some(number)).await?;
        let snapshot = finish.parts.get(FILES).context("that backup has no files")?;
        let changing = places.iter().filter(|(folder, _)| overwritten.iter().any(|file| file.starts_with(folder)));
        let changing = changing.map(|(folder, only)| (folder.clone(), only.clone())).collect();
        // Files can be left out by now, or belong to a database that is in use.
        let saved = try_out(config, link, name, snapshot, &changing, true).await?.unwrap_or_default();
        let lost: BTreeSet<_> = overwritten.difference(&saved).cloned().collect();
        ensure!(
            lost.is_empty(),
            "nothing was restored. That backup does not have these files, so they would be lost. Restore into a new folder instead:{}",
            some(&lost)
        );
        warn(format!("{}\nTo undo this restore: respaldo restore {name} {number} --in-place", made.text));
        safety = Some(number);
    }
    while let Some((folder, only)) = places.pop_first() {
        write_files(config, link, name, &format!("{snapshot}:{}", folder.display()), &folder, &only).await?;
    }
    Ok(Some((overwritten, safety)))
}

async fn write_files(
    config: &Config,
    link: &Arc<Link>,
    name: &str,
    source: &str,
    target: &Path,
    only: impl IntoIterator<Item = &String>,
) -> Result<()> {
    let (socket, mut stop) = (Socket::open(link.clone(), &config.state)?, Stop::listen()?);
    let mut command = command(config, config.app(name)?, &socket, &config.id(name))?;
    command.args(["restore", "--no-lock"]).args(space(config)?.options()).arg("--target").arg(target);
    command.args(only.into_iter().map(|only| format!("--include={only}"))).arg("--").arg(source);
    // What restic says is for people, and the result of this program may be for a script.
    command.stdout(Stdio::from(stderr()));
    ensure!(wait(&mut spawn(&mut command)?, &mut stop).await?.success(), "the restore did not finish");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_is_not_text_is_no_choice() {
        assert!(wanted("/a/caf\u{FFFD}.txt").is_err());
    }

    #[test]
    fn a_whole_path_is_no_pattern() {
        let all = ["/a/b[1]*.txt", "/a/b/", "*.php", "b/*.txt"].map(|only| wanted(only).unwrap());
        assert_eq!(all, [r"/a/b\[1]\*.txt", "/a/b", "*.php", "b/*.txt"]);
    }

    #[test]
    fn only_the_folders_of_an_app_are_touched() {
        let places = |roots: &[&str], only: &[&str]| -> Vec<(String, Vec<String>)> {
            let roots: Vec<PathBuf> = roots.iter().map(PathBuf::from).collect();
            let only: Vec<String> = only.iter().map(|text| text.to_string()).collect();
            let places = places(&roots, &only).into_iter();
            places.map(|(folder, only)| (folder.display().to_string(), only.into_iter().collect())).collect()
        };
        let place = |folder: &str, only: &[&str]| (folder.into(), only.iter().map(|text| text.to_string()).collect());
        assert_eq!(places(&["/home/me/a", "/home/me/b*"], &[]), [place("/home/me", &["/a", r"/b\*"])]);
        assert_eq!(places(&["/a"], &[]), [place("/", &["/a"])]);
        assert_eq!(places(&["/"], &[]), [place("/", &["/*"])]);
        let only = ["/home/me/a/x", "/home/meow/y", "*.php"];
        assert_eq!(places(&["/home/me/a"], &only), [place("/home/me", &["*.php", "/a/x"])]);
        assert_eq!(places(&["/home/me/a"], &["/etc/passwd"]), []);
    }
}
