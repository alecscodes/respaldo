//! The menu: `respaldo` alone on a terminal. It only shows and asks. Everything that changes something is done by
//! the same program with the arguments that a person would type, in the normal screen, so there is one way to do it.

use crate::{
    backup::{Health, health, history, local_time, pick_verified},
    browse::{DATABASES, Node, look, printable},
    config::{self, Config, PROGRAM},
    link::Link,
    prompt,
    restic::Stop,
    restore::free_folder,
    schedule::now,
};
use anyhow::{Result, bail};
use ratatui::{
    DefaultTerminal, Terminal,
    backend::CrosstermBackend,
    crossterm::{
        event::{self, Event, KeyCode, KeyModifiers},
        execute,
        terminal::{Clear, ClearType, EnterAlternateScreen, enable_raw_mode},
    },
    style::{Color, Style, Stylize},
    text::{Line, Span, Text},
};
use respaldo_protocol::{say, size};
use std::{
    collections::BTreeSet,
    fmt,
    io::{IsTerminal, stdin, stdout},
    path::{Path, PathBuf},
    pin::pin,
    time::Duration,
};
use tokio::{process::Command, time::sleep};

// With `NO_COLOR` crossterm leaves them out.
const ORANGE: Color = Color::Indexed(202);
const LILAC: Color = Color::Indexed(183);
const YELLOW: Color = Color::Indexed(221);

/// Ctrl+C, `q`, or the system asks this program to end.
#[derive(Debug)]
struct Quit;

impl fmt::Display for Quit {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "nothing was done")
    }
}

impl std::error::Error for Quit {}

pub fn is_possible() -> bool {
    stdin().is_terminal() && stdout().is_terminal()
}

pub async fn run(path: &Path) -> Result<()> {
    let result = Menu::open(path)?.apps().await;
    result.or_else(|e| if e.is::<Quit>() { Ok(()) } else { Err(e) })
}

/// `respaldo restore site` without saying where to. Returns the exit code of the restore.
pub async fn restore(path: &Path, app: &str, backup: Option<u64>) -> Result<u8> {
    let config = config::load(path)?;
    config.app(app)?;
    let mut menu = Menu::open(path)?;
    menu.restore(&config, app, backup).await?;
    Ok(menu.code)
}

struct Menu {
    terminal: DefaultTerminal,
    path: PathBuf,
    stop: Stop,
    /// Of the last command.
    code: u8,
}

/// Also after an error.
impl Drop for Menu {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

/// A list to choose from, and what each key does.
#[derive(Default)]
struct Screen<'a> {
    title: &'a str,
    header: &'a str,
    rows: Vec<String>,
    note: String,
    keys: &'a [(&'a str, &'a str)],
}

impl Screen<'_> {
    fn text(&self, selected: usize, width: usize, height: usize) -> Text<'static> {
        let mut foot: Vec<Line> = self.note.lines().flat_map(|line| wrapped(line, width)).map(Line::from).collect();
        if !foot.is_empty() {
            foot.push(Line::default());
        }
        for keys in self.keys.chunks(3) {
            let key = |(key, label): &(&str, &str)| {
                let space = " ".repeat(22usize.saturating_sub(key.len() + 1 + label.len()));
                [Span::styled(key.to_string(), Style::new().fg(LILAC).bold()), Span::raw(format!(" {label}{space}"))]
            };
            foot.push(keys.iter().flat_map(key).collect());
        }
        let title = [Span::styled("RESPALDO", Style::new().fg(ORANGE).bold()), Span::raw(format!("   {}", self.title))];
        let mut lines = vec![Line::from_iter(title), Line::default(), Line::raw(format!("  {}", self.header)).dim()];
        let room = height.saturating_sub(lines.len() + foot.len() + 1).max(1);
        let first = selected.saturating_sub(room - 1);
        for (n, row) in self.rows.iter().enumerate().skip(first).take(room) {
            let is_selected = n == selected;
            let line = Line::raw(format!("{} {row}", if is_selected { ">" } else { " " }));
            lines.push(if is_selected { line.style(Style::new().fg(YELLOW)) } else { line });
        }
        lines.push(Line::default());
        lines.extend(foot);
        lines.into()
    }
}

fn wrapped(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().expect("there is always one");
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            lines.push(word.into());
        } else {
            line.push_str(if line.is_empty() { "" } else { " " });
            line.push_str(word);
        }
    }
    lines
}

