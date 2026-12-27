use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use synapse::graph::IndexStatus;
use synapse::registry::Registry;
use synapse::{auth, cli, mcp, service};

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
    /// Drop a checkout's index so the service builds it again. Notes stay.
    Rebuild {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Print a one-time login URL for the running service.
    Login,
    /// Replace the local credential and end all browser sessions.
    ResetCredential,
    /// Find facts whose name or path matches the text.
    Find {
        text: String,
        #[command(flatten)]
        shared: Shared,
    },
    /// Follow the edges forward from a fact.
    Explore {
        text: String,
        /// How many edges deep to follow, 1 to 12.
        #[arg(long)]
        depth: Option<u8>,
        #[command(flatten)]
        shared: Shared,
    },
    /// Follow the edges backward to a fact.
    Impact {
        text: String,
        /// How many edges deep to follow, 1 to 12.
        #[arg(long)]
        depth: Option<u8>,
        #[command(flatten)]
        shared: Shared,
    },
    /// Find the facts a task in words touches, with their neighbours.
    Context {
        text: String,
        #[command(flatten)]
        shared: Shared,
    },
    /// Print the source behind a handle from an earlier answer.
    Expand {
        handle: String,
        #[arg(long)]
        budget: Option<u64>,
        /// Print the answer body as the service sent it.
        #[arg(long)]
        json: bool,
    },
    /// Run the MCP stdio adapter. It forwards to the running service.
    Mcp,
}

#[derive(Args)]
struct Shared {
    /// Absolute path inside the checkout. Defaults to the current directory.
    #[arg(long)]
    path: Option<PathBuf>,
    /// Workspace to use when the path is registered in several.
    #[arg(long)]
    workspace: Option<String>,
    /// Token budget, 1 to 20000.
    #[arg(long)]
    budget: Option<u64>,
    /// The snapshot the answer must come from. A prefix of at least 16 characters.
    #[arg(long)]
    snapshot: Option<String>,
    /// Print the answer body as the service sent it.
    #[arg(long)]
    json: bool,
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
        Command::Rebuild { path, workspace } => {
            let registry = open(&state_dir)?;
            let checkout = registry
                .resolve(&path, workspace.as_deref())
                .map_err(|error| error.to_string())?;
            registry
                .request_rebuild(&checkout.id)
                .map_err(|error| error.to_string())?;
            println!("rebuild requested for {}", checkout.root.display());
            Ok(())
        }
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
        Command::Find { text, shared } => {
            let params = shared_params(&shared, vec![("q", text)])?;
            ask(&state_dir, "/api/find", &params, shared.json)
        }
        Command::Explore {
            text,
            depth,
            shared,
        } => {
            let params = shared_params(&shared, with_depth(vec![("q", text)], depth))?;
            ask(&state_dir, "/api/explore", &params, shared.json)
        }
        Command::Impact {
            text,
            depth,
            shared,
        } => {
            let params = shared_params(&shared, with_depth(vec![("q", text)], depth))?;
            ask(&state_dir, "/api/impact", &params, shared.json)
        }
        Command::Context { text, shared } => {
            let params = shared_params(&shared, vec![("q", text)])?;
            ask(&state_dir, "/api/context", &params, shared.json)
        }
        Command::Expand {
            handle,
            budget,
            json,
        } => {
            let mut params = vec![("handle", handle)];
            if let Some(budget) = budget {
                params.push(("budget", budget.to_string()));
            }
            ask(&state_dir, "/api/expand", &params, json)
        }
        Command::Mcp => mcp::run(&state_dir),
    }
}

fn with_depth(
    mut params: Vec<(&'static str, String)>,
    depth: Option<u8>,
) -> Vec<(&'static str, String)> {
    if let Some(depth) = depth {
        params.push(("depth", depth.to_string()));
    }
    params
}

/// The query parameters the flags name, after the subject. The path is absolute, so the service
/// does not depend on the directory it is asked from.
fn shared_params(
    shared: &Shared,
    mut params: Vec<(&'static str, String)>,
) -> Result<Vec<(&'static str, String)>, String> {
    let path = match &shared.path {
        Some(path) => std::env::current_dir()
            .map_err(|error| error.to_string())?
            .join(path),
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    };
    params.push(("path", path.to_string_lossy().into_owned()));
    if let Some(workspace) = &shared.workspace {
        params.push(("workspace", workspace.clone()));
    }
    if let Some(budget) = shared.budget {
        params.push(("budget", budget.to_string()));
    }
    if let Some(snapshot) = &shared.snapshot {
        params.push(("snapshot", snapshot.clone()));
    }
    Ok(params)
}

/// Asks the service and prints the answer, or fails with the reason it gave.
fn ask(state_dir: &Path, route: &str, params: &[(&str, String)], json: bool) -> Result<(), String> {
    let (status, body) = cli::get(state_dir, route, params)?;
    if status != 200 {
        return Err(cli::answer_error(status, &body));
    }
    if json {
        println!("{body}");
    } else {
        print!("{}", cli::render(&body));
    }
    Ok(())
}

fn open(state_dir: &Path) -> Result<Registry, String> {
    Registry::open(state_dir).map_err(|error| error.to_string())
}

fn status(state_dir: &Path, json: bool) -> Result<(), String> {
    let port = service::running_port(state_dir);
    let registry = open(state_dir)?;
    let checkouts = registry.list().map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    for checkout in checkouts {
        let index = registry
            .index_status(&checkout.id)
            .map_err(|error| error.to_string())?;
        rows.push((checkout, index));
    }
    if json {
        let checkouts: Vec<serde_json::Value> = rows
            .iter()
            .map(|(checkout, index)| {
                let mut row = serde_json::json!(checkout);
                row["index"] = serde_json::json!(index);
                row
            })
            .collect();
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
    for (checkout, index) in rows {
        println!(
            "{}\t{}\t{}",
            checkout.workspace,
            checkout.root.display(),
            checkout.id
        );
        println!("  {}", index_summary(index.as_ref()));
        if let Some(index) = index {
            if let Some(error) = &index.error {
                println!("  error: {error}");
            }
            for file in &index.errors {
                println!("  {}: {}", file.path, file.error);
            }
        }
    }
    Ok(())
}

fn index_summary(index: Option<&IndexStatus>) -> String {
    match index {
        None => "not indexed yet".to_string(),
        Some(index) if index.state == "indexing" => {
            format!("indexing {} of {} files", index.done, index.total)
        }
        Some(index) => format!(
            "{}, {} files, {} stale, {} failed",
            index.state, index.files, index.stale, index.failed
        ),
    }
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
