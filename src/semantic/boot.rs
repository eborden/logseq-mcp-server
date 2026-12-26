//! Starting the reconciler on server boot (#788). With no `semantic` section nothing here runs: no task, no file, no call.
//!
//! With one, [`spawn`] starts a background task after the MCP handshake, so indexing never delays it, and the task writes nothing to
//! stdout. What it does, in order, each step failing into a [`Unavailable`] reason in the [`StatusCell`] and a fixed line on stderr
//! (never a value of the config, a path or a page):
//! 1. [`ensure_local_http`] on `semantic.endpoint`, before any request: a remote or `https` endpoint would carry the user's text off this
//!    machine in the clear (ADR-0040 point 8). The failure names the field and never its value, which may carry userinfo.
//! 2. Connects the embedder. The endpoint may start after the server (Claude Code starts its servers together with everything else), so a
//!    failure that may pass is retried a few times with backoff ([`Start`]); then it is left until the next boot.
//! 3. Asks LogSeq which graph is open, and where it is. No directory, no index: the index has to be kept out of the graph.
//! 4. Places the index next to the config file and opens it for writing with the repository root and the graph directory as the
//!    keep-out roots of [`IndexPath::parse`] ([`index_path`]). The store can't know either, so a path built without them would pass any check.
//! 5. Takes the writer lease. If another server process holds it, that process is indexing: this one reads, and tries again every
//!    [`Start::lease_poll`] (steps 3 to 5 once more, so a graph switched in the meantime is the one it takes the lease for). Each
//!    try is one question to LogSeq about which graph is open and one local SQLite transaction; between tries it waits, and asks
//!    nobody anything. It takes the lease the moment the holder has released it or let it run out (30 seconds without a renewal),
//!    and a holder that renews it is never robbed. There is no bound: the wait lasts as long as the process. A waiting server has
//!    an index it is ranking from, so nothing in the wait ends it for good: a try on which LogSeq does not answer (down, restarting,
//!    or `null` while a graph is switched) or the index file is locked for the whole busy timeout ([`StoreError::Busy`]) is "not this
//!    try", and the state stays [`State::OtherWriter`] until the next one. Only the first try, the boot, ends in [`Unavailable`] for these.
//! 6. Runs one pass ([`Reconciler::pass`]). If the index file is deleted under the writer, the writer stops and says so, and one more
//!    pass builds the index again from the start.
//! 7. Keeps going (#828): the writer **holds the lease across the sleep** of [`Start::refresh`] (15 minutes), the heartbeat renewing
//!    it, and runs the next pass itself ([`Reconciler::refresh`]: the same writer, manifest, embedder and [`Settings`] as the boot pass,
//!    after the same question about the open graph and a check that the model's digest is still the manifest's, #831), then sleeps again,
//!    for the life of the process. Servers that wait for the lease do not run passes of their own. A pass that stops (LogSeq or the embedder
//!    down, a graph switched, an empty listing while the index holds pages) is shown in the status and
//!    tried again at the next interval; it does not end the loop. A model replaced under its name is not such a stop: see below. A writer that loses its lease
//!    (it was cut off for longer than the 30 seconds of its term, as a sleeping machine is, and another server process took the lease) does not
//!    stop for good (#826): it says so, drops its status to that of a server that found the lease held (state [`State::OtherWriter`], nothing of its
//!    last pass kept, since another process is changing the index now) and goes back to step 5 as a waiting reader, after one [`Start::lease_poll`].
//!    It has written nothing since the loss, and it takes the lease again, and runs a pass, when the other process lets go of it or lets it run out.
//!    Everything runs on the background task, so a search or any other tool never waits for it. Stderr gets a line
//!    for a pass that changed something or left a page undone ([`worth_a_line`]), and one line for a run of passes that stop and one for
//!    its end ([`Stretch`]), never one per interval.
//!
//! **A replaced model (#893).** The connect of step 2 has just read the model's digest, so the first open of step 4 asks nothing. **Every later open**
//! (after a pass that found the model replaced, a takeover, a rebuild after a deleted file) goes in this order, so that nothing is written under a
//! digest the endpoint no longer has:
//! 1. Is the lease held by another process? Read from the file ([`inspect`]). If so, wait, and ask the endpoint nothing.
//! 2. Has the digest changed? One `GET /api/tags`. If so, connect the new model ([`Embedder::reconnect`]).
//! 3. Open the writer for that identity. The store empties an index built for another one, the searches are handed the model
//!    ([`StatusCell::publish_model`]), and the pass builds the index.
//!
//! A server that opens the index after its first is not stopped for good by what may pass: LogSeq not saying which graph is open, a locked file,
//! or a failed check is tried again. A check or a connect that fails leaves the index as it is and is never read as "unchanged". The endpoint is
//! asked again after [`Start::refresh`], or after [`Start::lease_poll`] for a server that waits when the failure may pass
//! ([`EmbedError::Transient`], [`EmbedError::RateLimited`]). Meanwhile the file is read every [`Start::lease_poll`], so a server that let the
//! lease go sees another one take it and rebuild.
//!
//! From the time the change is found until the index of the new model can be opened, the status says so ([`IndexStatus::model_changed`]) and a
//! search asks the embedder nothing. A rebuild for a replaced model is for the graph whose index found it, unless this server waited for the
//! lease since. A waiting server runs no pass: when the file shows the index built for another digest than its own, it asks the endpoint, once per
//! index and again after [`Start::refresh`] while the two differ, and hands the model it then has to the searches.
//!
//! A pass starts on boot, when a waiting server takes over the lease (step 5, a displaced writer included), and every [`Start::refresh`] after that by the server that
//! keeps the lease ([`keep_with`]). There is no watcher of the graph. [`run_with`] is the boot alone, to the end of its first pass; a lease lost in that pass ends it (nothing follows to wait in), as the status says
//! ([`Unavailable::WriterStopped`]), where [`keep_with`] waits.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use crate::client::LogseqClient;
use crate::semantic::chunker::CHUNKER_VERSION;
use crate::semantic::config::SemanticConfig;
use crate::semantic::embedder::{EmbedError, Embedder};
use crate::semantic::http_embedder::{HttpEmbedder, ensure_local_http};
use crate::semantic::reconcile::{LogseqFailure, PassReport, Reconciler, Settings, Stop};
use crate::semantic::status::{IndexSite, IndexStatus, State, StatusCell, Unavailable};
use crate::semantic::store::{GraphId, IndexPath, IndexWriter, Inspection, Manifest, OpenOutcome, RebuildReason, StoreError, WriterOptions, default_index_path, inspect};
use crate::semantic::wire::current_graph;

