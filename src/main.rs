use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use synapse::graph::IndexStatus;
use synapse::registry::Registry;
use synapse::{auth, cli, mcp, memory, service};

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
        /// Follow only the links that move data, such as reads, writes and projections.
        #[arg(long)]
        data: bool,
        #[command(flatten)]
        shared: Shared,
    },
    /// List every file that uses a fact, and with --depth what reaches it further back.
    Impact {
        text: String,
        /// How many edges deep to follow, 1 to 12. Defaults to 1, the direct users.
        #[arg(long)]
        depth: Option<u8>,
        /// Follow only the links that move data, such as reads, writes and projections.
        #[arg(long)]
        data: bool,
        #[command(flatten)]
        shared: Shared,
    },
    /// Show the shortest way from one fact to another over the links, and its weakest link.
    Route {
        from: String,
        to: String,
        /// Follow only the links that move data, such as reads, writes and projections.
        #[arg(long)]
        data: bool,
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
    /// Save where a task stands, so another client can resume it. Prints the task id.
    Save {
        /// The task to add to. Without it a new task starts and needs a title.
        #[arg(long)]
        task: Option<String>,
        /// One line of up to 200 characters. Replaces the title of --task.
        #[arg(long)]
        title: Option<String>,
        /// Work that is finished. Repeatable.
        #[arg(long)]
        done: Vec<String>,
        /// Work still to do. Repeatable.
        #[arg(long)]
        pending: Vec<String>,
        /// An open question. Repeatable.
        #[arg(long = "question")]
        questions: Vec<String>,
        /// A decision taken, with the reason. Repeatable.
        #[arg(long = "decision")]
        decisions: Vec<String>,
        /// A handle from an earlier answer, a fact key, or path:start-end. Repeatable.
        #[arg(long)]
        evidence: Vec<String>,
        /// Who saves, shown on the save.
        #[arg(long, default_value = "cli")]
        by: String,
        /// Close the task. A save without it reopens a closed task.
        #[arg(long)]
        close: bool,
        /// Absolute path inside the checkout. Defaults to the current directory.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Workspace to use when the path is registered in several.
        #[arg(long)]
        workspace: Option<String>,
        /// Print the answer body as the service sent it.
        #[arg(long)]
        json: bool,
    },
    /// Read a task back as its latest save left it, with what changed in the code since.
    Resume {
        /// The task id that save printed.
        task: String,
        /// Absolute path inside the checkout. Defaults to the current directory.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Workspace to use when the path is registered in several.
        #[arg(long)]
        workspace: Option<String>,
        /// Token budget, 1 to 20000. Defaults to 1500.
        #[arg(long)]
        budget: Option<u64>,
        /// Print the answer body as the service sent it.
        #[arg(long)]
        json: bool,
    },
    /// List every task with its state, saves, title and checkout. Newest save first.
    Tasks,
    /// Delete a task and everything saved with it.
    Forget {
        /// The task id.
        task: String,
    },
    /// Keep private notes, and let a task show them when it is resumed.
    Personal {
        #[command(subcommand)]
        command: PersonalCommand,
    },
    /// Notes and features that people write on facts. Without a command, list them.
    Knowledge {
        /// Absolute path inside the checkout. Defaults to the current directory.
        #[arg(long, global = true)]
        path: Option<PathBuf>,
        /// Workspace to use when the path is registered in several.
        #[arg(long, global = true)]
        workspace: Option<String>,
        /// Print the answer body as the service sent it.
        #[arg(long, global = true)]
        json: bool,
        /// Who wrote it, shown on the record. Defaults to cli, and an edit keeps the author.
        #[arg(long, global = true)]
        by: Option<String>,
        #[command(subcommand)]
        command: Option<KnowledgeCommand>,
    },
}