/// Such as "today, 03:00".
fn day(time: u64) -> String {
    let (text, day) = (local_time(time * 1000), |days: u64| local_time((now() - days * 24 * 3600) * 1000));
    let (date, clock) = text.split_at(10);
    let date = if day(0).starts_with(date) {
        "today"
    } else if day(1).starts_with(date) {
        "yesterday"
    } else {
        date
    };
    format!("{date},{clock}")
}

fn state(app: &Health) -> String {
    match app {
        Health { error: Some(_), .. } => "? no answer".into(),
        Health { failures: 1.., .. } => format!("x failed {} times", app.failures),
        Health { late: true, .. } => "! late".into(),
        Health { backup: None, .. } => "- no backups yet".into(),
        Health { warnings: true, .. } => "! some files could not be read".into(),
        _ => "+ done".into(),
    }
}

impl Menu {
    fn open(path: &Path) -> Result<Self> {
        Ok(Self { stop: Stop::listen()?, terminal: ratatui::try_init()?, path: path.into(), code: 0 })
    }

    /// Waits for a key. `Null` when only the size of the terminal changed.
    async fn key(&mut self) -> Result<KeyCode> {
        loop {
            if event::poll(Duration::ZERO)? {
                match event::read()? {
                    Event::Key(key) if key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL => {
                        bail!(Quit)
                    }
                    Event::Key(key) if key.is_press() => return Ok(key.code),
                    Event::Resize(..) => return Ok(KeyCode::Null),
                    _ => {}
                }
            }
            tokio::select! {
                () = self.stop.requested() => bail!(Quit),
                () = sleep(Duration::from_millis(30)) => {}
            }
        }
    }

    fn draw(&mut self, screen: &Screen, selected: usize) -> Result<()> {
        self.terminal.draw(|frame| {
            let area = frame.area();
            let text = screen.text(selected, area.width.into(), area.height.into());
            frame.render_widget(text, area);
        })?;
        Ok(())
    }

    /// Returns the first key that does not move the selection.
    async fn choose(&mut self, screen: &Screen<'_>, selected: &mut usize) -> Result<KeyCode> {
        let last = screen.rows.len().saturating_sub(1);
        loop {
            *selected = (*selected).min(last);
            self.draw(screen, *selected)?;
            match self.key().await? {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected += 1,
                KeyCode::PageUp => *selected = selected.saturating_sub(10),
                KeyCode::PageDown => *selected += 10,
                KeyCode::Home => *selected = 0,
                KeyCode::End => *selected = last,
                KeyCode::Null => {}
                KeyCode::Char('q') => bail!(Quit),
                key => return Ok(key),
            }
        }
    }

    /// Nothing when the person goes back.
    async fn input(&mut self, title: &str, header: &str, text: &str) -> Result<Option<String>> {
        let mut text = text.to_string();
        loop {
            let keys = &[("enter", "go on"), ("esc", "back")];
            self.draw(&Screen { title, header, rows: vec![format!("{text}_")], keys, ..Screen::default() }, 0)?;
            match self.key().await? {
                KeyCode::Enter => return Ok(Some(text)),
                KeyCode::Esc => return Ok(None),
                KeyCode::Backspace => _ = text.pop(),
                KeyCode::Char(character) => text.push(character),
                _ => {}
            }
        }
    }

    async fn wait<T>(&mut self, title: &str, work: impl Future<Output = Result<T>>) -> Result<T> {
        self.draw(&Screen { title, header: "One moment...", ..Screen::default() }, 0)?;
        let mut work = pin!(work);
        let result = loop {
            tokio::select! {
                result = &mut work => break result,
                key = self.key() => if key? == KeyCode::Char('q') { bail!(Quit) },
            }
        };
        self.clear()?; // it may have written a warning over the menu
        result
    }

    /// Runs this program in the normal screen, where it can ask and show its progress.
    async fn run(&mut self, args: &[&str]) -> Result<()> {
        ratatui::restore();
        say(format!("\nrespaldo {}\n", args.join(" ")));
        let status = Command::new(&*PROGRAM).arg("--config").arg(&self.path).args(args).status().await?;
        self.code = status.code().and_then(|code| code.try_into().ok()).unwrap_or(1);
        let _ = prompt::ask("\nPress Enter to go back to the menu", "");
        self.stop = Stop::listen()?; // Ctrl+C was for the command
        enable_raw_mode()?;
        execute!(stdout(), EnterAlternateScreen)?;
        self.clear()
    }