/// How a start that may pass (LogSeq or the endpoint not up yet) is retried.
#[derive(Debug, Clone, Copy)]
pub struct Start {
    /// Attempts at reaching the embedder, and at asking LogSeq which graph is open, the first included.
    pub attempts: u32,
    pub backoff: Duration,
    pub max_backoff: Duration,
    /// Passes that may follow a deleted index file in one boot.
    pub rebuilds: u32,
    /// How long a server that finds the index's lease held by another process waits before it tries to take it. About half the
    /// lease's term, so a lease that ran out is taken within one poll of the time it did.
    pub lease_poll: Duration,
    /// How long the server that keeps the index waits between one pass and the next (#828). The lease is held and renewed meanwhile. A crate
    /// setting, not a config key. Zero (what `without_waits` makes it) runs the next pass at once, for a test.
    pub refresh: Duration,
}

impl Default for Start {
    /// Five attempts over about 30 seconds, one rebuild, a try for a held lease every 15 seconds, and a pass every 15 minutes.
    fn default() -> Self {
        Start { attempts: 5, backoff: Duration::from_secs(2), max_backoff: Duration::from_secs(16), rebuilds: 1, lease_poll: Duration::from_secs(15), refresh: Duration::from_secs(15 * 60) }
    }
}

impl Start {
    pub fn without_waits(self) -> Start {
        Start { backoff: Duration::ZERO, max_backoff: Duration::ZERO, lease_poll: Duration::ZERO, refresh: Duration::ZERO, ..self }
    }

    fn wait(&self, attempt: u32) -> Duration {
        self.backoff.saturating_mul(1u32.checked_shl(attempt.saturating_sub(1)).unwrap_or(u32::MAX)).min(self.max_backoff)
    }
}

/// What a boot needs besides the config's `semantic` section.
pub struct Setup {
    pub client: Arc<LogseqClient>,
    /// The config file the server started with: the index is next to it.
    pub config_path: PathBuf,
    /// The repository the server was started from, if it is in one. The index is never inside it.
    pub repository_root: Option<PathBuf>,
    pub settings: Settings,
    pub start: Start,
    /// How the writer is opened: its lease and its lock wait. The default is what the server uses.
    pub writer: WriterOptions,
}

impl Setup {
    pub fn new(client: Arc<LogseqClient>, config_path: PathBuf, repository_root: Option<PathBuf>) -> Setup {
        Setup { client, config_path, repository_root, settings: Settings::default(), start: Start::default(), writer: WriterOptions::default() }
    }
}

/// Where the index goes: next to `config_path`, and not inside the repository or the graph directory. **Both roots are passed
/// to [`IndexPath::parse`] here**, since the store takes the places to keep out as an argument and looks for none.
pub fn index_path(config_path: &Path, repository_root: Option<&Path>, graph_dir: &Path) -> Result<IndexPath, StoreError> {
    let wanted = default_index_path(config_path).ok_or(StoreError::Invalid("the config path has no directory to keep the index in"))?;
    let mut keep_out: Vec<PathBuf> = vec![graph_dir.to_path_buf()];
    keep_out.extend(repository_root.map(Path::to_path_buf));
    Ok(IndexPath::parse(&wanted, &keep_out)?)
}

/// Start the reconciler in the background, when semantic search is configured. Call it after the MCP handshake. Returns at once. The task
/// ends with the process, or on its own when there is nothing left to keep (see [`keep_with`] for when that is). A writer whose lease is taken
/// does not end it: it waits for the lease again as a reader (#826, [`step_aside`]).
pub fn spawn(config: SemanticConfig, setup: Setup, status: Arc<StatusCell>) {
    tokio::spawn(async move {
        keep(config, setup, status).await;
    });
}

/// The boot, to the end of its first pass: the check of the endpoint, the embedder, then [`run_with`].
pub async fn run(config: SemanticConfig, setup: Setup, status: Arc<StatusCell>) -> Option<PassReport> {
    let embedder = connect(&config, &setup, &status).await?;
    run_with(Arc::new(embedder), &setup, &status).await
}

/// What the server runs (#828): the boot like [`run`], then a pass every [`Start::refresh`] for as long as the process lives ([`keep_with`]).
pub async fn keep(config: SemanticConfig, setup: Setup, status: Arc<StatusCell>) {
    if let Some(embedder) = connect(&config, &setup, &status).await {
        keep_with(Arc::new(embedder), &setup, &status).await;
    }
}