#[derive(Subcommand)]
enum KnowledgeCommand {
    /// Write a note on facts. Up to 1000 characters.
    Note {
        text: String,
        /// A fact key, a handle from an earlier answer, or path:start-end. Repeatable.
        #[arg(long = "about")]
        about: Vec<String>,
    },
    /// Write a feature: a title with the facts that belong to it, and an optional text.
    Feature {
        title: String,
        /// Up to 1000 characters.
        #[arg(long)]
        text: Option<String>,
        /// A fact key, a handle from an earlier answer, or path:start-end. Repeatable.
        #[arg(long = "about")]
        about: Vec<String>,
    },
    /// Change a record. What is left out stays. Saving again confirms its evidence.
    Edit {
        /// The record id, as the list shows it.
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        text: Option<String>,
        /// Replaces the facts the record cites. Repeatable.
        #[arg(long = "about")]
        about: Vec<String>,
    },
    /// Forget a record and what it cites. A shared file stays until it is deleted too.
    Forget {
        /// The record id.
        id: String,
    },
    /// What is new, changed, in conflict or not valid in .synapse/knowledge, and which records are
    /// not shared yet.
    Review,
    /// Write records to .synapse/knowledge. Synapse never commits: commit the files yourself.
    Export {
        /// Record ids, as the list shows them.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        ids: Vec<String>,
        /// Every record that is private, missing or changed. A blocked one stops it.
        #[arg(long)]
        all: bool,
    },
    /// Take shared records from .synapse/knowledge into the checkout.
    Import {
        /// Record ids, as review shows them. Needed for a conflict or an older file.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        ids: Vec<String>,
        /// Every new record and every update.
        #[arg(long)]
        all: bool,
    },
    /// Keep the local text of records that the shared file changed, so they can be exported.
    Keep {
        /// Record ids, as review shows them.
        #[arg(required = true)]
        ids: Vec<String>,
    },
}

#[derive(Subcommand)]
enum PersonalCommand {
    /// Add a private note and print its id.
    Add {
        /// Up to 1000 characters.
        text: String,
    },
    /// List the private notes with their ids.
    List,
    /// Delete a private note.
    Forget {
        /// The note id.
        id: String,
    },
    /// Let a task show the private notes when it is resumed.
    Share {
        /// The task id.
        task: String,
    },
    /// Stop a task from showing the private notes.
    Unshare {
        /// The task id.
        task: String,
    },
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
            let registry = open(&state_dir)?;
            let checkout = registry
                .register(&path, &workspace)
                .map_err(|error| error.to_string())?;
            println!(
                "{} {} {}",
                checkout.id,
                checkout.workspace,
                checkout.root.display()
            );
            let waiting = synapse::exchange::incoming_count(&registry, &checkout)
                .map_err(|error| error.to_string())?;
            if waiting > 0 {
                println!("{waiting} shared records to review: synapse knowledge review");
            }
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
            data,
            shared,
        } => {
            let params = shared_params(&shared, walk_params(text, depth, data))?;
            ask(&state_dir, "/api/explore", &params, shared.json)
        }
        Command::Impact {
            text,
            depth,
            data,
            shared,
        } => {
            let params = shared_params(&shared, walk_params(text, depth, data))?;
            ask(&state_dir, "/api/impact", &params, shared.json)
        }
        Command::Route {
            from,
            to,
            data,
            shared,
        } => {
            let mut params = walk_params(from, None, data);
            params.push(("to", to));
            ask(
                &state_dir,
                "/api/route",
                &shared_params(&shared, params)?,
                shared.json,
            )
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
        Command::Save {
            task,
            title,
            done,
            pending,
            questions,
            decisions,
            evidence,
            by,
            close,
            path,
            workspace,
            json,
        } => {
            let mut body = json!({
                "path": checkout_path(path.as_ref())?,
                "by": by,
                "close": close,
                "done": done,
                "pending": pending,
                "questions": questions,
                "decisions": decisions,
                "evidence": evidence,
            });
            if let Some(task) = task {
                body["task"] = json!(task);
            }
            if let Some(title) = title {
                body["title"] = json!(title);
            }
            if let Some(workspace) = workspace {
                body["workspace"] = json!(workspace);
            }
            let answer = call(&state_dir, "POST", "/api/save", &[], Some(&body))?;
            if json {
                println!("{answer}");
            } else {
                let saved: Value =
                    serde_json::from_str(&answer).map_err(|error| error.to_string())?;
                let id = saved["task"].as_str().unwrap_or_default();
                println!("saved {id}, resume with: synapse resume {id}");
            }
            Ok(())
        }
        Command::Resume {
            task,
            path,
            workspace,
            budget,
            json,
        } => {
            let mut params = vec![("task", task), ("path", checkout_path(path.as_ref())?)];
            if let Some(workspace) = workspace {
                params.push(("workspace", workspace));
            }
            if let Some(budget) = budget {
                params.push(("budget", budget.to_string()));
            }
            let answer = call(&state_dir, "GET", "/api/resume", &params, None)?;
            if json {
                println!("{answer}");
            } else {
                print!("{}", cli::render_resume(&answer));
            }
            Ok(())
        }
        Command::Tasks => {
            let registry = open(&state_dir)?;
            for task in registry.tasks().map_err(|error| error.to_string())? {
                let state = if task.closed { "closed" } else { "open" };
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    task.id, state, task.saves, task.title, task.root
                );
            }
            Ok(())
        }
        Command::Forget { task } => {
            let registry = open(&state_dir)?;
            if !registry
                .forget_task(&task)
                .map_err(|error| error.to_string())?
            {
                return Err("no such task".to_string());
            }
            println!("forgot {task}");
            Ok(())
        }
        Command::Personal { command } => personal(&state_dir, command),
        Command::Knowledge {
            path,
            workspace,
            json,
            by,
            command,
        } => knowledge(&state_dir, path, workspace, json, by, command),
    }
}