    /// `Terminal::clear` would ask the terminal where its cursor is, and not every terminal answers.
    fn clear(&mut self) -> Result<()> {
        execute!(stdout(), Clear(ClearType::All))?;
        self.terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
        Ok(())
    }

    async fn apps(&mut self) -> Result<()> {
        let mut selected = 0;
        loop {
            let config = match config::load(&self.path) {
                Ok(config) => config,
                Err(e) => {
                    let keys = &[("l", "link this machine"), ("q", "quit")];
                    let screen = Screen { note: format!("{e:#}"), keys, ..Screen::default() };
                    if self.choose(&screen, &mut 0).await? == KeyCode::Char('l') {
                        self.link("https://", &[]).await?;
                    }
                    continue;
                }
            };
            let title = config.machine.split_once('.').map_or(config.machine.as_str(), |(_, name)| name);
            let apps = self.wait(title, health(&config)).await?;
            let row = |app: &Health| {
                let (last, space) = (app.time.map(day), app.bytes.map(size));
                let [last, space] = [last, space].map(Option::unwrap_or_default);
                format!("{:<18.18}  {last:<17}  {space:>8}  {}", app.app, state(app))
            };
            let error = apps.iter().find_map(|app| app.error.clone());
            let empty = || {
                if apps.is_empty() {
                    "Nothing is backed up yet. Press a to add something.".into()
                } else {
                    String::new()
                }
            };
            let screen = Screen {
                title,
                header: &format!("{:<18}  {:<17}  {:>8}  State", "App", "Last backup", "Size"),
                rows: apps.iter().map(row).collect(),
                note: error.unwrap_or_else(empty),
                keys: &[
                    ("b", "back up now"),
                    ("r", "restore"),
                    ("f", "files"),
                    ("a", "add an app"),
                    ("u", "upload once"),
                    ("s", "settings"),
                    ("q", "quit"),
                    ("enter", "history"),
                ],
            };
            loop {
                let key = self.choose(&screen, &mut selected).await?;
                let app = apps.get(selected).map(|app| app.app.as_str());
                match (key, app) {
                    (KeyCode::Char('a'), _) => self.run(&["add"]).await?,
                    (KeyCode::Char('u'), _) => {
                        let header = "A file or folder to save once, without adding an app";
                        if let Some(path) = self.input("", header, "").await? {
                            self.run(&["upload", "--", &path]).await?;
                        }
                    }
                    (KeyCode::Char('b'), Some(app)) => self.run(&["now", app]).await?,
                    (KeyCode::Char('r'), Some(app)) => self.go(&config, app, 'r').await?,
                    (KeyCode::Char('f'), Some(app)) => self.go(&config, app, 'f').await?,
                    (KeyCode::Enter, Some(app)) => self.go(&config, app, 'h').await?,
                    (KeyCode::Char('s'), app) => self.settings(&config, app).await?,
                    _ => continue,
                }
                break;
            }
        }
    }

    /// A problem with one app is shown, and the menu goes on.
    async fn go(&mut self, config: &Config, app: &str, key: char) -> Result<()> {
        let result = match key {
            'r' => self.restore(config, app, None).await,
            'f' => match self.backup(config, app, "Files of which backup?").await {
                Ok(Some(number)) => self.files(config, app, number, false).await.map(drop),
                other => other.map(drop),
            },
            _ => self.history(config, app).await,
        };
        match result {
            Err(e) if !e.is::<Quit>() => {
                let screen =
                    Screen { title: app, note: format!("{e:#}"), keys: &[("enter", "go on")], ..Screen::default() };
                self.choose(&screen, &mut 0).await.map(drop)
            }
            result => result,
        }
    }

    /// The newest first. Returns the number of the one that was chosen, and the key.
    async fn backups(
        &mut self,
        config: &Config,
        app: &str,
        header: &str,
        keys: &[(&str, &str)],
        selected: &mut usize,
    ) -> Result<(Option<u64>, KeyCode)> {
        let entries = self.wait(app, history(config, app)).await?;
        let row = |entry: &crate::backup::Entry| {
            let label = entry.label.as_deref().unwrap_or_default();
            format!("{:>5}  {:<17}  {}  {label}{}", entry.number, day(entry.time), entry.machine, entry.remarks())
        };
        let rows: Vec<String> = entries.iter().rev().map(row).collect();
        let note = if rows.is_empty() { "There are no backups yet.".into() } else { String::new() };
        let key = self.choose(&Screen { title: app, header, rows, note, keys }, selected).await?;
        Ok((entries.iter().rev().nth(*selected).map(|entry| entry.number), key))
    }