/// The checks before the first request, and the embedder. `None` says why in the status and on stderr.
async fn connect(config: &SemanticConfig, setup: &Setup, status: &StatusCell) -> Option<HttpEmbedder> {
    // Before the first request, and before anything is read from the config but the endpoint's host.
    if ensure_local_http(&config.endpoint).is_err() {
        eprintln!(
            "semantic index: not started: `semantic.endpoint` must be plain http on this machine (localhost, 127.0.0.1 or [::1]), \
             because this build has no TLS and the endpoint receives your text. Searching by text is not affected"
        );
        return unavailable(status, Unavailable::EndpointNotLocal);
    }
    let mut attempt = 1;
    loop {
        match HttpEmbedder::connect(config).await {
            Ok(embedder) => return Some(embedder),
            Err(EmbedError::Transient(_) | EmbedError::RateLimited { .. }) if attempt < setup.start.attempts => {
                tokio::time::sleep(setup.start.wait(attempt)).await;
                attempt += 1;
            }
            Err(error) => {
                eprintln!("semantic index: not started: {error}. Searching by text is not affected");
                return unavailable(status, Unavailable::Embedder);
            }
        }
    }
}

/// Everything after the embedder is made, so a test can use the fake one: the boot to the end of its first pass. The writer is let go
/// when this returns; [`keep_with`] is the one that keeps it.
pub async fn run_with<E: Embedder + Send + Sync>(embedder: Arc<E>, setup: &Setup, status: &Arc<StatusCell>) -> Option<PassReport> {
    start(&mut Model::new(embedder), setup, status, false, false).await.and_then(|booted| booted.report)
}

/// [`run_with`], and then the next pass every [`Start::refresh`], by the same writer, holding its lease the whole time (#828). Returns when
/// the boot ends in [`Unavailable`] or a pass that stops it, or when the index file is deleted again and the rebuild is spent; otherwise it runs
/// for the life of the process, so the caller spawns it. A pass that stops does not end it, and neither does a lost lease: the writer that
/// another process displaced waits for the lease again as a reader (#826, [`step_aside`]). A model replaced under its name does not end it
/// either: the writer is let go and the next one builds the index with the new model (#893).
pub async fn keep_with<E: Embedder + Send + Sync>(embedder: Arc<E>, setup: &Setup, status: &Arc<StatusCell>) {
    let mut model = Model::new(embedder);
    let mut displaced = false;
    while let Some(booted) = start(&mut model, setup, status, true, displaced).await {
        displaced = false;
        // Each pass that finishes checked the digest, so the model is confirmed to the searches: one that connected while the endpoint briefly had
        // another takes this one again (#893).
        let identity = model.embedder.identity();
        match refreshing(&booted.reconciler, setup, || status.confirm_model(identity.clone())).await {
            // The index file was deleted under the writer while it slept or on a later pass: the boot runs again, as it does when the file goes
            // during the first pass, so it asks LogSeq which graph is open **now** and builds the index for that one (a graph switched in the
            // meantime is the one it is made for), at most once per interval since the writer sleeps first. The writer is let go first, so the new
            // one can take the lease.
            // What was counted and how the pass ended are of the deleted file, and no restart is needed for the rebuild.
            Ended::FileGone if setup.start.rebuilds > 0 => {
                status.update(|s| *s = IndexStatus { state: State::Indexing, model_changed: s.model_changed, ..IndexStatus::starting() });
            }
            Ended::FileGone => return,
            // Another process took the lease (this one was cut off for longer than its term, say by a machine that slept): the index is intact and
            // that process is keeping it, so this one goes back to waiting for the lease as a reader that never had it (#826). The writer is
            // let go first (it gives nothing up that is not its own), and it has written nothing since the loss.
            Ended::LeaseLost => {
                drop(booted);
                step_aside(setup, status).await;
                displaced = true;
            }
            // A periodic pass found the model replaced (#831). This writer is let go as the loop goes round, and the boot's next open checks the
            // lease and the digest, connects the new model and builds the index with it (#893).
            Ended::ModelChanged => {
                model.rebuild_for = status.site().map(|site| site.graph);
                if let Some(line) = model.replaced(status) {
                    eprintln!("{line}");
                }
            }
        }
    }
}

/// The line for a writer whose lease another process took (said once, by whoever finds out).
const DISPLACED: &str = "semantic index: another server process has the index now, so this one stops writing it and reads it, and takes the lease again if that one stops";

/// What a writer does when its lease is gone (#826): it is a reader now. Its status is that of a reader that found the lease held, **nothing of the
/// pass it ran**: the counts and the end of that pass are of an index another process is changing, and a stopped pass that "is finished on the next
/// server start" would not be true. A `query` learns how much the index holds, and whether any pass finished on it, from the index file, as it does for any
/// waiting server. Then it sleeps one [`Start::lease_poll`], so the process that took the lease is not raced for it.
async fn step_aside(setup: &Setup, status: &StatusCell) {
    as_reader(status);
    tokio::time::sleep(setup.start.lease_poll).await;
}

/// The status of a server that reads an index another process keeps: nothing counted and no pass of its own. That the model was replaced stays
/// said until the index of the new one can be opened (#893).
fn as_reader(status: &StatusCell) {
    status.update(|s| *s = IndexStatus { state: State::OtherWriter, model_changed: s.model_changed, ..IndexStatus::starting() });
}

/// The other process has the lease: say it once, and be a reader.
fn wait_as_reader(status: &StatusCell, waiting: &mut bool) {
    if !std::mem::replace(waiting, true) {
        eprintln!("semantic index: another server process is keeping the index, so this one reads it and takes over if that one stops");
    }
    as_reader(status);
}

/// The line for a model found replaced, said once until the index is open for the new one.
const REPLACED: &str = "semantic index: the embedding model changed, so the index is being rebuilt";