/// The record commands. Each one asks the running service, which checks and stores the record.
fn knowledge(
    state_dir: &Path,
    path: Option<PathBuf>,
    workspace: Option<String>,
    json: bool,
    by: Option<String>,
    command: Option<KnowledgeCommand>,
) -> Result<(), String> {
    let path = checkout_path(path.as_ref())?;
    let mut scope = json!({"path": path});
    match (by, &command) {
        (Some(by), _) => scope["by"] = json!(by),
        (None, Some(KnowledgeCommand::Edit { .. })) => {}
        (None, _) => scope["by"] = json!("cli"),
    }
    if let Some(workspace) = &workspace {
        scope["workspace"] = json!(workspace);
    }
    let mut params = vec![("path", path.clone())];
    if let Some(workspace) = &workspace {
        params.push(("workspace", workspace.clone()));
    }
    let saved = |answer: String| -> Result<(), String> {
        if json {
            println!("{answer}");
        } else {
            let made: Value = serde_json::from_str(&answer).map_err(|error| error.to_string())?;
            println!("saved {}", made["id"].as_str().unwrap_or_default());
        }
        Ok(())
    };
    match command {
        None => {
            let answer = call(state_dir, "GET", "/api/knowledge", &params, None)?;
            if json {
                println!("{answer}");
            } else {
                print!("{}", cli::render_knowledge(&answer));
            }
            Ok(())
        }
        Some(KnowledgeCommand::Note { text, about }) => {
            let mut body = scope;
            body["kind"] = json!("note");
            body["body"] = json!(text);
            body["about"] = json!(about);
            saved(call(
                state_dir,
                "POST",
                "/api/knowledge/save",
                &[],
                Some(&body),
            )?)
        }
        Some(KnowledgeCommand::Feature { title, text, about }) => {
            let mut body = scope;
            body["kind"] = json!("feature");
            body["title"] = json!(title);
            if let Some(text) = text {
                body["body"] = json!(text);
            }
            body["about"] = json!(about);
            saved(call(
                state_dir,
                "POST",
                "/api/knowledge/save",
                &[],
                Some(&body),
            )?)
        }
        Some(KnowledgeCommand::Edit {
            id,
            title,
            text,
            about,
        }) => {
            // The revision the list shows is the one the change is made against.
            let listed: Value =
                serde_json::from_str(&call(state_dir, "GET", "/api/knowledge", &params, None)?)
                    .map_err(|error| error.to_string())?;
            let row = listed["records"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["id"] == id.as_str()))
                .ok_or("no such record")?;
            let mut body = scope;
            body["id"] = json!(id);
            body["revision"] = row["revision"].clone();
            if let Some(title) = title {
                body["title"] = json!(title);
            }
            if let Some(text) = text {
                body["body"] = json!(text);
            }
            if !about.is_empty() {
                body["about"] = json!(about);
            }
            saved(call(
                state_dir,
                "POST",
                "/api/knowledge/save",
                &[],
                Some(&body),
            )?)
        }
        Some(KnowledgeCommand::Forget { id }) => {
            let mut body = json!({"path": scope["path"], "id": id});
            if let Some(workspace) = &workspace {
                body["workspace"] = json!(workspace);
            }
            let answer = call(state_dir, "POST", "/api/knowledge/forget", &[], Some(&body))?;
            if json {
                println!("{answer}");
            } else {
                println!("forgot {id}");
                let made: Value =
                    serde_json::from_str(&answer).map_err(|error| error.to_string())?;
                if made.get("shared").is_some() {
                    println!(
                        "its file .synapse/knowledge/{id}.json is still there: delete it too, or the record comes back as new"
                    );
                }
            }
            Ok(())
        }
        Some(KnowledgeCommand::Review) => {
            let answer = call(state_dir, "GET", "/api/knowledge", &params, None)?;
            if json {
                println!("{answer}");
            } else {
                print!("{}", cli::render_review(&answer));
            }
            Ok(())
        }
        Some(KnowledgeCommand::Export { ids, all }) => {
            let listed = listing(state_dir, &params)?;
            let picks = choose(
                &listed["records"],
                &ids,
                all,
                &["private", "missing", "changed"],
            )?;
            if picks.is_empty() {
                println!("nothing to export");
                return Ok(());
            }
            let answer = call(
                state_dir,
                "POST",
                "/api/knowledge/export",
                &[],
                Some(&batch_body(&params, &picks)),
            )?;
            let made: Value = serde_json::from_str(&answer).map_err(|error| error.to_string())?;
            for file in made["written"].as_array().into_iter().flatten() {
                println!("written {}", file.as_str().unwrap_or_default());
            }
            println!("Written to .synapse/knowledge. Commit them yourself.");
            Ok(())
        }
        Some(KnowledgeCommand::Import { ids, all }) => {
            let listed = listing(state_dir, &params)?;
            let states: &[&str] = if all {
                &["new", "update"]
            } else {
                &["new", "update", "older", "conflict"]
            };
            let picks = choose(&listed["incoming"], &ids, all, states)?;
            if picks.is_empty() {
                println!("nothing to import");
                return Ok(());
            }
            let answer = call(
                state_dir,
                "POST",
                "/api/knowledge/import",
                &[],
                Some(&batch_body(&params, &picks)),
            )?;
            let made: Value = serde_json::from_str(&answer).map_err(|error| error.to_string())?;
            for id in made["records"].as_array().into_iter().flatten() {
                println!("imported {}", id.as_str().unwrap_or_default());
            }
            Ok(())
        }
        Some(KnowledgeCommand::Keep { ids }) => {
            let listed = listing(state_dir, &params)?;
            let picks = choose(&listed["incoming"], &ids, false, &[])?;
            let answer = call(
                state_dir,
                "POST",
                "/api/knowledge/keep",
                &[],
                Some(&batch_body(&params, &picks)),
            )?;
            let made: Value = serde_json::from_str(&answer).map_err(|error| error.to_string())?;
            for id in made["records"].as_array().into_iter().flatten() {
                println!("kept {}", id.as_str().unwrap_or_default());
            }
            Ok(())
        }
    }
}