    async fn history(&mut self, config: &Config, app: &str) -> Result<()> {
        let keys = &[("r", "restore"), ("f", "files"), ("k", "keep"), ("esc", "back"), ("q", "quit")];
        let mut selected = 0;
        loop {
            let (number, key) = self.backups(config, app, "Backups", keys, &mut selected).await?;
            match (key, number) {
                (KeyCode::Esc | KeyCode::Left, _) => return Ok(()),
                (KeyCode::Char('r'), Some(number)) => _ = self.restore_one(config, app, number).await?,
                (KeyCode::Char('f') | KeyCode::Enter, Some(number)) => {
                    self.files(config, app, number, false).await?;
                }
                (KeyCode::Char('k'), Some(number)) => self.run(&["keep", app, &number.to_string()]).await?,
                _ => {}
            }
        }
    }

    /// Nothing when the person goes back.
    async fn backup(&mut self, config: &Config, app: &str, header: &str) -> Result<Option<u64>> {
        let keys = &[("enter", "choose"), ("esc", "back"), ("q", "quit")];
        loop {
            match self.backups(config, app, header, keys, &mut 0).await? {
                (_, KeyCode::Esc | KeyCode::Left) => return Ok(None),
                (Some(number), KeyCode::Enter) => return Ok(Some(number)),
                _ => {}
            }
        }
    }

    /// Walks through a backup. Returns the picked paths, or nothing when the person goes back.
    async fn files(
        &mut self,
        config: &Config,
        app: &str,
        number: u64,
        pick: bool,
    ) -> Result<Option<BTreeSet<PathBuf>>> {
        let (mut folders, mut picked) = (Vec::<PathBuf>::new(), BTreeSet::new());
        let link = Link::new(config)?;
        let picked_backup = self.wait(app, pick_verified(config, &link, app, Some(number))).await?;
        loop {
            let folder = folders.last().cloned();
            let nodes = self.wait(app, look(config, app, &picked_backup, folder.as_deref())).await?;
            // Short names, if all are in the same folder.
            let parent = nodes.first().and_then(|node| node.path.parent()).unwrap_or(Path::new(""));
            let same = nodes.iter().all(|node| node.path.parent() == Some(parent));
            let parent = if same { parent } else { Path::new("") };
            let header = format!("Backup {number}  {}", printable(parent));
            let keys: &[_] = match pick {
                true => &[("space", "pick"), ("enter", "open"), ("c", "continue"), ("esc", "back"), ("q", "quit")],
                false => &[("enter", "open"), ("esc", "back"), ("q", "quit")],
            };
            let mut selected = 0;
            loop {
                let row = |node: &Node| {
                    let (sign, space) = match node.is_folder() {
                        true => ("/", String::new()),
                        false => ("", size(node.size)),
                    };
                    let mark = if !pick {
                        ""
                    } else if picked.contains(&node.path) {
                        "[x] "
                    } else {
                        "[ ] "
                    };
                    format!(
                        "{space:>8}  {mark}{}{sign}",
                        printable(node.path.strip_prefix(parent).unwrap_or(&node.path))
                    )
                };
                let note = match (pick, picked.len()) {
                    (false, _) => String::new(),
                    (true, 0) => "Nothing is picked, so everything comes back.".into(),
                    (true, n) => format!("{n} picked"),
                };
                let rows = nodes.iter().map(row).collect();
                let key = self.choose(&Screen { title: app, header: &header, rows, note, keys }, &mut selected).await?;
                match (key, nodes.get(selected)) {
                    (KeyCode::Enter | KeyCode::Right, Some(node)) if node.is_folder() => {
                        folders.push(node.path.clone())
                    }
                    (KeyCode::Esc | KeyCode::Left, _) if folders.pop().is_none() => return Ok(None),
                    (KeyCode::Esc | KeyCode::Left, _) => {}
                    (KeyCode::Char('c'), _) if pick => return Ok(Some(picked)),
                    (KeyCode::Char(' '), Some(node)) if pick => {
                        if !picked.remove(&node.path) {
                            picked.insert(node.path.clone());
                        }
                        continue;
                    }
                    _ => continue,
                }
                break;
            }
        }
    }

