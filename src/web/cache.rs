//! In-memory article cache with single-flight generation.
//!
//! Finished articles are keyed by normalized video ID, model ID, and requested language option
//! (original caption code or destination language tag) and served for the life of the process.
//! Each `(video_id, model, language)` tuple is its own cache key, so one model or requested
//! language never serves another's article. A request for a key that is already generating joins
//! that run instead of starting a second one. Failures and cancellations are never cached: the
//! entry is dropped so the next request retries.
//!
//! Cancellation is cooperative. The cache owns a [`CancelToken`] per in-flight run and passes it
//! to the pipeline; a cancel signals the token without dropping the task, so blocking `yt-dlp`
//! work finishes and LLM requests are dropped by the pipeline itself. The task removes its
//! in-flight entry when it ends, so requests arriving during cancellation join the ending run.
//!
//! The store is bounded by a fixed capacity of finished articles counted per cache key. When it
//! is full the oldest finished key is evicted first (insertion order, not access order); in-flight
//! runs are tracked separately and bounded only by how many distinct keys are generating at once.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{mpsc, watch};

use crate::CancelToken;
use crate::article::{Article, Usage};
use crate::error::{Error, Result};
use crate::events::{Event, EventSender, Stage};

/// Finished `(video_id, model, language)` articles kept in memory before the oldest is evicted.
pub const DEFAULT_CAPACITY: usize = 256;

/// The cache key: the normalized video ID, the model ID, and the requested language option
/// (original caption code or destination language tag) that wrote the article.
pub type CacheKey = (String, String, String);

/// Process-wide totals accumulated across completed generations in this process.
///
/// Shared between `AppState` (which renders the header) and the cache (which updates it once per
/// new generation; cached replays never add again). Once any generation in the session has an
/// unknown cost, the session cost stays unknown rather than showing a partial subset of the
/// session's articles.
#[derive(Clone, Default)]
pub struct SessionTotals {
    inner: Arc<Mutex<SessionState>>,
}

#[derive(Default)]
struct SessionState {
    usage: Usage,
    has_unpriced: bool,
}

impl SessionTotals {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SessionState::default())),
        }
    }

    /// Current totals. Tokens always sum; cost is `None` once any article had unknown cost, or
    /// while no priced article has joined yet.
    pub fn snapshot(&self) -> Usage {
        let state = lock(&self.inner);
        let mut usage = state.usage;
        if state.has_unpriced {
            usage.cost_usd = None;
        }
        usage
    }

    /// Add one completed generation's usage. Tokens always add. A priced article sets the cost
    /// when the session has none yet and adds to it otherwise; an unpriced article marks the
    /// session cost unknown from then on.
    pub fn add(&self, usage: &Usage) {
        let mut state = lock(&self.inner);
        state.usage.prompt_tokens = state
            .usage
            .prompt_tokens
            .saturating_add(usage.prompt_tokens);
        state.usage.completion_tokens = state
            .usage
            .completion_tokens
            .saturating_add(usage.completion_tokens);
        state.usage.cached_tokens = state
            .usage
            .cached_tokens
            .saturating_add(usage.cached_tokens);
        state.usage.reasoning_tokens = state
            .usage
            .reasoning_tokens
            .saturating_add(usage.reasoning_tokens);
        match usage.cost_usd {
            Some(cost) => {
                state.usage.cost_usd = Some(state.usage.cost_usd.unwrap_or(0.0) + cost);
            }
            None => state.has_unpriced = true,
        }
    }
}

/// A store of finished articles plus the generation in flight for each cache key.
#[derive(Clone)]
pub struct ArticleCache {
    inner: Arc<Mutex<CacheInner>>,
}

struct CacheInner {
    capacity: usize,
    ready: HashMap<CacheKey, Arc<Article>>,
    ready_order: VecDeque<CacheKey>,
    in_flight: HashMap<CacheKey, InFlight>,
}

struct InFlight {
    generation: Arc<Generation>,
    cancel: CancelToken,
    is_cancelled: bool,
}

