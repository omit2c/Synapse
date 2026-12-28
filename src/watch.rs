use std::collections::{BTreeMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use notify::event::{Flag, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::oneshot;

use crate::analyzers;
use crate::index::{self, reconcile, Analyzer, Mode};
use crate::registry::{Checkout, Registry};

const TICK: Duration = Duration::from_secs(1);
const QUIET: Duration = Duration::from_millis(300);
const MAX_WAIT: Duration = Duration::from_secs(2);
const SWEEP: Duration = Duration::from_secs(300);

/// What the indexer thread takes from its channel.
pub enum Message {
    /// A file system event from the watcher.
    Event(notify::Result<Event>),
    /// Brings one checkout up to date before an answer reads it. `done` is answered when the pass is over.
    Refresh {
        checkout: String,
        done: oneshot::Sender<()>,
    },
}

/// Starts the indexer thread and returns the channel that asks it for work. The thread never ends.
pub fn spawn(state_dir: PathBuf) -> Sender<Message> {
    let (sender, events) = mpsc::channel();
    let watcher_sender = sender.clone();
    thread::spawn(move || {
        let registry = loop {
            match Registry::open(&state_dir) {
                Ok(registry) => break registry,
                Err(error) => {
                    eprintln!("synapse: indexer cannot open the registry: {error}");
                    thread::sleep(TICK);
                }
            }
        };
        let watcher = match notify::recommended_watcher(move |event| {
            let _ = watcher_sender.send(Message::Event(event));
        }) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                eprintln!(
                    "synapse: file watching is unavailable, passes run every five minutes: {error}"
                );
                None
            }
        };
        let mut indexer = Indexer {
            registry,
            analyzers: analyzers::all(),
            watcher,
            events,
            watched: HashSet::new(),
            known: BTreeMap::new(),
            pending: BTreeMap::new(),
            first: None,
            last: Instant::now(),
            last_tick: Instant::now() - TICK,
            swept: Instant::now(),
        };
        indexer.run()
    });
    sender
}

struct Indexer {
    registry: Registry,
    analyzers: Vec<Box<dyn Analyzer>>,
    watcher: Option<RecommendedWatcher>,
    events: Receiver<Message>,
    watched: HashSet<String>,
    known: BTreeMap<String, Checkout>,
    pending: BTreeMap<String, Mode>,
    first: Option<Instant>,
    last: Instant,
    last_tick: Instant,
    swept: Instant,
}

impl Indexer {
    fn run(&mut self) {
        loop {
            self.receive();
            if self.last_tick.elapsed() >= TICK {
                self.last_tick = Instant::now();
                self.tick();
            }
            self.flush();
            if self.swept.elapsed() >= SWEEP {
                self.swept = Instant::now();
                self.mark_all(Mode::Quick);
                self.flush_now();
            }
        }
    }