    async fn restore(&mut self, config: &Config, app: &str, number: Option<u64>) -> Result<()> {
        loop {
            let chosen = match number {
                Some(number) => Some(number),
                None => self.backup(config, app, "Which backup do you want back?").await?,
            };
            let Some(chosen) = chosen else { return Ok(()) };
            if self.restore_one(config, app, chosen).await? || number.is_some() {
                return Ok(());
            }
        }
    }

    /// Returns false when the person goes back to the list.
    async fn restore_one(&mut self, config: &Config, app: &str, number: u64) -> Result<bool> {
        let Some(picked) = self.files(config, app, number, true).await? else { return Ok(false) };
        let folder = free_folder(app, number)?.display().to_string();
        let keys = &[("enter", "choose"), ("esc", "back"), ("q", "quit")];
        let rows = vec![
            format!("Into a new folder, such as {folder}"),
            "Where the files were. What would be overwritten is backed up first".into(),
        ];
        let (mut place, header) = (0, "Where to?");
        let screen = Screen { title: app, header, rows, keys, ..Screen::default() };
        let target = match self.choose(&screen, &mut place).await? {
            KeyCode::Enter if place == 1 => None,
            KeyCode::Enter => match self.input(app, "A new or empty folder", &folder).await? {
                None => return Ok(false),
                folder => folder,
            },
            _ => return Ok(false),
        };
        let what = if picked.is_empty() { "everything".into() } else { format!("{} picked", picked.len()) };
        let place = target.as_deref().unwrap_or("where the files were");
        let mut rows =
            vec![format!("Backup  {number} of {app}"), format!("What    {what}"), format!("Where   {place}")];
        rows.extend(picked.iter().map(|path| format!("        {}", printable(path))));
        let keys = &[("y", "restore"), ("esc", "back"), ("q", "quit")];
        let screen = Screen { title: app, header: "Is this right?", rows, keys, ..Screen::default() };
        let mut selected = 0;
        loop {
            match self.choose(&screen, &mut selected).await? {
                KeyCode::Char('y') => break,
                KeyCode::Esc | KeyCode::Left => return Ok(false),
                _ => {}
            }
        }
        let mut args = vec!["restore".into(), app.into(), number.to_string()];
        args.extend(target.map_or_else(|| vec!["--in-place".into()], |folder| vec!["--target".into(), folder]));
        for path in picked {
            // A database is a file at the top of a part of its own.
            let path = path.strip_prefix(DATABASES).map(|file| Path::new("/").join(file)).unwrap_or(path);
            args.extend(["--only".into(), path.display().to_string()]);
        }
        self.run(&args.iter().map(String::as_str).collect::<Vec<_>>()).await?;
        Ok(true)
    }

    async fn settings(&mut self, config: &Config, app: Option<&str>) -> Result<()> {
        let mut rows = vec!["Check everything", "Update this program", "Link this machine again"];
        rows.extend(
            app.map(|_| ["When it is backed up", "What is backed up", "Stop backing it up"]).into_iter().flatten(),
        );
        let screen = Screen {
            title: app.unwrap_or_default(),
            header: "Settings",
            rows: rows.iter().map(|row| row.to_string()).collect(),
            keys: &[("enter", "choose"), ("esc", "back"), ("q", "quit")],
            ..Screen::default()
        };
        let mut selected = 0;
        loop {
            match self.choose(&screen, &mut selected).await? {
                KeyCode::Enter => break,
                KeyCode::Esc | KeyCode::Left => return Ok(()),
                _ => {}
            }
        }
        match (selected, app) {
            (0, _) => self.run(&["doctor"]).await,
            (1, _) => self.run(&["update"]).await,
            (2, _) => self.link(&config.server, &["--again"]).await,
            (3, Some(app)) => {
                let at: Vec<String> = config.apps[app].at.iter().map(|at| String::from(*at)).collect();
                let header = "Times such as 03:00 15:00. Without any it is only backed up by hand";
                let Some(at) = self.input(app, header, &at.join(" ")).await? else { return Ok(()) };
                self.run(&[&["schedule", app][..], &at.split_whitespace().collect::<Vec<_>>()].concat()).await
            }
            (4, Some(app)) => self.run(&["edit", app]).await,
            (_, app) => self.run(&["remove", app.unwrap_or_default()]).await,
        }
    }

    async fn link(&mut self, server: &str, options: &[&str]) -> Result<()> {
        match self.input("", "Address of the server", server).await? {
            Some(server) => self.run(&[&["link", &server][..], options].concat()).await,
            None => Ok(()),
        }
    }
}
