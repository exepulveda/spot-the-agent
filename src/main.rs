use std::error::Error;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use spot_the_agent::agent::{Brain, BrainError};
use spot_the_agent::client::{self, ClientError, Ticket};
use spot_the_agent::engine::{Echo, Engine, Event};
use spot_the_agent::guide::{how_to_host, how_to_play};
use spot_the_agent::server;
use spot_the_agent::settings::{DEFAULT_FACTS_YAML, DEFAULT_YAML, Settings, SettingsError};
use spot_the_agent::transcript;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;

/// A chat game: find the agent hiding among the humans.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start a game on this computer. The agent plays on your Claude subscription.
    Host(HostArgs),
    /// Join a game. The host does this too, in a second terminal.
    Join(JoinArgs),
    /// Write settings.yaml and facts.yaml to a folder, ready to edit.
    Init {
        #[arg(default_value = ".")]
        directory: PathBuf,
    },
}

#[derive(Debug, Args)]
struct HostArgs {
    /// Settings file. Only needs the values that differ from the defaults.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Agents in each part, instead of players.agents in the settings.
    #[arg(long)]
    agents: Option<usize>,
}

#[derive(Debug, Args)]
struct JoinArgs {
    /// Address the host's terminal shows, such as 192.168.1.20:7878.
    address: String,
    /// Lobby code the host's terminal shows.
    code: String,
    /// Your name: one word. It stays hidden until each part ends.
    #[arg(long)]
    name: String,
    /// Your private seat code, to return to a game you were in.
    #[arg(long)]
    seat: Option<String>,
    /// Settings file, for the client section only.
    #[arg(long)]
    config: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
enum AppError {
    #[error(transparent)]
    Settings(#[from] SettingsError),
    #[error("the agent is not ready")]
    Brain(#[from] BrainError),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("cannot listen on {address}")]
    Listen { address: String, source: io::Error },
    #[error("cannot write {path}")]
    Write { path: PathBuf, source: io::Error },
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("Error: {problem}");
            let mut cause = problem.source();
            while let Some(problem) = cause {
                eprintln!("  because: {problem}");
                cause = problem.source();
            }
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), AppError> {
    match parse_arguments(&Settings::load(None)?).command {
        Command::Host(args) => host(args).await,
        Command::Join(args) => join(args).await,
        Command::Init { directory } => init(&directory),
    }
}

/// Parses the command line, with the instructions added to the help texts.
fn parse_arguments(defaults: &Settings) -> Cli {
    let (play, host) = (how_to_play(defaults), how_to_host(defaults));
    let mut command = Cli::command()
        .after_help(format!(
            "{play}\n\n{host}\n\nThe numbers are the defaults, the host can change them."
        ))
        .mut_subcommand("join", |join| join.after_help(play))
        .mut_subcommand("host", |sub| sub.after_help(host));
    let matches = command.get_matches_mut();
    Cli::from_arg_matches(&matches).unwrap_or_else(|problem| problem.format(&mut command).exit())
}

async fn host(args: HostArgs) -> Result<(), AppError> {
    let mut settings = Settings::load(args.config.as_deref())?;
    if let Some(agents) = args.agents {
        settings.players.agents = agents;
        settings.validate()?;
    }
    let settings = Arc::new(settings);
    let facts = settings.agent.load_facts()?;

    let address = (settings.network.bind, settings.network.port);
    let listener = TcpListener::bind(address)
        .await
        .map_err(|source| AppError::Listen {
            address: format!("{}:{}", address.0, address.1),
            source,
        })?;

    println!("Checking that the agent can play...");
    let brain = Brain::prepare(&settings.agent).await?;
    let (engine, events) = Engine::new(Arc::clone(&settings), brain, facts, Echo::Terminal);
    let bind = settings.network.bind;
    let shown_ip = Some(bind)
        .filter(|ip| ip.is_unspecified())
        .and_then(|_| lan_address())
        .unwrap_or_else(|| bind.to_string());
    println!(
        "Ready. Everyone joins from their own terminal, you too:\n\n  \
         spot-the-agent join {shown_ip}:{} {} --name YOURNAME\n\n\
         Press Enter here to start once everyone is in.",
        settings.network.port,
        engine.lobby_code()
    );

    let start = events.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(_)) = lines.next_line().await {
            if start.send(Event::Start).await.is_err() {
                break;
            }
        }
    });
    let record = server::serve(listener, engine, events, Arc::clone(&settings)).await;

    let directory = &settings.transcript.directory;
    let path = transcript::save(&record, directory).map_err(|source| AppError::Write {
        path: directory.clone(),
        source,
    })?;
    println!("Transcript saved to {}", path.display());
    if !record.agent_failures.is_empty() {
        println!(
            "The agent lost {} turns to technical problems, see the transcript.",
            record.agent_failures.len()
        );
    }
    // The task reading the keyboard can't be interrupted, so don't wait for it.
    std::process::exit(0);
}

async fn join(args: JoinArgs) -> Result<(), AppError> {
    let settings = Settings::load(args.config.as_deref())?;
    let ticket = Ticket {
        address: args.address,
        lobby_code: args.code,
        name: args.name,
        seat_code: args.seat,
    };
    Ok(client::play(ticket, &settings.client).await?)
}

fn init(directory: &Path) -> Result<(), AppError> {
    let settings = DEFAULT_YAML.replace("facts_file: null", "facts_file: facts.yaml");
    for (name, text) in [
        ("settings.yaml", settings.as_str()),
        ("facts.yaml", DEFAULT_FACTS_YAML),
    ] {
        let path = directory.join(name);
        // Never overwrites a file someone has edited.
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .map_err(|source| AppError::Write {
                path: path.clone(),
                source,
            })?;
        println!("Wrote {}", path.display());
    }
    Ok(())
}

/// This computer's address on the local network. Connecting a UDP socket sends
/// nothing; it only makes the system pick the outgoing address.
fn lan_address() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // An address reserved for documentation (RFC 5737).
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}