/// The line for a rebuild that waits for the graph the index is for.
const OTHER_GRAPH: &str = "semantic index: LogSeq has another graph open than the index's, so the index is built again once that graph is open again; to index the graph that is open now, restart the server";

/// How far the background task has got with a model it found replaced (#893).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// There is no change to see to.
    None,
    /// The embedder is of a model the endpoint no longer has: the new one could not be connected yet.
    Found,
    /// The embedder is of the model the endpoint has, and the index is not open for it yet.
    Connected,
}

/// What the background task knows of the embedding model across the writers it opens and the waits between them (#893).
struct Model<E> {
    embedder: Arc<E>,
    /// True until the first open: the connect has just read the digest, so that open does not ask again.
    just_connected: bool,
    change: Change,
    /// The graph of the index whose pass found the model replaced: the server that kept it builds it again for that graph and no other.
    rebuild_for: Option<GraphId>,
    /// The digest of the index a waiting server last asked the endpoint about, and when it may ask about that one again.
    asked: Option<(String, Instant)>,
    /// After a check that failed: the digest the index had then, and when the endpoint may be asked again while the index has that one.
    back_off: Option<(Option<String>, Instant)>,
    /// The last line said about what stands in the way of a rebuild, until a check works.
    said: Option<String>,
}

impl<E: Embedder + Send + Sync> Model<E> {
    fn new(embedder: Arc<E>) -> Model<E> {
        Model { embedder, just_connected: true, change: Change::None, rebuild_for: None, asked: None, back_off: None, said: None }
    }

    /// The embedder is of a model the endpoint no longer has: searches stop asking it. The line to say, once per change.
    fn replaced(&mut self, status: &StatusCell) -> Option<&'static str> {
        status.update(|s| s.model_changed = true);
        (std::mem::replace(&mut self.change, Change::Found) == Change::None).then_some(REPLACED)
    }

    /// The embedder and the index go together, or no change of this server's is pending: searches may embed. After a change they are handed the
    /// model, so one that connected while the endpoint had another does not keep that one.
    fn settled(&mut self, status: &StatusCell) {
        if std::mem::replace(&mut self.change, Change::None) != Change::None {
            status.publish_model(self.embedder.identity());
        }
        (self.rebuild_for, self.back_off, self.said) = (None, None, None);
        status.update(|s| s.model_changed = false);
    }

    /// Ask the endpoint for the model's digest, once, and if it is another than the embedder's connect the new model.
    /// A failure leaves the embedder as it was and is returned (BR-0003): it is never read as "unchanged".
    async fn check(&mut self, status: &StatusCell) -> Result<(), EmbedError> {
        let digest = self.embedder.current_digest().await?;
        if digest != self.embedder.identity().digest {
            if let Some(line) = self.replaced(status) {
                eprintln!("{line}");
            }
            self.embedder = Arc::new(self.embedder.reconnect(digest).await?);
        }
        if self.change == Change::Found {
            self.change = Change::Connected;
        }
        (self.back_off, self.said) = (None, None);
        Ok(())
    }

    /// Note a failed check, made while the index had the digest `index`, and say how long the endpoint is left alone: `soon` for a failure that
    /// may pass, and `refresh` for one that can't as things are (a model of another length than the config states, say).
    fn hold_back(&mut self, index: Option<&str>, error: &EmbedError, soon: Duration, refresh: Duration) -> Duration {
        let wait = match error {
            EmbedError::Permanent(_) => refresh,
            EmbedError::Transient(_) | EmbedError::RateLimited { .. } => soon,
        };
        self.back_off = Some((index.map(str::to_owned), Instant::now() + wait));
        wait
    }

    /// How much longer the last failed check holds the next one back. `None` once it may be made, and at once for an index of another digest.
    fn held_back(&self, index: Option<&str>) -> Option<Duration> {
        let (then, until) = self.back_off.as_ref()?;
        let left = until.saturating_duration_since(Instant::now());
        (then.as_deref() == index && !left.is_zero()).then_some(left)
    }

    /// What a server that waits for the lease makes of the index another process keeps, as `seen` in the file. It asks the endpoint nothing
    /// while the index is of its embedder's model. Otherwise it asks once for that index, again after `refresh` while the two still differ (a model
    /// put back is seen then), and after a failure as [`Model::hold_back`] says.
    async fn follow(&mut self, seen: &Inspection, status: &StatusCell, soon: Duration, refresh: Duration) -> Result<(), EmbedError> {
        let Some(index) = seen.digest.as_deref() else { return Ok(()) };
        // An embedder known to be stale says nothing about an index of its digest: only the endpoint does.
        if index == self.embedder.identity().digest && self.change != Change::Found {
            self.asked = None;
            self.settled(status);
            // The keeper's passes check the digest of the index it writes, and this server's model is that one.
            status.confirm_model(self.embedder.identity());
            return Ok(());
        }
        let asked = self.asked.as_ref().is_some_and(|(about, again)| about == index && Instant::now() < *again);
        if asked || self.held_back(Some(index)).is_some() {
            return Ok(());
        }
        status.update(|s| s.model_changed = true);
        if let Err(error) = self.check(status).await {
            self.hold_back(Some(index), &error, soon, refresh);
            return Err(error);
        }
        self.asked = Some((index.to_owned(), Instant::now() + refresh));
        // After a change of its own, this server's searches wait for the index of the new model.
        if self.change == Change::None || index == self.embedder.identity().digest {
            self.settled(status);
        }
        Ok(())
    }

    /// `line`, unless it was the last one said.
    fn say(&mut self, line: String) -> Option<String> {
        (self.said.as_deref() != Some(line.as_str())).then(|| {
            self.said = Some(line.clone());
            line
        })
    }

    /// The line for a check or a connect that failed, said once until one works or the reason changes. The error is fixed text (no model,
    /// endpoint or graph data).
    fn failed(&mut self, error: &EmbedError) -> Option<String> {
        self.say(format!("semantic index: the embedding model could not be checked: {error}. The index is left as it is, and it is tried again later"))
    }
}

