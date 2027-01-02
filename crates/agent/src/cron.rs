//! What starts `respaldo tick` every 5 minutes: the crontab of the user, or else a timer of systemd, and launchd on
//! macOS. None of them needs root.

use crate::{
    config::{PROGRAM, home, private_dir, write},
    database::find,
};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// For a shell.
pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The part of the line that nobody else would have in their crontab.
fn command(config: &Path) -> String {
    let [program, config] = [&PROGRAM, config].map(|path| quoted(&path.to_string_lossy()));
    format!("{program} --config {config} tick").replace('%', r"\%") // in a crontab a percent sign ends the command
}

/// The line for `crontab -e`. Cron itself only knows the programs in `/usr/bin` and `/bin`, and the dump program
/// of a database may be somewhere else.
pub fn line(config: &Path, state: &Path) -> String {
    let [programs, problem] =
        [programs(), state.join("cron.log").to_string_lossy().into()].map(|text| quoted(&text).replace('%', r"\%"));
    format!("*/5 * * * * PATH={programs} {} >/dev/null 2>{problem}", command(config))
}

/// What to do when nothing starts the backups.
pub fn advice(config: &Path, state: &Path) -> String {
    let how = if cfg!(target_os = "macos") || find("crontab").is_err() {
        "Run `respaldo edit` for one of your apps, which can use the timer of this system. Or add this line where your \
         hosting has its cron jobs"
    } else {
        "Run `crontab -e` and add this line"
    };
    format!("{how}:\n{}", line(config, state))
}

fn programs() -> String {
    std::env::var("PATH").unwrap_or_default()
}

/// Nothing when the line is already there.
fn added(crontab: &str, line: &str, command: &str) -> Option<String> {
    let there = crontab.lines().any(|line| is_ours(line, command));
    let end = if crontab.is_empty() || crontab.ends_with('\n') { "" } else { "\n" };
    (!there).then(|| format!("{crontab}{end}{line}\n"))
}

fn removed(crontab: &str, command: &str) -> String {
    crontab.split_inclusive('\n').filter(|line| !is_ours(line, command)).collect()
}

fn is_ours(line: &str, command: &str) -> bool {
    !line.trim_start().starts_with('#') && line.contains(command)
}

fn read_crontab() -> Result<String> {
    let output = Command::new("crontab").arg("-l").env("LC_ALL", "C").output()?;
    let problem = String::from_utf8_lossy(&output.stderr);
    // Any other problem must not look like an empty crontab, because it would be written back.
    let empty = problem.to_lowercase().contains("no crontab");
    ensure!(output.status.success() || empty, "cannot read the crontab: {}", problem.trim());
    String::from_utf8(output.stdout).context("the crontab has characters that are not UTF-8")
}

fn write_crontab(text: &str) -> Result<()> {
    let mut child = Command::new("crontab").arg("-").stdin(Stdio::piped()).spawn()?;
    child.stdin.take().context("no input")?.write_all(text.as_bytes())?;
    ensure!(child.wait()?.success() && read_crontab()? == text, "the crontab was not changed");
    Ok(())
}

/// Starts the backups from now on. Doing it again changes nothing.
pub fn install(config: &Path, state: &Path) -> Result<()> {
    if cfg!(target_os = "macos") {
        let (file, domain) = launch_agent()?;
        let _ = run("launchctl", &["bootout", &format!("{domain}/{NAME}")]); // an earlier one
        private_dir(file.parent().context("a file needs a folder")?)?;
        write(&file, launch_agent_text(config, state).as_bytes(), 0o600)?;
        return run("launchctl", &["bootstrap", &domain, &file.to_string_lossy()])
            .context("this only works while you are signed in on the screen of this Mac, and not over SSH");
    }
    if find("crontab").is_ok() {
        let added = added(&read_crontab()?, &line(config, state), &command(config));
        return added.map_or(Ok(()), |text| write_crontab(&text));
    }
    let [service, timer] = systemd_units()?;
    private_dir(service.parent().context("a file needs a folder")?)?;
    write(&service, service_text(config).as_bytes(), 0o600)?;
    write(&timer, TIMER.as_bytes(), 0o600)?;
    run("systemctl", &["--user", "daemon-reload"])?;
    run("systemctl", &["--user", "enable", "--now", "respaldo.timer"])?;
    run("loginctl", &["enable-linger"]).context("the backups only start while you are signed in")
}

