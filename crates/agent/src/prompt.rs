//! Questions on the terminal.

use anyhow::{Result, bail, ensure};
use ratatui::crossterm::{
    event::{self, Event, KeyCode, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use respaldo_protocol::harmless;
use std::io::{IsTerminal, Write, stderr, stdin};

/// True when somebody is there to answer.
pub fn is_possible() -> bool {
    stdin().is_terminal() && stderr().is_terminal()
}

/// Enter alone takes the answer in brackets.
pub fn ask(question: &str, usual: &str) -> Result<String> {
    let hint = if usual.is_empty() { String::new() } else { format!(" [{usual}]") };
    write!(stderr(), "{}: ", harmless(format!("{question}{hint}")))?;
    let mut answer = String::new();
    let read = with_usual_signals(|| stdin().read_line(&mut answer));
    ensure!(read? > 0, "stopped");
    let answer = answer.trim();
    Ok(if answer.is_empty() { usual } else { answer }.into())
}

/// Ctrl+C ends this program at a question, also after a backup has listened for it.
fn with_usual_signals<T>(work: impl FnOnce() -> T) -> T {
    // SAFETY: zeros are a valid `sigaction` that asks for the usual action, and all pointers are valid for the calls.
    let set = |signal, action: &libc::sigaction| unsafe {
        let mut before = std::mem::zeroed();
        libc::sigaction(signal, action, &mut before);
        before
    };
    let signals = [libc::SIGINT, libc::SIGTERM];
    let before = signals.map(|signal| set(signal, &unsafe { std::mem::zeroed() }));
    let result = work();
    signals.iter().zip(&before).for_each(|(signal, action)| _ = set(*signal, action));
    result
}

/// What is typed does not show.
pub fn secret(question: &str) -> Result<String> {
    write!(stderr(), "{}: ", harmless(question))?;
    enable_raw_mode()?;
    let answer = hidden();
    disable_raw_mode()?;
    writeln!(stderr())?;
    answer
}

fn hidden() -> Result<String> {
    let mut answer = String::new();
    loop {
        let Event::Key(key) = event::read()? else { continue };
        match key.code {
            KeyCode::Char('c') if key.modifiers == KeyModifiers::CONTROL => bail!("stopped"),
            KeyCode::Char(character) => answer.push(character),
            KeyCode::Backspace => _ = answer.pop(),
            KeyCode::Enter => return Ok(answer),
            _ => {}
        }
    }
}

pub fn yes(question: &str, usual: &str) -> Result<bool> {
    loop {
        match ask(&format!("{question} (yes or no)"), usual)?.to_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => {}
        }
    }
}

/// Goes on only after a clear yes. Scripts say it with `--yes`.
pub fn confirm(question: &str, already: bool) -> Result<()> {
    ensure!(already || is_possible(), "nothing was done. To confirm it in a script, add --yes");
    if !already && !yes(question, "no")? {
        bail!("nothing was done");
    }
    Ok(())
}