/// What a pass found out about the writer's file or lease, ending the loop.
enum Ended {
    FileGone,
    LeaseLost,
    ModelChanged,
}

/// The loop after the first pass: rest holding the lease, then a pass, as long as the writer's file and lease are its own and the model is the one
/// it was opened for.
async fn refreshing<E: Embedder + Send + Sync>(reconciler: &Reconciler<E>, setup: &Setup, passed: impl Fn()) -> Ended {
    let mut stretch = Stretch::default();
    loop {
        let result = match reconciler.rest(setup.start.refresh).await {
            Ok(()) => reconciler.refresh().await,
            Err(stop) => Err(stop),
        };
        match result {
            Ok(report) => {
                passed();
                if let Some(line) = stretch.finished() {
                    eprintln!("{line}");
                }
                if worth_a_line(&report) {
                    eprintln!("semantic index: refresh {}", pass_summary(&report));
                }
            }
            Err(Stop::Store(StoreError::FileGone)) => {
                eprintln!("semantic index: the index file was deleted under this server, so the index is built again");
                return Ended::FileGone;
            }
            Err(Stop::Store(StoreError::LeaseLost | StoreError::LeaseHeld)) => {
                eprintln!("{DISPLACED}");
                return Ended::LeaseLost;
            }
            Err(Stop::ModelChanged) => return Ended::ModelChanged,
            Err(stop) => {
                if let Some(line) = stretch.stopped(&stop) {
                    eprintln!("{line}");
                }
            }
        }
    }
}

/// Whether a periodic pass that finished is worth a line on stderr: it changed the index (a page written, moved or removed, one the sweep found
/// different) or left a page undone (a page that failed, one the sweep could not read). A pass that found nothing says nothing.
fn worth_a_line(report: &PassReport) -> bool {
    report.pages_written + report.pages_removed + report.pages_rekeyed + report.sweep_differed + report.pages_failed + report.sweep_unread > 0
}

/// A run of periodic passes that stop is said once, when it starts, and its end once, when a pass finishes again: a LogSeq that is down for a
/// day is one line and not one per interval. A pass that stops for another reason in the same run is a new fact and is said too.
#[derive(Default)]
struct Stretch {
    said: Option<String>,
}

impl Stretch {
    fn stopped(&mut self, stop: &Stop) -> Option<String> {
        let reason = stop.to_string();
        if self.said.as_deref() == Some(reason.as_str()) {
            return None;
        }
        let line = format!("semantic index: a refresh stopped early: {reason}. It is tried again at the next one, and this is not said again until a refresh finishes");
        self.said = Some(reason);
        Some(line)
    }

    fn finished(&mut self) -> Option<String> {
        self.said.take().map(|_| "semantic index: the refresh works again".to_owned())
    }
}

/// The counts of a finished pass, in fixed words.
fn pass_summary(report: &PassReport) -> String {
    format!(
        "pass finished: {} pages listed, {} unchanged ({} of them under a new uuid), {} written, {} removed, {} failed; {} chunks embedded, {} reused, {} refused by the model; sweep: {} pages read, {} differed, {} not read in time",
        report.pages_listed,
        report.pages_unchanged,
        report.pages_rekeyed,
        report.pages_written,
        report.pages_removed,
        report.pages_failed,
        report.chunks_embedded,
        report.chunks_reused,
        report.chunks_skipped,
        report.sweep_read,
        report.sweep_differed,
        report.sweep_unread
    )
}

/// The boot to the end of its first pass, with the writer that ran it. `report` is `None` when the pass stopped early (and the writer is
/// still the index's: a later pass finishes the work).
struct Booted<E: Embedder> {
    reconciler: Reconciler<E>,
    report: Option<PassReport>,
}