/// Leaves everything alone that `install` did not make.
pub fn uninstall(config: &Path) -> Result<()> {
    if cfg!(target_os = "macos") {
        let (file, domain) = launch_agent()?;
        if file.exists() {
            let _ = run("launchctl", &["bootout", &format!("{domain}/{NAME}")]);
            fs::remove_file(file)?;
        }
        return Ok(());
    }
    let units = systemd_units()?;
    if units[1].exists() {
        run("systemctl", &["--user", "disable", "--now", "respaldo.timer"])?;
        units.iter().try_for_each(fs::remove_file)?;
    }
    // Last, because some hosting forbids it.
    if find("crontab").is_ok() {
        let crontab = read_crontab()?;
        let left = removed(&crontab, &command(config));
        if left != crontab {
            write_crontab(&left)?;
        }
    }
    Ok(())
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    let output = Command::new(program).args(args).output().with_context(|| format!("cannot run {program}"))?;
    let problem = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{program} {}: {}", args.join(" "), problem.trim());
    Ok(())
}

fn systemd_units() -> Result<[PathBuf; 2]> {
    let folder = home()?.join(".config/systemd/user");
    Ok(["respaldo.service", "respaldo.timer"].map(|file| folder.join(file)))
}

const TIMER: &str = "[Unit]
Description=Starts the backups of Respaldo that are due

[Timer]
OnCalendar=*:0/5
Persistent=true

[Install]
WantedBy=timers.target
";

fn service_text(config: &Path) -> String {
    let quoted = |text: &str| format!("\"{}\"", text.replace('\\', r"\\").replace('"', "\\\"").replace('%', "%%"));
    let [program, config] = [&PROGRAM, config].map(|path| quoted(&path.to_string_lossy()).replace('$', "$$"));
    let programs = quoted(&format!("PATH={}", programs()));
    format!(
        "[Unit]\nDescription=Backups of Respaldo\n\n[Service]\nType=oneshot\nEnvironment={programs}\n\
         ExecStart={program} --config {config} tick\nStandardOutput=null\n"
    )
}

const NAME: &str = "respaldo";

/// The file, and the part of launchd that belongs to this user.
fn launch_agent() -> Result<(PathBuf, String)> {
    let domain = format!("gui/{}", unsafe { libc::getuid() });
    Ok((home()?.join(format!("Library/LaunchAgents/{NAME}.plist")), domain))
}

fn launch_agent_text(config: &Path, state: &Path) -> String {
    let string = |text: &str| {
        format!("<string>{}</string>", text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"))
    };
    let [program, config, problem] =
        [&PROGRAM, config, &state.join("cron.log")].map(|path| string(&path.to_string_lossy()));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key><string>{NAME}</string>
	<key>ProgramArguments</key><array>{program}<string>--config</string>{config}<string>tick</string></array>
	<key>EnvironmentVariables</key><dict><key>PATH</key>{}</dict>
	<key>StartInterval</key><integer>300</integer>
	<key>RunAtLoad</key><true/>
	<key>StandardErrorPath</key>{problem}
</dict>
</plist>
"#,
        string(&programs())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "*/5 * * * * '/bin/respaldo' --config '/c' tick";
    const COMMAND: &str = "'/bin/respaldo' --config '/c' tick";

    #[test]
    fn the_line_is_added_once_and_nothing_else_changes() {
        let others = "MAILTO=me\n\n# '/bin/respaldo' --config '/c' tick\n0 1 * * *  x  \n5 5 * * * '/bin/respaldo' --config '/other' tick\n";
        for (before, after) in [
            ("", format!("{LINE}\n")),
            (others, format!("{others}{LINE}\n")),
            ("0 1 * * * no line break", format!("0 1 * * * no line break\n{LINE}\n")),
        ] {
            let with = added(before, LINE, COMMAND).unwrap();
            assert_eq!(with, after);
            assert_eq!(added(&with, LINE, COMMAND), None, "only once");
            assert_eq!(removed(&with, COMMAND).trim_end(), before.trim_end(), "and it can be taken out again");
        }
        assert_eq!(removed(others, COMMAND), others);
    }

    #[test]
    fn a_path_with_special_characters_stays_one_argument() {
        let config = Path::new("/a b/100%/$x/\"q\"/it's");
        assert!(command(config).ends_with(r#" --config '/a b/100\%/$x/"q"/it'\''s' tick"#));
        assert!(service_text(config).contains(r#" --config "/a b/100%%/$$x/\"q\"/it's" tick"#));
        assert!(launch_agent_text(Path::new("/a&b<c"), config).contains("<string>/a&amp;b&lt;c</string>"));
    }
}
