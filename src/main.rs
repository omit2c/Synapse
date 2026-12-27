use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use synapse::registry::Registry;
use synapse::{auth, service};

#[derive(Parser)]
#[command(
    name = "synapse",
    version,
    about = "Local checkout registry and service"
)]
struct Cli {
    /// State directory. Defaults to the per-user location.
    #[arg(long, global = true, env = "SYNAPSE_STATE_DIR")]
    state_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the local service on 127.0.0.1.
    Serve {
        /// Port to listen on. 0 picks a free port.
        #[arg(long, default_value_t = 4777)]
        port: u16,
    },
    /// Register a checkout in a workspace.
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value = "default")]
        workspace: String,
    },
    /// Show whether the service runs and list registered checkouts.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Print a one-time login URL for the running service.
    Login,
    /// Replace the local credential and end all browser sessions.
    ResetCredential,
}

fn main() {
    if let Err(message) = run(Cli::parse()) {
        eprintln!("synapse: {message}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<(), String> {
    let state_dir = match cli.state_dir {
        Some(dir) => dir,
        None => default_state_dir()?,
    };
    match cli.command {
        Command::Serve { port } => service::run(&state_dir, port),
        Command::Init { path, workspace } => {
            let checkout = open(&state_dir)?
                .register(&path, &workspace)
                .map_err(|error| error.to_string())?;
            println!(
                "{} {} {}",
                checkout.id,
                checkout.workspace,
                checkout.root.display()
            );
            Ok(())
        }
        Command::Status { json } => status(&state_dir, json),
        Command::Login => {
            let port = service::running_port(&state_dir).ok_or("the service is not running")?;
            let code = open(&state_dir)?
                .issue_login_code()
                .map_err(|error| error.to_string())?;
            println!("http://127.0.0.1:{port}/login?code={code}");
            Ok(())
        }
        Command::ResetCredential => {
            let registry = open(&state_dir)?;
            auth::reset_credential(&registry).map_err(|error| error.to_string())?;
            println!("credential reset; browser sessions revoked");
            Ok(())
        }
    }
}

fn open(state_dir: &Path) -> Result<Registry, String> {
    Registry::open(state_dir).map_err(|error| error.to_string())
}

fn status(state_dir: &Path, json: bool) -> Result<(), String> {
    let port = service::running_port(state_dir);
    let checkouts = open(state_dir)?.list().map_err(|error| error.to_string())?;
    if json {
        let value = serde_json::json!({
            "running": port.is_some(),
            "port": port,
            "checkouts": checkouts,
        });
        println!("{value}");
        return Ok(());
    }
    match port {
        Some(port) => println!("running at http://127.0.0.1:{port}"),
        None => println!("stopped"),
    }
    for checkout in checkouts {
        println!(
            "{}\t{}\t{}",
            checkout.workspace,
            checkout.root.display(),
            checkout.id
        );
    }
    Ok(())
}

fn default_state_dir() -> Result<PathBuf, String> {
    let variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let home = || variable("HOME").ok_or_else(|| "HOME is not set; pass --state-dir".to_string());
    if cfg!(target_os = "macos") {
        Ok(home()?.join("Library/Application Support/Synapse"))
    } else if cfg!(windows) {
        variable("LOCALAPPDATA")
            .map(|dir| dir.join("Synapse"))
            .ok_or_else(|| "LOCALAPPDATA is not set; pass --state-dir".to_string())
    } else {
        match variable("XDG_STATE_HOME").filter(|dir| dir.is_absolute()) {
            Some(dir) => Ok(dir.join("synapse")),
            None => Ok(home()?.join(".local/state/synapse")),
        }
    }
}