/// The boot: everything up to and including the first pass. `keeping` says a loop follows ([`keep_with`]), so a pass that stopped early does not
/// end the writer: it holds the lease and the next interval's pass tries again. A writer that loses its lease to another process while the boot's pass
/// runs goes back to waiting for it ([`step_aside`]), as one displaced later does (#826). `displaced` says it already is one: the loop starts in the
/// waiting state, the lease having been lost after an earlier boot. `None` when nothing is kept: the boot ended in [`Unavailable`], or the writer lost
/// its file, or (with nothing following, `keeping` false) its lease. `model` carries the embedder from one call to the next, and every open but the
/// process's first checks it, as the module documentation says.
async fn start<E: Embedder + Send + Sync>(model: &mut Model<E>, setup: &Setup, status: &Arc<StatusCell>, keeping: bool, displaced: bool) -> Option<Booted<E>> {
    let mut rebuilds_left = setup.start.rebuilds;
    let mut waiting = displaced;
    // Whether the wait is in a stretch in which LogSeq did not say which graph is open: one line on stderr for the stretch, not one per try.
    let mut logseq_missing = false;
    loop {
        // A server that waits, or that has opened the index before and is kept running, does not give up on what may pass.
        let patient = waiting || (keeping && !model.just_connected);
        let graph = match open_graph(setup, !patient).await {
            Ok(graph) => {
                logseq_missing = false;
                graph
            }
            // A waiting server has been ranking from the index another process keeps; LogSeq going away for a while, or answering `null`
            // while a graph is switched, is no reason to stop waiting for the lease or to stop using that index. The next try asks again.
            Err(_) if patient => {
                if !std::mem::replace(&mut logseq_missing, true) {
                    let goes_on = if waiting { "keeps reading the index and tries again for the lease later" } else { "tries to build the index again later" };
                    eprintln!("semantic index: LogSeq did not say which graph is open, so this server {goes_on}");
                }
                tokio::time::sleep(setup.start.lease_poll).await;
                continue;
            }
            Err(reason) => return unavailable(status, reason),
        };
        let path = match index_path(&setup.config_path, setup.repository_root.as_deref(), Path::new(&graph)) {
            Ok(path) => path,
            Err(error) => {
                eprintln!("semantic index: not started: {error}");
                return unavailable(status, Unavailable::Index);
            }
        };
        let graph = match GraphId::parse(&graph) {
            Ok(graph) => graph,
            Err(error) => {
                eprintln!("semantic index: not started: {error}");
                return unavailable(status, Unavailable::GraphUnknown);
            }
        };
        // Where a search reads the index from (#789): the place and the graph it is for, which it can't ask LogSeq for without a call of its own.
        status.publish_site(IndexSite { path: path.clone(), graph: graph.clone() });
        if !model.just_connected {
            let seen = match inspect_index(path.clone(), setup.writer).await {
                Ok(seen) if seen.lease_held => {
                    wait_as_reader(status, &mut waiting);
                    if let Err(error) = model.follow(&seen, status, setup.start.lease_poll, setup.start.refresh).await {
                        if let Some(line) = model.failed(&error) {
                            eprintln!("{line}");
                        }
                    }
                    tokio::time::sleep(setup.start.lease_poll).await;
                    continue;
                }
                Err(StoreError::Busy) if patient => {
                    tokio::time::sleep(setup.start.lease_poll).await;
                    continue;
                }
                Ok(seen) => seen,
                // It could not be told: the open below is the authority on the file and says what is wrong with it.
                Err(_) => Inspection::default(),
            };
            // The passes before this rebuild stopped at another graph, so it does too. A server that waited takes the graph that is open.
            if !waiting && model.rebuild_for.as_ref().is_some_and(|wanted| *wanted != graph) {
                if let Some(line) = model.say(OTHER_GRAPH.to_owned()) {
                    eprintln!("{line}");
                }
                tokio::time::sleep(setup.start.lease_poll).await;
                continue;
            }
            let index = seen.digest.as_deref();
            if let Some(left) = model.held_back(index) {
                wait_out(&path, setup, left).await;
                continue;
            }
            if let Err(error) = model.check(status).await {
                if let Some(line) = model.failed(&error) {
                    eprintln!("{line}");
                }
                if !keeping {
                    return unavailable(status, Unavailable::Embedder);
                }
                let soon = if waiting { setup.start.lease_poll } else { setup.start.refresh };
                let wait = model.hold_back(index, &error, soon, setup.start.refresh);
                wait_out(&path, setup, wait).await;
                continue;
            }
        }
        model.just_connected = false;
        let manifest = Manifest { embedder: model.embedder.identity(), chunker_version: CHUNKER_VERSION, graph };
        let (writer, outcome) = match open_writer(path, manifest, setup.writer).await {
            Ok(opened) => opened,
            Err(StoreError::LeaseHeld) => {
                wait_as_reader(status, &mut waiting);
                // Nothing is asked of LogSeq or the embedder while waiting. The loop asks LogSeq again which graph is open, so a graph
                // switched in the meantime is the one the lease is taken for.
                tokio::time::sleep(setup.start.lease_poll).await;
                continue;
            }
            // The index file was locked by another connection for the whole busy timeout: while waiting that is a try that did not get
            // in, like a lease that is held. (A boot has no wait to keep, and ends here.)
            Err(StoreError::Busy) if patient => {
                tokio::time::sleep(setup.start.lease_poll).await;
                continue;
            }
            Err(error) => {
                eprintln!("semantic index: not started: {error}");
                return unavailable(status, Unavailable::Index);
            }
        };
        if std::mem::take(&mut waiting) {
            eprintln!("semantic index: the other server process stopped keeping the index, so this one keeps it now");
        }
        match outcome {
            OpenOutcome::Created => eprintln!("semantic index: a new index is built"),
            OpenOutcome::Reused => {}
            OpenOutcome::Rebuilt(RebuildReason::Changed(fields)) => {
                let names: Vec<&str> = fields.iter().map(|field| field.name()).collect();
                eprintln!("semantic index: the index was built for another {}, so it is built again", names.join(", "));
            }
            OpenOutcome::Rebuilt(_) => eprintln!("semantic index: the index has another layout than this build writes, so it is built again"),
        }
        // After a replaced model (#893), what the status counted is of the old model's index: a search ranks the new one, as partial as it is.
        status.update(|s| {
            if s.model_changed {
                *s = IndexStatus { state: State::Indexing, ..IndexStatus::starting() };
            }
        });
        model.settled(status);

        let reconciler = Reconciler::new(writer, Arc::clone(&model.embedder), Arc::clone(&setup.client), setup.settings, Arc::clone(status));
        match reconciler.pass().await {
            Ok(report) => {
                eprintln!("semantic index: {}", pass_summary(&report));
                return Some(Booted { reconciler, report: Some(report) });
            }
            // The file was deleted under the writer, which has said so: the next pass makes it again and builds it from the start.
            Err(Stop::Store(StoreError::FileGone)) if rebuilds_left > 0 => {
                rebuilds_left -= 1;
                drop(reconciler);
            }
            // Another process took the lease while the pass ran: this one reads the index now, and takes the lease again if that one stops (#826).
            // Done here and not left to the loop's first heartbeat, so the status says so at once and not an interval later.
            Err(Stop::Store(StoreError::LeaseLost | StoreError::LeaseHeld)) if keeping => {
                eprintln!("{DISPLACED}");
                drop(reconciler);
                step_aside(setup, status).await;
                waiting = true;
            }
            // A pass that stops (LogSeq or the embedder down, a graph switched) leaves the index as it was, and the writer is still the writer.
            Err(stop) if keeping && !matches!(stop, Stop::Store(StoreError::FileGone)) => {
                eprintln!("semantic index: the pass stopped early, and is tried again at the next refresh: {stop}");
                return Some(Booted { reconciler, report: None });
            }
            Err(stop) => {
                eprintln!("semantic index: the pass stopped early, and is finished on the next boot: {stop}");
                return None;
            }
        }
    }
}

