//! The command people run on their machines.

mod add;
mod backup;
mod browse;
mod config;
mod cron;
mod database;
mod detect;
mod doctor;
mod ignore;
mod join;
mod link;
mod menu;
mod prompt;
mod restic;
mod restore;
mod schedule;
mod terms;
mod uninstall;
mod update;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand};
use respaldo_protocol::{Clock, say, warn};
use std::{io::Write, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    name = "respaldo",
    version,
    about,
    after_help = "Free to use, not for sale. Provided as is, without warranty: you use it at your own risk."
)]
struct Args {
    /// Configuration file [default: ~/.config/respaldo/config.toml]
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Print JSON instead of text
    #[arg(long, global = true)]
    json: bool,
    /// Without one, and on a terminal: the menu
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Show the license and the disclaimer
    Terms {
        /// Confirm that you have read them, have checked the code, and accept them
        #[arg(long)]
        accept: bool,
    },
    /// Give this machine to your account on a server. Shows a code that you type in the panel
    Link {
        /// Address of the server, such as https://backup.example.com
        server: String,
        /// A token from the panel, for machines that set themselves up. Other users of a machine can see this option
        /// while the command runs, but not the variable
        #[arg(long, env = "RESPALDO_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Also if this machine is already linked. It gets a new key
        #[arg(long)]
        again: bool,
    },
    /// Say what to back up. Without options it looks around on this machine and asks
    Add {
        /// A short name for it: a-z, 0-9 and dashes
        app: Option<String>,
        #[command(flatten)]
        options: add::Options,
    },
    /// Change an app that was added with `respaldo add`
    Edit {
        app: String,
        #[command(flatten)]
        options: add::Options,
    },
    /// Stop backing up an app on this machine. Its backups stay on the server
    Remove {
        app: String,
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
    /// Add an app that is in config.toml to the server, once, before its first backup
    Init { app: String },
    /// Back up now. Fails if the backup fails, so `respaldo now site && ./deploy.sh` is safe
    Now {
        app: String,
        /// A name for this backup, such as "before deploy"
        #[arg(long)]
        label: Option<String>,
    },
    /// Save files or folders once, without adding an app. Nothing deletes them automatically
    Upload {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// A name for it. By default that of the first path
        #[arg(long)]
        label: Option<String>,
    },
    /// Say when an app is backed up by itself, such as `respaldo schedule site 03:00 15:00`. Without times: never
    Schedule {
        app: String,
        #[arg(value_parser = |text: &str| Clock::try_from(text.to_string()))]
        at: Vec<Clock>,
    },
    /// Show the last and the next backup of every app. Fails if one of them needs attention
    Status,
    /// Make the backups that are due. Cron runs this every 5 minutes
    Tick,
    /// Check everything that a backup needs, and say how to repair it
    Doctor {
        /// Only what this app needs
        app: Option<String>,
    },
    /// Show the backups of an app
    List { app: String },
    /// Never delete this backup automatically. Only the owner of the server can undo it
    Keep {
        app: String,
        /// Number from `respaldo list`
        backup: u64,
    },
    /// Show what is in a backup
    Files {
        app: String,
        /// Number from `respaldo list`. Without it, the latest backup
        backup: Option<u64>,
        /// A folder in it
        path: Option<PathBuf>,
        /// Even if it cannot be proven which machine made the backup, such as an upload in the browser
        #[arg(long)]
        unverified: bool,
    },
    /// Search a file by its name in all backups
    Find {
        app: String,
        /// A part of the name, or a pattern such as `*.php`
        name: String,
    },
    /// Show what changed from one backup to another
    Diff { app: String, old: u64, new: u64 },
    /// Get files and databases back. Without --target and --in-place it asks
    Restore {
        app: String,
        /// Number from `respaldo list`. Without it, the latest backup
        backup: Option<u64>,
        #[command(flatten)]
        options: restore::Options,
    },
    /// Replace this program with the newest version. Cron does it by itself, once a day
    Update,
    /// Remove this program from the machine. The backups stay on the server
    Uninstall {
        /// Also the configuration, with the passwords that open the backups
        #[arg(long)]
        everything: bool,
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
    /// Check that this program works here. An update runs this before it trusts a new version
    #[command(hide = true)]
    SelfTest,
    /// Print an SQLite database. Restic runs this during a backup
    #[command(name = database::DUMP_SQLITE, hide = true)]
    DumpSqlite { path: PathBuf },
}

/// What a command has to show, for people and for scripts.
pub struct Output {
    pub text: String,
    pub json: serde_json::Value,
    pub code: u8,
}

impl Output {
    pub fn new(text: impl Into<String>, json: serde_json::Value) -> Self {
        Self { text: text.into(), json, code: 0 }
    }
}

/// Exit codes are part of the interface: 0 done, 1 failed, 3 done but some files could not be read.
#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    std::sync::LazyLock::force(&config::PROGRAM);
    let args = Args::parse();
    let json = args.json;
    match run(args).await {
        Ok(output) => {
            if json {
                let _ = writeln!(std::io::stdout(), "{}", output.json); // a script needs the names as they are
            } else if !output.text.is_empty() {
                say(output.text);
            }
            output.code.into()
        }
        Err(e) => {
            warn(format!("respaldo: {e:#}"));
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<Output> {
    let (path, json) = (config::find(args.config)?, args.json);
    let nothing = Output::new("", serde_json::Value::Null);
    let Some(command) = args.command else {
        if !menu::is_possible() {
            eprint!("{}", Args::command().render_help());
            return Ok(Output { code: 2, ..nothing });
        }
        terms::require(&path)?;
        return menu::run(&path).await.map(|()| nothing);
    };
    if !matches!(command, Command::Terms { .. } | Command::DumpSqlite { .. } | Command::Uninstall { .. }) {
        terms::require(&path)?;
    }
    let config = || config::load(&path);
    match command {
        Command::Terms { accept } => terms::show(&path, accept),
        Command::DumpSqlite { path } => database::dump_sqlite(&path, std::io::stdout().lock()).map(|()| nothing),
        Command::Uninstall { everything, yes } => uninstall::run(&path, everything, yes),
        Command::Link { server, token, again } => join::link(&path, &server, token, again, json).await,
        Command::Add { app, options } => add::add(&path, app, &options, json).await,
        Command::Edit { app, options } => add::edit(&path, &app, &options, json).await,
        Command::Remove { app, yes } => add::remove(&config()?, &app, yes),
        Command::Init { app } => {
            backup::init(&config()?, &app).await?;
            let text = format!("{app} is ready. Run: respaldo now {app}");
            Ok(Output::new(text, serde_json::json!({"app": app, "ready": true})))
        }
        Command::Now { app, label } => backup::now(&config()?, &app, label.as_deref()).await,
        Command::Upload { paths, label } => backup::upload(&config()?, &paths, label.as_deref()).await,
        Command::Status => backup::status(&config()?).await,
        Command::Schedule { app, at } => {
            let config = config()?;
            let output = backup::schedule(&config, &app, &at).await?;
            if let Err(e) = schedule::check_cron(&config) {
                warn(format!("respaldo: but cron has to start it, and {e:#}"));
            }
            Ok(output)
        }
        Command::Tick => schedule::tick(config()?).await.map(|()| nothing),
        Command::Doctor { app } => doctor::run(&config()?, app.as_deref(), json).await,
        Command::List { app } => backup::list(&config()?, &app).await,
        Command::Keep { app, backup } => backup::keep(&config()?, &app, backup).await,
        Command::Files { app, backup, path, unverified } => {
            browse::files(&config()?, &app, backup, path.as_deref(), unverified).await
        }
        Command::Find { app, name } => browse::find(&config()?, &app, &name).await,
        Command::Diff { app, old, new } => browse::diff(&config()?, &app, old, new).await,
        Command::Restore { app, backup, options } => {
            if options.target.is_none() && !options.in_place {
                anyhow::ensure!(menu::is_possible(), "say where to: --target with a new folder, or --in-place");
                return menu::restore(&path, &app, backup).await.map(|code| Output { code, ..nothing });
            }
            restore::run(&config()?, &app, backup, &options).await
        }
        Command::Update => update::run(&config()?).await,
        Command::SelfTest => doctor::try_restic(&config()?).await.map(|()| nothing),
    }
}