impl ArticleCache {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(CacheInner {
                capacity,
                ready: HashMap::new(),
                ready_order: VecDeque::new(),
                in_flight: HashMap::new(),
            })),
        }
    }

    /// Return the finished article for `(video_id, model)` with no language override.
    ///
    /// `video_id` must already be the normalized ID; that keeps two spellings of the same video
    /// on one entry without parsing the input here.
    pub fn cached(&self, video_id: &str, model: &str) -> Option<Arc<Article>> {
        self.cached_for(video_id, model, "")
    }

    /// Return the finished article for `(video_id, model, language)` if it is cached.
    ///
    /// `language` is the requested language option: an original caption code or a destination
    /// language tag. An empty value means no override.
    pub fn cached_for(&self, video_id: &str, model: &str, language: &str) -> Option<Arc<Article>> {
        let key = cache_key(video_id, model, language);
        lock(&self.inner).ready.get(&key).cloned()
    }

    /// Subscribe to a `(video_id, model)` key's events with no language override.
    pub fn stream<G, Fut>(&self, video_id: &str, model: &str, generate: G) -> EventStream
    where
        G: FnOnce(EventSender) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Article>> + Send + 'static,
    {
        self.stream_with_language(video_id, model, "", generate)
    }

    /// Subscribe to a `(video_id, model, language)` key's events, starting generation only if no
    /// run is active. `language` is the requested language option: an original caption code or a
    /// destination language tag.
    pub fn stream_with_language<G, Fut>(
        &self,
        video_id: &str,
        model: &str,
        language: &str,
        generate: G,
    ) -> EventStream
    where
        G: FnOnce(EventSender) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Article>> + Send + 'static,
    {
        self.stream_with_session_and_language(
            video_id,
            model,
            language,
            generate,
            SessionTotals::new(),
        )
    }

    /// Like [`ArticleCache::stream`], but completion updates the given process-wide session totals.
    ///
    /// A cached replay reports the article's stored usage and the session's current totals without
    /// adding to them, so refreshing a cached page never double counts.
    pub fn stream_with_session<G, Fut>(
        &self,
        video_id: &str,
        model: &str,
        generate: G,
        session: SessionTotals,
    ) -> EventStream
    where
        G: FnOnce(EventSender) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Article>> + Send + 'static,
    {
        self.stream_with_session_and_language(video_id, model, "", generate, session)
    }

    /// Subscribe to a `(video_id, model, language)` key's events with process-wide session
    /// totals.
    ///
    /// A finished key replays its events from the matching cached article without generating
    /// again, and a key already generating joins the existing run. `generate` is only called for
    /// a key with no cached article and no in-flight run. The closure receives no cancellation
    /// token; use [`ArticleCache::stream_with_session_language_and_cancel`] to make a run
    /// cooperatively cancellable.
    pub fn stream_with_session_and_language<G, Fut>(
        &self,
        video_id: &str,
        model: &str,
        language: &str,
        generate: G,
        session: SessionTotals,
    ) -> EventStream
    where
        G: FnOnce(EventSender) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Article>> + Send + 'static,
    {
        self.stream_with_session_language_and_cancel(
            video_id,
            model,
            language,
            move |sender, _cancel| generate(sender),
            session,
        )
    }

    /// Subscribe to a `(video_id, model, language)` key's events with process-wide session totals
    /// and cooperative cancellation.
    ///
    /// A finished key replays its events from the cached article without generating again, and a
    /// key already generating, including one already marked for cancellation, joins that run.
    /// `generate` receives the cache's cancellation token only when it starts a new run; it must
    /// hand the token to the pipeline so cancellation drops in-flight LLM work and returns
    /// [`Error::Cancelled`].
    pub fn stream_with_session_language_and_cancel<G, Fut>(
        &self,
        video_id: &str,
        model: &str,
        language: &str,
        generate: G,
        session: SessionTotals,
    ) -> EventStream
    where
        G: FnOnce(EventSender, CancelToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Article>> + Send + 'static,
    {
        let key = cache_key(video_id, model, language);
        let (generation, cancel) = {
            let mut inner = lock(&self.inner);
            if let Some(article) = inner.ready.get(&key).cloned() {
                return EventStream::new(Arc::new(Generation::from_events(events_for_article(
                    &article,
                    session.snapshot(),
                ))));
            }
            if let Some(running) = inner.in_flight.get(&key) {
                return EventStream::new(running.generation.clone());
            }
            let generation = Arc::new(Generation::new());
            let cancel = CancelToken::new();
            inner.in_flight.insert(
                key.clone(),
                InFlight {
                    generation: generation.clone(),
                    cancel: cancel.clone(),
                    is_cancelled: false,
                },
            );
            (generation, cancel)
        };

        spawn_generation(
            self.inner.clone(),
            key,
            generation.clone(),
            generate,
            session,
            cancel,
        );
        EventStream::new(generation)
    }

    /// Cancel the in-flight generation for `(video_id, model, language)`, if one is running.
    ///
    /// Returns true only for the first cancel signal on a running generation; a repeated call
    /// while the same run is still tracked returns false. The token is signalled cooperatively
    /// and the in-flight entry stays until the generation task ends, so new subscribers join the
    /// ending run. Subscribers see one `error` event with `Generation cancelled.` once the
    /// pipeline returns [`Error::Cancelled`].
    pub fn cancel(&self, video_id: &str, model: &str, language: &str) -> bool {
        let key = cache_key(video_id, model, language);
        let mut inner = lock(&self.inner);
        let Some(in_flight) = inner.in_flight.get_mut(&key) else {
            return false;
        };
        if in_flight.is_cancelled {
            return false;
        }
        in_flight.is_cancelled = true;
        in_flight.cancel.cancel();
        true
    }
}

