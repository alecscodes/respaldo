//! Nobody uses Respaldo without accepting the license and the disclaimer first.

use crate::config::private_dir;
use anyhow::{Context, Result, bail};
use respaldo_protocol::{TERMS, now_ms, sha256_hex};
use std::{
    fs,
    io::{IsTerminal, Write, stderr, stdin},
    path::{Path, PathBuf},
    process::ExitCode,
};

const SUMMARY: &str =
    "Respaldo is free to use and not for sale. It comes without any warranty, and you use it at your own risk.";

fn record(config: &Path) -> PathBuf {
    config.with_file_name("terms-accepted")
}

pub fn show(config: &Path, accept: bool) -> Result<ExitCode> {
    if accept {
        save(config)?;
        println!("Accepted.");
    } else {
        println!("{TERMS}");
    }
    Ok(ExitCode::SUCCESS)
}

/// Asks once per machine. New terms in an update never stop a nightly backup.
pub fn require(config: &Path) -> Result<()> {
    if record(config).is_file() {
        return Ok(());
    }
    if !stdin().is_terminal() {
        bail!(
            "{SUMMARY}\nRead the terms with `respaldo terms` and check the code. If you accept them, run: respaldo terms --accept"
        );
    }
    eprint!(
        "{SUMMARY}\nRead the terms with `respaldo terms`.\n\nIf you have read them, have checked the code and accept them, type \"I agree\": "
    );
    stderr().flush()?;
    let mut answer = String::new();
    stdin().read_line(&mut answer)?;
    if !agrees(&answer) {
        bail!("not accepted, so nothing was done");
    }
    save(config)
}

fn agrees(answer: &str) -> bool {
    answer.trim().trim_matches('"').eq_ignore_ascii_case("i agree")
}

/// Keeps what was accepted and when.
fn save(config: &Path) -> Result<()> {
    let path = record(config);
    private_dir(path.parent().context("bad configuration path")?)?;
    let text = format!(
        "version = \"{}\"\nterms_sha256 = \"{}\"\naccepted_at_ms = {}\n",
        env!("CARGO_PKG_VERSION"),
        sha256_hex(TERMS.as_bytes()),
        now_ms()
    );
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::agrees;

    #[test]
    fn only_a_clear_yes_counts() {
        assert!(agrees("I agree\n") && agrees("\"i agree\"\n"));
        for no in ["", "\n", "y", "yes", "I do not agree", "agree"] {
            assert!(!agrees(no), "{no}");
        }
    }
}
