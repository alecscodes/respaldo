//! The command people run on their machines.

mod backup;
mod config;
mod database;
mod doctor;
mod ignore;
mod join;
mod link;
mod restic;
mod schedule;
mod terms;

use anyhow::Result;
use clap::{Parser, Subcommand};
use respaldo_protocol::{Clock, warn};
use std::{path::PathBuf, process::ExitCode};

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
    #[command(subcommand)]
    command: Command,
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
        /// A token from the panel, for machines that set themselves up
        #[arg(long, env = "RESPALDO_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Also if this machine is already linked. It gets a new key
        #[arg(long)]
        again: bool,
    },
    /// Add an app to the server, once, before its first backup
    Init { app: String },
    /// Back up now. Fails if the backup fails, so `respaldo now site && ./deploy.sh` is safe
    Now {
        app: String,
        /// A name for this backup, such as "before deploy"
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
    Doctor,
    /// Show the backups of an app
    List { app: String },
    /// Never delete this backup automatically. Only the owner of the server can undo it
    Keep {
        app: String,
        /// Number from `respaldo list`
        backup: u64,
    },
    /// Copy a backup into a folder. It never writes over the original files by itself
    Restore {
        app: String,
        /// Number from `respaldo list`. Without it, the latest backup
        backup: Option<u64>,
        /// Folder to restore into. It has to be new or empty
        #[arg(long)]
        target: PathBuf,
        /// Restore only these paths
        #[arg(long)]
        only: Vec<String>,
        /// Restore even if it cannot be proven which machine made the backup
        #[arg(long)]
        unverified: bool,
    },
    /// Print an SQLite database. Restic runs this during a backup
    #[command(name = database::DUMP_SQLITE, hide = true)]
    DumpSqlite { path: PathBuf },
}

/// Exit codes are part of the interface: 0 done, 1 failed, 3 done but some files could not be read.
#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    let args = Args::parse();
    match run(args).await {
        Ok(code) => code,
        Err(e) => {
            warn(format!("respaldo: {e:#}"));
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<ExitCode> {
    let path = config::find(args.config)?;
    if let Command::Terms { accept } = args.command {
        return terms::show(&path, accept);
    }
    if let Command::DumpSqlite { path } = &args.command {
        return database::dump_sqlite(path, std::io::stdout().lock()).map(|()| ExitCode::SUCCESS);
    }
    terms::require(&path)?;
    if let Command::Link { server, token, again } = args.command {
        return join::link(&path, &server, token, again).await;
    }
    let config = config::load(&path)?;
    match args.command {
        Command::Terms { .. } | Command::Link { .. } | Command::DumpSqlite { .. } => unreachable!("handled above"),
        Command::Init { app } => backup::init(&config, &app).await,
        Command::Now { app, label } => backup::now(&config, &app, label.as_deref(), args.json).await,
        Command::Status => backup::status(&config, args.json).await,
        Command::Schedule { app, at } => backup::schedule(&config, &app, &at).await,
        Command::Tick => schedule::tick(config).await,
        Command::Doctor => doctor::run(&config).await,
        Command::List { app } => backup::list(&config, &app, args.json).await,
        Command::Keep { app, backup } => backup::keep(&config, &app, backup).await,
        Command::Restore { app, backup, target, only, unverified } => {
            backup::restore(&config, &app, backup, &target, &only, unverified).await
        }
    }
}