fn cache_key(video_id: &str, model: &str, language: &str) -> CacheKey {
    (video_id.to_owned(), model.to_owned(), language.to_owned())
}

impl Default for ArticleCache {
    fn default() -> Self {
        Self::new()
    }
}

fn spawn_generation<G, Fut>(
    inner: Arc<Mutex<CacheInner>>,
    key: CacheKey,
    generation: Arc<Generation>,
    generate: G,
    session: SessionTotals,
    cancel: CancelToken,
) where
    G: FnOnce(EventSender, CancelToken) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Article>> + Send + 'static,
{
    tokio::spawn(async move {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let task = tokio::spawn(generate(sender, cancel.clone()));
        let mut held_terminal: Option<Event> = None;

        while let Some(event) = receiver.recv().await {
            if event.is_terminal() {
                held_terminal = Some(event);
            } else {
                generation.push(event);
            }
        }

        // Publish the terminal event only after the cache bookkeeping below, so a subscriber
        // that sees `done` can already read the cached article, and a subscriber that sees
        // `error` never joins a run that is about to be dropped.
        match task.await {
            Ok(Ok(_)) if cancel.is_cancelled() => {
                remove_in_flight(&inner, &key, &generation);
                generation.push(cancelled_event());
            }
            Ok(Ok(article)) => {
                let usage = article.usage;
                session.add(&usage);
                let session_total = session.snapshot();
                lock(&inner).insert_ready(&key, &generation, Arc::new(article));
                generation.push(Event::Done {
                    usage,
                    session: session_total,
                });
            }
            Ok(Err(error)) => {
                remove_in_flight(&inner, &key, &generation);
                generation.push(failure_event(held_terminal, error.browser_message()));
            }
            Err(join) => {
                remove_in_flight(&inner, &key, &generation);
                // A panic payload can carry arbitrary text, so it stays in the server log. The
                // browser gets a fixed sentence that names nothing from the failing task.
                eprintln!(
                    "readyourvid: generation task for `{}` with model `{}` stopped unexpectedly: {join}",
                    key.0, key.1
                );
                generation.push(Event::Error {
                    message: "the generation task stopped unexpectedly".to_owned(),
                });
            }
        }
    });
}

fn cancelled_event() -> Event {
    Event::Error {
        message: Error::Cancelled.browser_message(),
    }
}

fn remove_in_flight(inner: &Arc<Mutex<CacheInner>>, key: &CacheKey, generation: &Arc<Generation>) {
    let mut inner = lock(inner);
    if inner
        .in_flight
        .get(key)
        .is_some_and(|entry| Arc::ptr_eq(&entry.generation, generation))
    {
        inner.in_flight.remove(key);
    }
}