fn unavailable<T>(status: &StatusCell, reason: Unavailable) -> Option<T> {
    status.update(|s| s.state = State::Unavailable(reason));
    None
}

/// The open graph's directory, asked of LogSeq with the retries of [`Start`]: LogSeq may be starting too. `report` is whether a failure
/// is said on stderr: a waiting server (which says it once itself) passes `false`, so a LogSeq that is down is not a line per try.
async fn open_graph(setup: &Setup, report: bool) -> Result<String, Unavailable> {
    let mut attempt = 1;
    loop {
        let failure = match setup.client.call_api("logseq.App.getCurrentGraph", &[]).await {
            Ok(answer) => match current_graph(&answer) {
                Ok(Some(graph)) => match graph.id() {
                    Some(id) => return Ok(id.to_owned()),
                    None => {
                        if report {
                            eprintln!("semantic index: not started: {}", Unavailable::GraphUnknown);
                        }
                        return Err(Unavailable::GraphUnknown);
                    }
                },
                // `null`: no graph is open (yet).
                Ok(None) => None,
                Err(error) => {
                    if report {
                        eprintln!("semantic index: not started: LogSeq answered {} in a shape this server can't read ({}: {})", error.method, error.path, error.problem);
                    }
                    return Err(Unavailable::LogSeq);
                }
            },
            Err(error) => Some(LogseqFailure::of(&error)),
        };
        if attempt >= setup.start.attempts || failure.is_some_and(|failure| !failure.may_pass()) {
            if report {
                match failure {
                    Some(failure) => eprintln!("semantic index: not started: {failure}"),
                    None => eprintln!("semantic index: not started: {}", Unavailable::GraphUnknown),
                }
            }
            return Err(if failure.is_some() { Unavailable::LogSeq } else { Unavailable::GraphUnknown });
        }
        tokio::time::sleep(setup.start.wait(attempt)).await;
        attempt += 1;
    }
}

/// Sleep for `wait` in steps of [`Start::lease_poll`], reading the index file after each and asking nobody anything. Returns early when another
/// server has the lease, so a server that let it go sees that one's rebuild within a poll.
async fn wait_out(path: &IndexPath, setup: &Setup, wait: Duration) {
    let until = Instant::now() + wait;
    // A test's poll may be zero, which would read the file in a tight loop.
    let step = setup.start.lease_poll.max(Duration::from_millis(1));
    loop {
        tokio::time::sleep(until.saturating_duration_since(Instant::now()).min(step)).await;
        if Instant::now() >= until || inspect_index(path.clone(), setup.writer).await.is_ok_and(|seen| seen.lease_held) {
            return;
        }
    }
}

/// [`inspect`] on the blocking pool, as the file waits on the file system and on SQLite.
async fn inspect_index(path: IndexPath, options: WriterOptions) -> Result<Inspection, StoreError> {
    tokio::task::spawn_blocking(move || inspect(&path, options.clock.now_ms(), options.busy_timeout))
        .await
        .map_err(|_| StoreError::Internal("reading the semantic index panicked"))?
}