/// The answer to a listing of records, as a value.
fn listing(state_dir: &Path, params: &[(&str, String)]) -> Result<Value, String> {
    serde_json::from_str(&call(state_dir, "GET", "/api/knowledge", params, None)?)
        .map_err(|error| error.to_string())
}

/// The records a shared write names, as (id, revision) pairs. With `all`, every row in one of the
/// `states`, and a blocked row stops it. Without it, the ids given, each with the revision the
/// listing shows.
fn choose(
    rows: &Value,
    ids: &[String],
    all: bool,
    states: &[&str],
) -> Result<Vec<(String, String)>, String> {
    let rows = rows.as_array().map_or(&[][..], Vec::as_slice);
    let revision = |row: &Value| row["revision"].as_str().unwrap_or_default().to_string();
    if !all {
        return ids
            .iter()
            .map(|id| {
                rows.iter()
                    .find(|row| row["id"] == id.as_str())
                    .map(|row| (id.clone(), revision(row)))
                    .ok_or_else(|| format!("no such record in this state: {id}"))
            })
            .collect();
    }
    let picked: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            states.contains(
                &row["shared"]
                    .as_str()
                    .or(row["state"].as_str())
                    .unwrap_or(""),
            )
        })
        .collect();
    let blocked: Vec<String> = picked
        .iter()
        .filter_map(|row| {
            row["blocked"]
                .as_str()
                .map(|reason| format!("{}: {reason}", row["id"].as_str().unwrap_or_default()))
        })
        .collect();
    if !blocked.is_empty() {
        return Err(format!(
            "blocked, nothing was exported:\n{}",
            blocked.join("\n")
        ));
    }
    Ok(picked
        .iter()
        .map(|row| {
            (
                row["id"].as_str().unwrap_or_default().to_string(),
                revision(row),
            )
        })
        .collect())
}