    /// Waits briefly for one message, then drains the queue.
    fn receive(&mut self) {
        match self.events.recv_timeout(Duration::from_millis(100)) {
            Ok(message) => self.take(message),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(100)),
        }
        while let Ok(message) = self.events.try_recv() {
            self.take(message);
        }
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Event(event) => self.record(event),
            Message::Refresh { checkout, done } => {
                self.refresh(&checkout);
                let _ = done.send(());
            }
        }
    }

    /// Runs a Quick pass for one checkout, learning it first when it is new. The answer that waits
    /// then reads the rows that pass wrote. It covers a waiting pass, which would otherwise start
    /// while the answer is read.
    fn refresh(&mut self, id: &str) {
        if !self.known.contains_key(id) {
            self.tick();
        }
        if let Some(checkout) = self.known.get(id).cloned() {
            let mode = self.pending.remove(id).unwrap_or(Mode::Quick);
            self.pass(&checkout, mode);
        }
    }

    /// Learns the checkouts, watches new roots, and starts missing or newly watched passes.
    fn tick(&mut self) {
        let rows = match self.registry.list() {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!("synapse: indexer cannot list checkouts: {error}");
                return;
            }
        };
        self.known.clear();
        for row in rows {
            self.known.entry(row.id.clone()).or_insert(row);
        }
        let checkouts: Vec<Checkout> = self.known.values().cloned().collect();
        for checkout in checkouts {
            let mut full = false;
            if !checkout.root.is_dir() {
                // Gone. Report it once, and watch again when it returns.
                full = self.watched.remove(&checkout.id);
            } else if self.watched.insert(checkout.id.clone()) {
                full = true;
                self.watch(&checkout.root);
            }
            match indexed(&self.registry, &checkout.id) {
                Ok(true) if !full => {}
                Ok(known) => {
                    self.pass(&checkout, Mode::Full);
                    if !known {
                        self.release_nested(&checkout);
                    }
                }
                Err(error) => eprintln!("synapse: indexer cannot read state: {error}"),
            }
        }
    }

    /// Watches a root. On failure the five-minute sweep still covers it.
    fn watch(&mut self, root: &Path) {
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        // Drops a leftover watch on a directory that was replaced.
        let _ = watcher.unwatch(root);
        if let Err(error) = watcher.watch(root, RecursiveMode::Recursive) {
            eprintln!(
                "synapse: cannot watch {}, it is checked every five minutes: {error}",
                root.display()
            );
        }
    }

    /// Checkouts around a new one no longer own its files.
    fn release_nested(&mut self, inner: &Checkout) {
        let outer: Vec<String> = self
            .known
            .values()
            .filter(|row| row.id != inner.id && inner.root.starts_with(&row.root))
            .map(|row| row.id.clone())
            .collect();
        for id in outer {
            self.mark(&id, Mode::Quick);
        }
    }

    fn record(&mut self, event: notify::Result<Event>) {
        let event = match event {
            Ok(event) => event,
            Err(error) => {
                eprintln!("synapse: watcher error, full pass: {error}");
                self.mark_all(Mode::Full);
                return;
            }
        };
        if event.kind.is_access() {
            return;
        }
        if event.attrs.flag() == Some(Flag::Rescan) {
            self.mark_all(Mode::Full);
            return;
        }
        if event.paths.is_empty() {
            self.mark_all(Mode::Quick);
        }
        for path in &event.paths {
            // ponytail: a recursive watch also reports events under ignored directories that are not always-excluded, such as a .synapseignore entry. They cost one extra Quick pass, not wrong rows.
            let mut hits = Vec::new();
            let mut attributed = false;
            for checkout in self.known.values() {
                if let Ok(rel) = path.strip_prefix(&checkout.root) {
                    attributed = true;
                    let gone = event.kind.is_remove()
                        || matches!(event.kind, EventKind::Modify(ModifyKind::Name(_)));
                    if gone && rel.as_os_str().is_empty() {
                        // The root itself was moved, removed or replaced. The next tick watches it again.
                        self.watched.remove(&checkout.id);
                    }
                    if !ignored(&checkout.root, rel) {
                        hits.push(checkout.id.clone());
                    }
                }
            }
            if !attributed {
                self.mark_all(Mode::Quick);
            }
            for id in hits {
                self.mark(&id, Mode::Quick);
            }
        }
    }

    fn mark(&mut self, id: &str, mode: Mode) {
        let entry = self.pending.entry(id.to_string()).or_insert(mode);
        if mode == Mode::Full {
            *entry = Mode::Full;
        }
        let now = Instant::now();
        self.first.get_or_insert(now);
        self.last = now;
    }

    fn mark_all(&mut self, mode: Mode) {
        let ids: Vec<String> = self.known.keys().cloned().collect();
        for id in ids {
            self.mark(&id, mode);
        }
    }

    /// Runs the pending passes once the events have been quiet for 300 ms, or after 2 s at most.
    fn flush(&mut self) {
        let Some(first) = self.first else {
            return;
        };
        if self.last.elapsed() < QUIET && first.elapsed() < MAX_WAIT {
            return;
        }
        self.flush_now();
    }

    fn flush_now(&mut self) {
        self.first = None;
        for (id, mode) in std::mem::take(&mut self.pending) {
            if let Some(checkout) = self.known.get(&id).cloned() {
                self.pass(&checkout, mode);
            }
        }
    }

    fn pass(&self, checkout: &Checkout, mode: Mode) {
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            reconcile(&self.registry, checkout, &self.analyzers, mode)
        }));
        match outcome {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => eprintln!(
                "synapse: indexing {} failed: {error:?}",
                checkout.root.display()
            ),
            Err(_) => eprintln!("synapse: indexing {} panicked", checkout.root.display()),
        }
    }
}

fn indexed(registry: &Registry, checkout: &str) -> rusqlite::Result<bool> {
    let conn = registry.conn();
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM index_state WHERE checkout_id = ?1)",
        [checkout],
        |row| row.get(0),
    )
}

/// True when a path below a checkout root passes through a never-indexed directory.
fn ignored(root: &Path, rel: &Path) -> bool {
    if rel
        .components()
        .next()
        .is_some_and(|part| index::is_share_dir(&part.as_os_str().to_string_lossy().to_lowercase()))
    {
        return true;
    }
    let mut dir = root.to_path_buf();
    rel.components().any(|part| {
        dir.push(part);
        index::excluded_dir(&dir)
    })
}
