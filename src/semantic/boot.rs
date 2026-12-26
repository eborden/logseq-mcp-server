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
//! 2. Has the digest changed? One `GET /api/tags`. If so, connect the new model ([`Embedder::reconnect`]) and hand it to the searches
//!    ([`StatusCell::publish_model`]).
//! 3. Open the writer for that identity. The store empties an index built for another one, and the pass builds it.
//!
//! A check or a connect that fails leaves the index as it is and is tried again after [`Start::refresh`] ([`Start::lease_poll`] for a server that
//! waits), never read as "unchanged". From the time the change is found until the index of the new model can be opened, the status says so
//! ([`IndexStatus::model_changed`]) and a search asks the embedder nothing. A waiting server runs no pass: it sees from the file that the index is now
//! built for another digest than its own, asks the endpoint once for it, and hands the model it then has to the searches.
//!
//! A pass starts on boot, when a waiting server takes over the lease (step 5, a displaced writer included), and every [`Start::refresh`] after that by the server that
//! keeps the lease ([`keep_with`]). There is no watcher of the graph. [`run_with`] is the boot alone, to the end of its first pass; a lease lost in that pass ends it (nothing follows to wait in), as the status says
//! ([`Unavailable::WriterStopped`]), where [`keep_with`] waits.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::client::LogseqClient;
use crate::dates::Clock;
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
        match refreshing(&booted.reconciler, setup).await {
            // The index file was deleted under the writer while it slept or on a later pass: the boot runs again, as it does when the file goes
            // during the first pass, so it asks LogSeq which graph is open **now** and builds the index for that one (a graph switched in the
            // meantime is the one it is made for), at most once per interval since the writer sleeps first. The writer is let go first, so the new
            // one can take the lease.
            Ended::FileGone if setup.start.rebuilds > 0 => {}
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
                if let Some(line) = model.replaced(status, setup.writer.clock.now_ms()) {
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

/// What the background task knows of the embedding model across the writers it opens and the waits between them (#893).
struct Model<E> {
    embedder: Arc<E>,
    /// True until the first open: the connect has just read the digest, so that open does not ask again.
    just_connected: bool,
    /// When `embedder` was found to be of a model the endpoint no longer has (by the lease's clock), until it is reconnected or found current.
    replaced_since: Option<i64>,
    /// The digest of the index a waiting server last asked the endpoint about, so that it asks once for an index.
    asked_for: Option<String>,
    /// [`REPLACED`] was said, and the index is not open for the new model yet.
    said_replaced: bool,
    /// A check that failed was said, and none has worked since.
    said_failed: bool,
}

impl<E: Embedder + Send + Sync> Model<E> {
    fn new(embedder: Arc<E>) -> Model<E> {
        Model { embedder, just_connected: true, replaced_since: None, asked_for: None, said_replaced: false, said_failed: false }
    }

    /// `embedder` is of a model the endpoint no longer has: searches stop asking it. The line to say, once per change.
    fn replaced(&mut self, status: &StatusCell, now_ms: i64) -> Option<&'static str> {
        status.update(|s| s.model_changed = true);
        self.replaced_since.get_or_insert(now_ms);
        (!std::mem::replace(&mut self.said_replaced, true)).then_some(REPLACED)
    }

    /// A change was found and is over: hand the searches the model this server now has, so one that connected while the endpoint had another
    /// (before the change was found, when the model was put back) does not keep that one.
    fn hand_over(&mut self, status: &StatusCell) {
        if self.replaced_since.take().is_some() {
            status.publish_model(self.embedder.identity());
        }
    }

    /// `embedder` and the index go together: searches may use it.
    fn settled(&mut self, status: &StatusCell) {
        (self.replaced_since, self.said_replaced, self.said_failed) = (None, false, false);
        status.update(|s| s.model_changed = false);
    }

    /// Ask the endpoint for the model's digest, once, and if it is another than `embedder`'s connect the new model. After a change the searches are
    /// handed the model.
    /// A failure leaves `embedder` as it was and is returned (BR-0003): it is never read as "unchanged".
    async fn check(&mut self, status: &StatusCell, clock: Clock) -> Result<(), EmbedError> {
        let digest = self.embedder.current_digest().await?;
        if digest != self.embedder.identity().digest {
            if let Some(line) = self.replaced(status, clock.now_ms()) {
                eprintln!("{line}");
            }
            self.embedder = Arc::new(self.embedder.reconnect(digest).await?);
        }
        self.hand_over(status);
        self.said_failed = false;
        Ok(())
    }

    /// What a server that waits for the lease makes of the index another process keeps, as `seen` in the file. It asks the endpoint nothing
    /// unless the index is built for another digest than its own, and then once for that digest (again only after a failure).
    async fn follow(&mut self, seen: &Inspection, status: &StatusCell, clock: Clock) -> Result<(), EmbedError> {
        let Some(index) = &seen.digest else { return Ok(()) };
        if *index == self.embedder.identity().digest {
            self.asked_for = None;
            // A server that found the model replaced and has not connected the new one keeps saying so until the keeper has finished a pass
            // since: a pass checks the digest first, so the old model is back.
            if self.replaced_since.is_none_or(|since| seen.last_reconciled_ms.is_some_and(|at| at > since)) {
                self.hand_over(status);
                self.settled(status);
            }
        } else if self.asked_for.as_ref() != Some(index) {
            status.update(|s| s.model_changed = true);
            self.check(status, clock).await?;
            self.asked_for = Some(index.clone());
            self.settled(status);
        }
        Ok(())
    }

    /// The line for a check or a connect that failed, said once until one works. The error is fixed text (no model, endpoint or graph data).
    fn failed(&mut self, error: &EmbedError) -> Option<String> {
        (!std::mem::replace(&mut self.said_failed, true))
            .then(|| format!("semantic index: the embedding model could not be checked: {error}. The index is left as it is, and it is tried again later"))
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
async fn refreshing<E: Embedder + Send + Sync>(reconciler: &Reconciler<E>, setup: &Setup) -> Ended {
    let mut stretch = Stretch::default();
    loop {
        let result = match reconciler.rest(setup.start.refresh).await {
            Ok(()) => reconciler.refresh().await,
            Err(stop) => Err(stop),
        };
        match result {
            Ok(report) => {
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
    let mut check_failed = false;
    loop {
        // A server with an index to come back to does not give up on what may pass.
        let patient = waiting || check_failed || model.replaced_since.is_some();
        let between = if waiting { setup.start.lease_poll } else { setup.start.refresh };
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
                tokio::time::sleep(between).await;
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
            match inspect_index(path.clone(), setup.writer).await {
                Ok(seen) if seen.lease_held => {
                    wait_as_reader(status, &mut waiting);
                    if let Err(error) = model.follow(&seen, status, setup.writer.clock).await {
                        if let Some(line) = model.failed(&error) {
                            eprintln!("{line}");
                        }
                    }
                    tokio::time::sleep(setup.start.lease_poll).await;
                    continue;
                }
                Err(StoreError::Busy) if waiting => {
                    tokio::time::sleep(setup.start.lease_poll).await;
                    continue;
                }
                // Free, or it could not be told: the open below is the authority on the file and says what is wrong with it.
                Ok(_) | Err(_) => {}
            }
            if let Err(error) = model.check(status, setup.writer.clock).await {
                if let Some(line) = model.failed(&error) {
                    eprintln!("{line}");
                }
                if !keeping {
                    return unavailable(status, Unavailable::Embedder);
                }
                check_failed = true;
                tokio::time::sleep(between).await;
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
                tokio::time::sleep(between).await;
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

    fn seen(digest: &str, last_reconciled_ms: Option<i64>) -> Inspection {
        Inspection { lease_held: true, digest: Some(digest.to_owned()), last_reconciled_ms }
    }

    const NOW: Clock = Clock::Fixed(1_000);

    #[test]
    fn a_replaced_model_is_said_once_until_the_index_is_open_for_the_new_one() {
        let (mut model, status) = (model(), StatusCell::new());
        assert_eq!(model.replaced(&status, 1_000), Some("semantic index: the embedding model changed, so the index is being rebuilt"));
        assert!(status.snapshot().model_changed);
        assert_eq!(model.replaced(&status, 2_000), None, "the same change is not said again");
        assert_eq!(model.replaced_since, Some(1_000), "since the first time it was found");
        model.settled(&status);
        assert!(!status.snapshot().model_changed);
        assert!(model.replaced(&status, 3_000).is_some(), "another change is said");
    }

    #[tokio::test]
    async fn an_index_of_an_older_digest_than_a_current_embedder_is_asked_about_once_and_connects_nothing() {
        // The keeper has not found the change yet, and this server started after it.
        let (mut model, status) = (model(), StatusCell::new());
        let ours = model.embedder.identity().digest.clone();
        for _ in 0..3 {
            model.follow(&seen("an older digest", Some(1)), &status, NOW).await.unwrap();
            assert!(!status.snapshot().model_changed, "the model of this server is the current one");
        }
        assert_eq!(model.asked_for.as_deref(), Some("an older digest"));
        assert_eq!(model.embedder.identity().digest, ours);
        assert_eq!(status.model(), None, "nothing to hand over");
    }

    #[tokio::test]
    async fn a_model_that_is_put_back_is_taken_for_current_only_once_the_keeper_has_finished_a_pass_since() {
        // This server found the change and could not connect the new model, and another process holds the lease with the old index.
        let (mut model, status) = (model(), StatusCell::new());
        let ours = model.embedder.identity().digest.clone();
        model.replaced(&status, 1_000);
        for stale in [None, Some(999), Some(1_000)] {
            model.follow(&seen(&ours, stale), &status, NOW).await.unwrap();
            assert!(status.snapshot().model_changed, "{stale:?}: nothing says the old model is back");
        }
        assert_eq!(status.model(), None);
        model.follow(&seen(&ours, Some(1_001)), &status, NOW).await.unwrap();
        assert!(!status.snapshot().model_changed, "the keeper checked the digest before that pass");
        assert_eq!(status.model(), Some(model.embedder.identity()), "handed over, for a search that connected while the other model was there");
    }
}