/// Prefer the error event the generator already sent, otherwise build one from the returned error.
fn failure_event(held_terminal: Option<Event>, message: String) -> Event {
    match held_terminal {
        Some(event @ Event::Error { .. }) => event,
        _ => Event::Error { message },
    }
}

impl CacheInner {
    fn insert_ready(
        &mut self,
        key: &CacheKey,
        generation: &Arc<Generation>,
        article: Arc<Article>,
    ) {
        if self
            .in_flight
            .get(key)
            .is_some_and(|entry| Arc::ptr_eq(&entry.generation, generation))
        {
            self.in_flight.remove(key);
        }
        if self.ready.insert(key.clone(), article).is_none() {
            self.ready_order.push_back(key.clone());
        }
        while self.ready_order.len() > self.capacity {
            if let Some(oldest) = self.ready_order.pop_front() {
                self.ready.remove(&oldest);
            }
        }
    }
}

/// Events replayed for an article that was already generated, without a new generation.
///
/// The replay mirrors the stage sequence a live run emits, so a client that only joins a
/// finished video still walks the same step list. It arrives as one burst; there is no work left
/// to pace it against.
fn events_for_article(article: &Article, session: Usage) -> Vec<Event> {
    let total = article.sections.len();
    let mut events = Vec::with_capacity(total + 9);
    events.push(stage(Stage::ReadingTranscript));
    events.push(stage(Stage::ProposingStructure));
    events.push(stage(Stage::Summarising));
    events.push(Event::Summary {
        summary: article.summary.summary.clone(),
    });
    events.push(stage(Stage::KeyPoints));
    events.push(Event::KeyPoints {
        key_points: article.summary.key_points.clone(),
    });
    events.push(stage(Stage::WritingSections));
    for (index, section) in article.sections.iter().enumerate() {
        events.push(Event::Section {
            index: index + 1,
            total,
            title: section.section.title.clone(),
            start: section.section.start,
            end: section.section.end,
            prose: section.prose.clone(),
        });
    }
    events.push(stage(Stage::Ready));
    events.push(Event::Done {
        usage: article.usage,
        session,
    });
    events
}

fn stage(stage: Stage) -> Event {
    Event::Stage { stage }
}

/// One in-flight (or replayed) generation with its event log and a change signal.
struct Generation {
    state: Mutex<GenerationState>,
    revision: watch::Sender<u64>,
}

struct GenerationState {
    events: Vec<Event>,
    finished: bool,
}

impl Generation {
    fn new() -> Self {
        let (revision, _) = watch::channel(0_u64);
        Self {
            state: Mutex::new(GenerationState {
                events: Vec::new(),
                finished: false,
            }),
            revision,
        }
    }

    fn from_events(events: Vec<Event>) -> Self {
        let finished = events.last().is_some_and(Event::is_terminal);
        let (revision, _) = watch::channel(0_u64);
        Self {
            state: Mutex::new(GenerationState { events, finished }),
            revision,
        }
    }

    fn push(&self, event: Event) {
        let mut state = lock(&self.state);
        if state.finished {
            return;
        }
        let is_terminal = event.is_terminal();
        state.events.push(event);
        if is_terminal {
            state.finished = true;
        }
        drop(state);
        self.bump();
    }

    fn bump(&self) {
        self.revision
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
}

/// A live or replayed sequence of events for one `(video_id, model, language)` key.
///
/// Cancellation is cooperative: a cancelled run ends through the pipeline's terminal
/// `Generation cancelled.` error event instead of being aborted mid-task.
pub struct EventStream {
    generation: Arc<Generation>,
    revision: watch::Receiver<u64>,
    index: usize,
}

impl EventStream {
    fn new(generation: Arc<Generation>) -> Self {
        let revision = generation.revision.subscribe();
        Self {
            generation,
            revision,
            index: 0,
        }
    }

    /// Return the next event, or `None` once the terminal event has been consumed.
    pub async fn next_async(&mut self) -> Option<Event> {
        loop {
            {
                let state = lock(&self.generation.state);
                if let Some(event) = state.events.get(self.index) {
                    self.index += 1;
                    return Some(event.clone());
                }
                if state.finished {
                    return None;
                }
            }

            if self.revision.changed().await.is_err() {
                let state = lock(&self.generation.state);
                return state.events.get(self.index).cloned();
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