/// The body of an export, import or keep: the scope of the listing and the picked records.
fn batch_body(params: &[(&str, String)], picks: &[(String, String)]) -> Value {
    let named = |name: &str| {
        params
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    };
    let mut body = json!({"path": named("path").cloned().unwrap_or_default()});
    if let Some(workspace) = named("workspace") {
        body["workspace"] = json!(workspace);
    }
    body["records"] = picks
        .iter()
        .map(|(id, revision)| json!({"id": id, "revision": revision}))
        .collect();
    body
}

fn personal(state_dir: &Path, command: PersonalCommand) -> Result<(), String> {
    let registry = open(state_dir)?;
    let failed = |error: rusqlite::Error| error.to_string();
    match command {
        PersonalCommand::Add { text } => {
            let note = memory::note(&text).ok_or("a note is 1 to 1000 characters")?;
            println!("{}", registry.add_personal(&note).map_err(failed)?);
        }
        PersonalCommand::List => {
            for (id, body) in registry.personal_notes().map_err(failed)? {
                println!("{id}\t{body}");
            }
        }
        PersonalCommand::Forget { id } => {
            if !registry.forget_personal(&id).map_err(failed)? {
                return Err("no such note".to_string());
            }
            println!("forgot {id}");
        }
        PersonalCommand::Share { task } => share(&registry, &task, true)?,
        PersonalCommand::Unshare { task } => share(&registry, &task, false)?,
    }
    Ok(())
}

fn share(registry: &Registry, task: &str, shared: bool) -> Result<(), String> {
    if !registry
        .share_personal(task, shared)
        .map_err(|error| error.to_string())?
    {
        return Err("no such task".to_string());
    }
    println!("{} {task}", if shared { "shared" } else { "unshared" });
    Ok(())
}

fn walk_params(text: String, depth: Option<u8>, data: bool) -> Vec<(&'static str, String)> {
    let mut params = vec![("q", text)];
    if let Some(depth) = depth {
        params.push(("depth", depth.to_string()));
    }
    if data {
        params.push(("links", "data".to_string()));
    }
    params
}

/// The query parameters the flags name, after the subject. The path is absolute, so the service
/// does not depend on the directory it is asked from.
fn shared_params(
    shared: &Shared,
    mut params: Vec<(&'static str, String)>,
) -> Result<Vec<(&'static str, String)>, String> {
    params.push(("path", checkout_path(shared.path.as_ref())?));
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
    let body = call(state_dir, "GET", route, params, None)?;
    if json {
        println!("{body}");
    } else {
        print!("{}", cli::render(&body));
    }
    Ok(())
}

/// Sends a request to the service. A status other than 200 fails with the reason it gave.
fn call(
    state_dir: &Path,
    method: &str,
    route: &str,
    params: &[(&str, String)],
    body: Option<&Value>,
) -> Result<String, String> {
    let (status, answer) = cli::request(state_dir, method, route, params, body)?;
    if status != 200 {
        return Err(cli::answer_error(status, &answer));
    }
    Ok(answer)
}

/// The absolute path of a `--path` argument, or of the current directory.
fn checkout_path(path: Option<&PathBuf>) -> Result<String, String> {
    let here = std::env::current_dir().map_err(|error| error.to_string())?;
    Ok(match path {
        Some(path) => here.join(path),
        None => here,
    }
    .to_string_lossy()
    .into_owned())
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