/// Opening the index waits on the file system and on SQLite, so it is not done on the runtime's thread.
async fn open_writer(path: IndexPath, manifest: Manifest, options: WriterOptions) -> Result<(IndexWriter, OpenOutcome), StoreError> {
    tokio::task::spawn_blocking(move || IndexWriter::open(&path, &manifest, &options))
        .await
        .map_err(|_| StoreError::Internal("opening the semantic index panicked"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::embedder::FakeEmbedder;
    use crate::semantic::reconcile::LogseqFailure;
    use std::num::NonZeroUsize;

    #[test]
    fn a_pass_that_found_nothing_is_not_worth_a_line_and_each_thing_it_may_have_done_is() {
        let quiet = PassReport { pages_listed: 30, pages_unchanged: 30, sweep_read: 20, chunks_reused: 5, ..PassReport::default() };
        assert!(!worth_a_line(&PassReport::default()));
        assert!(!worth_a_line(&quiet), "pages listed, unchanged and read by the sweep without a difference are the common pass");
        let each: [(&str, PassReport); 6] = [
            ("written", PassReport { pages_written: 1, ..quiet.clone() }),
            ("removed", PassReport { pages_removed: 1, ..quiet.clone() }),
            ("rekeyed", PassReport { pages_rekeyed: 1, ..quiet.clone() }),
            ("sweep differed", PassReport { sweep_differed: 1, ..quiet.clone() }),
            ("failed", PassReport { pages_failed: 1, ..quiet.clone() }),
            ("sweep unread", PassReport { sweep_unread: 1, ..quiet.clone() }),
        ];
        for (what, report) in each {
            assert!(worth_a_line(&report), "{what}");
        }
    }

    #[test]
    fn a_stretch_of_stopped_passes_is_said_once_and_its_end_once() {
        let down = Stop::Logseq(LogseqFailure::NotRunning);
        let mut stretch = Stretch::default();
        assert_eq!(stretch.finished(), None, "a pass that finishes with nothing stopped before it says nothing here");
        let first = stretch.stopped(&down).expect("the first stop of a stretch is said");
        assert!(first.starts_with("semantic index: a refresh stopped early") && first.contains("LogSeq is not reachable"), "{first}");
        for _ in 0..5 {
            assert_eq!(stretch.stopped(&down), None, "the same stop at the next intervals is not said again");
        }
        let other = stretch.stopped(&Stop::GraphChanged).expect("another reason in the same stretch is a new fact");
        assert!(other.contains("another graph open"), "{other}");
        assert_eq!(stretch.stopped(&Stop::GraphChanged), None);
        assert_eq!(stretch.finished().as_deref(), Some("semantic index: the refresh works again"));
        assert_eq!(stretch.finished(), None, "the end is said once");
        assert!(stretch.stopped(&down).is_some(), "a new stretch is said again");
    }

    // ---- what a waiting server makes of the index it sees (#893) ----

    fn model() -> Model<FakeEmbedder> {
        Model::new(Arc::new(FakeEmbedder::new(NonZeroUsize::new(8).unwrap())))
    }

    fn seen(digest: &str) -> Inspection {
        Inspection { lease_held: true, digest: Some(digest.to_owned()) }
    }

    const HOUR: Duration = Duration::from_secs(3_600);

    async fn follow(model: &mut Model<FakeEmbedder>, status: &StatusCell, digest: &str, refresh: Duration) {
        model.follow(&seen(digest), status, Duration::ZERO, refresh).await.unwrap();
    }

    #[test]
    fn a_replaced_model_is_said_once_until_the_index_is_open_for_the_new_one() {
        let (mut model, status) = (model(), StatusCell::new());
        assert_eq!(model.replaced(&status), Some("semantic index: the embedding model changed, so the index is being rebuilt"));
        assert!(status.snapshot().model_changed);
        assert_eq!(model.replaced(&status), None, "the same change is not said again");
        model.settled(&status);
        assert!(!status.snapshot().model_changed);
        assert_eq!(status.model(), Some(model.embedder.identity()), "handed over");
        assert!(model.replaced(&status).is_some(), "another change is said");
    }

    #[tokio::test]
    async fn an_index_of_an_older_digest_than_a_current_embedder_is_asked_about_once_an_interval() {
        // The keeper has not found the change yet, and this server started after it.
        let (mut model, status) = (model(), StatusCell::new());
        let ours = model.embedder.identity().digest.clone();
        follow(&mut model, &status, "an older digest", HOUR).await;
        assert!(!status.snapshot().model_changed, "the model of this server is the current one");
        assert_eq!(status.model(), None, "nothing to hand over");
        // The older model is put back. Within the interval nothing is asked, so it is not seen.
        model.embedder.change_digest("an older digest");
        follow(&mut model, &status, "an older digest", HOUR).await;
        assert_eq!(model.embedder.identity().digest, ours);
    }

    #[tokio::test]
    async fn a_model_put_back_under_a_server_that_waits_is_seen_once_the_interval_is_over() {
        let (mut model, status) = (model(), StatusCell::new());
        follow(&mut model, &status, "an older digest", Duration::ZERO).await;
        model.embedder.change_digest("an older digest");
        follow(&mut model, &status, "an older digest", Duration::ZERO).await;
        assert!(!status.snapshot().model_changed);
        assert_eq!(model.embedder.identity().digest, "an older digest");
        assert_eq!(status.model(), Some(model.embedder.identity()), "handed over, so a search drops the model it connected to");
    }

    #[tokio::test]
    async fn a_stale_embedder_asks_the_endpoint_about_an_index_of_its_own_digest_and_waits_for_the_new_index() {
        // This server found the change and could not connect the new model, and another process holds the lease with the old index.
        let (mut model, status) = (model(), StatusCell::new());
        let ours = model.embedder.identity().digest.clone();
        model.replaced(&status);
        model.embedder.change_digest("a newer digest");
        follow(&mut model, &status, &ours, HOUR).await;
        assert!(status.snapshot().model_changed, "the old model is not back: a search waits for the new index");
        assert_eq!(model.embedder.identity().digest, "a newer digest");
        assert_eq!(status.model(), None);
        follow(&mut model, &status, "a newer digest", HOUR).await;
        assert!(!status.snapshot().model_changed);
        assert_eq!(status.model(), Some(model.embedder.identity()));
    }

    #[test]
    fn a_failure_that_cannot_pass_holds_the_next_check_back_for_the_interval_and_only_for_that_index() {
        let mut model = model();
        let poll = Duration::from_secs(15);
        let may_pass = EmbedError::Transient("down".to_owned());
        assert_eq!(model.hold_back(Some("a"), &may_pass, poll, HOUR), poll);
        assert_eq!(model.hold_back(Some("a"), &EmbedError::RateLimited { retry_after: None }, poll, HOUR), poll);
        assert_eq!(model.hold_back(Some("a"), &EmbedError::Permanent("no".to_owned()), poll, HOUR), HOUR);
        assert!(model.held_back(Some("a")).is_some_and(|left| left > poll));
        assert_eq!(model.held_back(Some("b")), None, "another index is news: ask at once");
        assert_eq!(model.held_back(None), None);
    }

    #[test]
    fn a_failed_check_is_said_again_only_when_its_reason_changes() {
        let mut model = model();
        let down = EmbedError::Transient("down".to_owned());
        assert!(model.failed(&down).is_some());
        assert_eq!(model.failed(&down), None);
        assert!(model.failed(&EmbedError::Permanent("another length".to_owned())).is_some_and(|line| line.contains("another length")));
    }
}
