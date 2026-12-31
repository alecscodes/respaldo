//! The command people run on their machines.

mod backup;
mod config;
mod database;
mod doctor;
mod ignore;
mod link;
mod restic;
mod schedule;
mod terms;

use anyhow::Result;
use clap::{Parser, Subcommand};
use respaldo_protocol::warn;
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
    /// Create the key of this machine and print its public half
    Keygen,
    /// Prepare an app on the server, once, before its first backup
    Init { app: String },
    /// Back up now. Fails if the backup fails, so `respaldo now site && ./deploy.sh` is safe
    Now {
        app: String,
        /// A name for this backup, such as "before deploy"
        #[arg(long)]
        label: Option<String>,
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
    let path = config::path(args.config)?;
    if let Command::Terms { accept } = args.command {
        return terms::show(&path, accept);
    }
    if let Command::DumpSqlite { path } = &args.command {
        return database::dump_sqlite(path, std::io::stdout().lock()).map(|()| ExitCode::SUCCESS);
    }
    terms::require(&path)?;
    if let Command::Keygen = args.command {
        println!("{}", config::keygen(&path)?);
        return Ok(ExitCode::SUCCESS);
    }
    let config = config::load(&path)?;
    match args.command {
        Command::Terms { .. } | Command::Keygen | Command::DumpSqlite { .. } => unreachable!("handled above"),
        Command::Init { app } => backup::init(&config, &app).await,
        Command::Now { app, label } => backup::now(&config, &app, label.as_deref(), args.json).await,
        Command::Status => backup::status(&config, args.json).await,
        Command::Tick => schedule::tick(&config, &path).await,
        Command::Doctor => doctor::run(&config, &path).await,
        Command::List { app } => backup::list(&config, &app, args.json).await,
        Command::Keep { app, backup } => backup::keep(&config, &app, backup).await,
        Command::Restore { app, backup, target, only, unverified } => {
            backup::restore(&config, &app, backup, &target, &only, unverified).await
        }
    }
}
