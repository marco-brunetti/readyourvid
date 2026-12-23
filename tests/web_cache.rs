//! In-memory article cache: single flight, eviction, and ready replay, without HTTP.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use readyourvid::article::{Article, ArticleSection, CompressionBand, Summary, Usage};
use readyourvid::events::{Event, Stage};
use readyourvid::segment::{Section, SegmentationMode};
use readyourvid::web::cache::{ArticleCache, SessionTotals};
use readyourvid::web::stream::event_name;

fn article(id: &str) -> Article {
    Article {
        title: format!("Title {id}"),
        url: format!("https://www.youtube.com/watch?v={id}"),
        video_id: id.to_owned(),
        language: "en".to_owned(),
        segmentation: SegmentationMode::Proposed,
        prompt_hash: "hash".to_owned(),
        model: "test-model".to_owned(),
        compression_band: CompressionBand::standard(),
        usage: Usage {
            prompt_tokens: 100,
            completion_tokens: 20,
            cached_tokens: 0,
            reasoning_tokens: 0,
            cost_usd: Some(0.01),
        },
        summary: Summary {
            summary: "A summary.".to_owned(),
            key_points: vec!["a point".to_owned()],
        },
        sections: vec![ArticleSection {
            section: Section {
                title: "Part".to_owned(),
                start: 0.0,
                end: 60.0,
            },
            prose: "Prose.".to_owned(),
        }],
    }
}

async fn drain(stream: &mut readyourvid::web::cache::EventStream) -> Vec<Event> {
    let mut events = Vec::new();
    while let Some(event) = stream.next_async().await {
        events.push(event);
    }
    events
}

fn names(events: &[Event]) -> Vec<&'static str> {
    events.iter().map(event_name).collect()
}

fn stages(events: &[Event]) -> Vec<&'static str> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Stage { stage } => Some(match stage {
                Stage::ReadingTranscript => "reading_transcript",
                Stage::ProposingStructure => "proposing_structure",
                Stage::Summarising => "summarising",
                Stage::KeyPoints => "key_points",
                Stage::WritingSections => "writing_sections",
                Stage::Ready => "ready",
            }),
            _ => None,
        })
        .collect()
}

async fn generate(cache: &ArticleCache, id: &str) {
    generate_with_model(cache, id, "test-model").await;
}

async fn generate_with_model(cache: &ArticleCache, id: &str, model: &str) {
    let owned = id.to_owned();
    let mut stream = cache.stream(id, model, move |_| {
        let article = article(&owned);
        async move { Ok(article) }
    });
    while stream.next_async().await.is_some() {}
}

async fn generate_with_language(cache: &ArticleCache, id: &str, model: &str, language: &str) {
    let owned = id.to_owned();
    let mut stream = cache.stream_with_language(id, model, language, move |_| {
        let article = article(&owned);
        async move { Ok(article) }
    });
    while stream.next_async().await.is_some() {}
}

#[tokio::test]
async fn concurrent_streams_share_one_generation() {
    let cache = ArticleCache::new();
    let calls = Arc::new(AtomicUsize::new(0));

    let first_calls = Arc::clone(&calls);
    let mut first = cache.stream("vid", "test-model", move |sender| {
        first_calls.fetch_add(1, Ordering::SeqCst);
        let article = article("vid");
        async move {
            let _ = sender.send(Event::Summary {
                summary: "shared".to_owned(),
            });
            Ok(article)
        }
    });
    let second_calls = Arc::clone(&calls);
    let mut second = cache.stream("vid", "test-model", move |sender| {
        second_calls.fetch_add(1, Ordering::SeqCst);
        let article = article("vid");
        async move {
            let _ = sender.send(Event::Summary {
                summary: "shared".to_owned(),
            });
            Ok(article)
        }
    });

    let (first_events, second_events) = tokio::join!(drain(&mut first), drain(&mut second));

    assert_eq!(calls.load(Ordering::SeqCst), 1, "generation must run once");
    assert_eq!(names(&first_events), vec!["summary", "done"]);
    assert_eq!(names(&second_events), vec!["summary", "done"]);
}

#[tokio::test]
async fn the_oldest_finished_article_is_evicted_at_capacity() {
    let cache = ArticleCache::with_capacity(2);

    generate(&cache, "a").await;
    generate(&cache, "b").await;
    generate(&cache, "c").await;

    assert!(
        cache.cached("a", "test-model").is_none(),
        "the oldest entry must be evicted"
    );
    assert!(cache.cached("b", "test-model").is_some());
    assert!(cache.cached("c", "test-model").is_some());
}

#[tokio::test]
async fn different_models_for_one_video_are_separate_cache_entries() {
    let cache = ArticleCache::new();
    generate_with_model(&cache, "vid", "model-a").await;
    assert!(
        cache.cached("vid", "unseen-model").is_none(),
        "a cached video must not satisfy a different model"
    );
    generate_with_model(&cache, "vid", "model-b").await;

    assert!(cache.cached("vid", "model-a").is_some());
    assert!(cache.cached("vid", "model-b").is_some());
    assert!(
        cache.cached("vid", "unseen-model").is_none(),
        "a cached video must not satisfy an unseen model"
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let replay_calls = Arc::clone(&calls);
    let mut stream = cache.stream("vid", "model-b", move |_| {
        replay_calls.fetch_add(1, Ordering::SeqCst);
        let article = article("vid");
        async move { Ok(article) }
    });
    let _ = drain(&mut stream).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0, "model-b is cached");
}

#[tokio::test]
async fn a_finished_article_replays_its_events_without_generating_again() {
    let cache = ArticleCache::new();
    generate(&cache, "vid").await;

    let calls = Arc::new(AtomicUsize::new(0));
    let replay_calls = Arc::clone(&calls);
    let mut stream = cache.stream("vid", "test-model", move |_| {
        replay_calls.fetch_add(1, Ordering::SeqCst);
        let article = article("vid");
        async move { Ok(article) }
    });

    let events = drain(&mut stream).await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "a cache hit must not generate"
    );
    assert_eq!(
        names(&events),
        vec![
            "stage",
            "stage",
            "stage",
            "summary",
            "stage",
            "key_points",
            "stage",
            "section",
            "stage",
            "done",
        ]
    );
    assert_eq!(
        stages(&events),
        vec![
            "reading_transcript",
            "proposing_structure",
            "summarising",
            "key_points",
            "writing_sections",
            "ready",
        ]
    );
}

fn usage(prompt_tokens: u64, completion_tokens: u64, cost_usd: Option<f64>) -> Usage {
    Usage {
        prompt_tokens,
        completion_tokens,
        cached_tokens: 0,
        reasoning_tokens: 0,
        cost_usd,
    }
}

async fn add_generation(cache: &ArticleCache, session: &SessionTotals, id: &str, usage: Usage) {
    let owned = id.to_owned();
    let mut stream = cache.stream_with_session(
        id,
        "test-model",
        move |_| {
            let mut article = article(&owned);
            article.usage = usage;
            async move { Ok(article) }
        },
        session.clone(),
    );
    while stream.next_async().await.is_some() {}
}

#[tokio::test]
async fn session_sums_cost_across_two_priced_generations() {
    let cache = ArticleCache::new();
    let session = SessionTotals::new();

    add_generation(&cache, &session, "a", usage(100, 10, Some(0.01))).await;
    add_generation(&cache, &session, "b", usage(200, 20, Some(0.02))).await;

    let snapshot = session.snapshot();
    assert_eq!(snapshot.prompt_tokens, 300);
    assert_eq!(snapshot.completion_tokens, 30);
    let cost = snapshot
        .cost_usd
        .expect("two priced generations keep a known cost");
    assert!((cost - 0.03).abs() < 1e-12, "expected 0.03, got {cost}");
}

#[tokio::test]
async fn session_cost_becomes_unknown_after_a_priced_then_unpriced_generation() {
    let cache = ArticleCache::new();
    let session = SessionTotals::new();

    add_generation(&cache, &session, "a", usage(100, 10, Some(0.01))).await;
    add_generation(&cache, &session, "b", usage(300, 30, None)).await;

    let snapshot = session.snapshot();
    assert_eq!(snapshot.prompt_tokens, 400);
    assert_eq!(snapshot.completion_tokens, 40);
    assert_eq!(
        snapshot.cost_usd, None,
        "one unpriced generation taints cost"
    );
}

#[tokio::test]
async fn session_cost_stays_unknown_after_an_unpriced_then_priced_generation() {
    let cache = ArticleCache::new();
    let session = SessionTotals::new();

    add_generation(&cache, &session, "a", usage(300, 30, None)).await;
    add_generation(&cache, &session, "b", usage(100, 10, Some(0.01))).await;

    let snapshot = session.snapshot();
    assert_eq!(snapshot.prompt_tokens, 400);
    assert_eq!(snapshot.completion_tokens, 40);
    assert_eq!(
        snapshot.cost_usd, None,
        "a later priced run cannot repair cost"
    );
}

#[tokio::test]
async fn different_languages_for_one_video_and_model_are_separate_cache_entries() {
    let cache = ArticleCache::new();

    generate_with_language(&cache, "vid", "test-model", "en").await;
    generate_with_language(&cache, "vid", "test-model", "pt-BR").await;

    assert!(cache.cached_for("vid", "test-model", "en").is_some());
    assert!(cache.cached_for("vid", "test-model", "pt-BR").is_some());
    assert!(cache.cached_for("vid", "test-model", "").is_none());
    assert!(cache.cached_for("vid", "test-model", "fr").is_none());
    assert!(
        cache.cached("vid", "test-model").is_none(),
        "the two-argument lookup reads the empty-language key"
    );

    for language in ["en", "pt-BR"] {
        let calls = Arc::new(AtomicUsize::new(0));
        let replay_calls = Arc::clone(&calls);
        let owned = "vid".to_owned();
        let mut stream = cache.stream_with_language("vid", "test-model", language, move |_| {
            replay_calls.fetch_add(1, Ordering::SeqCst);
            let article = article(&owned);
            async move { Ok(article) }
        });
        let events = drain(&mut stream).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{language} is cached");
        assert_eq!(names(&events).last().copied(), Some("done"));
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);
    let owned = "vid".to_owned();
    let mut stream = cache.stream("vid", "test-model", move |_| {
        calls_clone.fetch_add(1, Ordering::SeqCst);
        let article = article(&owned);
        async move { Ok(article) }
    });
    let events = drain(&mut stream).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the two-argument stream generates under the empty language"
    );
    assert_eq!(names(&events).last().copied(), Some("done"));
    assert!(cache.cached("vid", "test-model").is_some());
    assert!(cache.cached_for("vid", "test-model", "").is_some());
}

#[tokio::test]
async fn stream_with_session_and_language_tracks_the_language_key() {
    let cache = ArticleCache::new();
    let session = SessionTotals::new();
    let owned = "vid".to_owned();
    let mut stream = cache.stream_with_session_and_language(
        "vid",
        "test-model",
        "en-orig",
        move |_| {
            let mut article = article(&owned);
            article.usage = usage(100, 10, Some(0.01));
            async move { Ok(article) }
        },
        session.clone(),
    );
    while stream.next_async().await.is_some() {}

    assert_eq!(session.snapshot().prompt_tokens, 100);
    assert!(cache.cached_for("vid", "test-model", "en-orig").is_some());
    assert!(cache.cached_for("vid", "test-model", "").is_none());

    let owned = "vid".to_owned();
    let mut replay = cache.stream_with_session_and_language(
        "vid",
        "test-model",
        "en-orig",
        move |_| {
            let article = article(&owned);
            async move { Ok(article) }
        },
        session.clone(),
    );
    let events = drain(&mut replay).await;
    assert_eq!(names(&events).last().copied(), Some("done"));
    assert_eq!(
        session.snapshot().prompt_tokens,
        100,
        "a cached replay under a language key must not add session totals again"
    );
}

#[tokio::test]
async fn cancel_ends_an_in_flight_generation_with_an_error_and_drops_the_entry() {
    let cache = ArticleCache::new();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let mut stream = cache.stream_with_session_language_and_cancel(
        "vid",
        "test-model",
        "en",
        move |_sender, cancel| {
            let _ = started_tx.send(());
            async move {
                cancel.cancelled().await;
                Err(readyourvid::Error::Cancelled)
            }
        },
        SessionTotals::new(),
    );
    started_rx.await.expect("generation started");

    assert!(
        !cache.cancel("vid", "test-model", "pt-BR"),
        "a cancel for another language must not match"
    );
    assert!(cache.cancel("vid", "test-model", "en"));
    assert!(
        !cache.cancel("vid", "test-model", "en"),
        "cancel is idempotent"
    );

    let events = drain(&mut stream).await;
    assert_eq!(
        events,
        vec![Event::Error {
            message: "Generation cancelled.".to_owned(),
        }]
    );
    assert!(cache.cached_for("vid", "test-model", "en").is_none());
    assert!(cache.cached("vid", "test-model").is_none());

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);
    let owned = "vid".to_owned();
    let mut fresh = cache.stream_with_language("vid", "test-model", "en", move |_| {
        calls_clone.fetch_add(1, Ordering::SeqCst);
        let article = article(&owned);
        async move { Ok(article) }
    });
    let fresh_events = drain(&mut fresh).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a subsequent stream starts a new generation"
    );
    assert_eq!(names(&fresh_events).last().copied(), Some("done"));
    assert!(cache.cached_for("vid", "test-model", "en").is_some());
}

#[tokio::test]
async fn a_stream_joining_during_cancellation_shares_the_cancelling_generation() {
    let cache = ArticleCache::new();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let mut first = cache.stream_with_session_language_and_cancel(
        "vid",
        "test-model",
        "en",
        move |_sender, cancel| {
            let _ = started_tx.send(());
            async move {
                cancel.cancelled().await;
                let _ = release_rx.await;
                Err(readyourvid::Error::Cancelled)
            }
        },
        SessionTotals::new(),
    );
    started_rx.await.expect("generation started");
    assert!(cache.cancel("vid", "test-model", "en"));

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);
    let mut joining = cache.stream_with_session_language_and_cancel(
        "vid",
        "test-model",
        "en",
        move |_sender, _cancel| {
            calls_clone.fetch_add(1, Ordering::SeqCst);
            let article = article("vid");
            async move { Ok(article) }
        },
        SessionTotals::new(),
    );
    let _ = release_tx.send(());

    let (first_events, joining_events) = tokio::join!(drain(&mut first), drain(&mut joining));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "a stream joining during cancellation must not start a second generation"
    );
    let cancelled = vec![Event::Error {
        message: "Generation cancelled.".to_owned(),
    }];
    assert_eq!(first_events, cancelled);
    assert_eq!(joining_events, cancelled);
    assert!(cache.cached_for("vid", "test-model", "en").is_none());
}

#[tokio::test]
async fn a_generation_that_returns_ok_after_cancel_is_not_cached() {
    let cache = ArticleCache::new();
    let session = SessionTotals::new();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let mut stream = cache.stream_with_session_language_and_cancel(
        "vid",
        "test-model",
        "en",
        move |_sender, cancel| {
            let _ = started_tx.send(());
            async move {
                cancel.cancelled().await;
                Ok(article("vid"))
            }
        },
        session.clone(),
    );
    started_rx.await.expect("generation started");
    assert!(cache.cancel("vid", "test-model", "en"));

    let events = drain(&mut stream).await;
    assert_eq!(
        events,
        vec![Event::Error {
            message: "Generation cancelled.".to_owned(),
        }]
    );
    assert!(
        cache.cached_for("vid", "test-model", "en").is_none(),
        "a run that returns Ok after cancellation must not be cached"
    );
    assert_eq!(
        session.snapshot().prompt_tokens,
        0,
        "a discarded article must not add session totals"
    );
}

#[tokio::test]
async fn cancel_does_not_cancel_an_already_finished_cached_article() {
    let cache = ArticleCache::new();
    generate_with_language(&cache, "vid", "test-model", "en").await;

    assert!(!cache.cancel("vid", "test-model", "en"));
    assert!(cache.cached_for("vid", "test-model", "en").is_some());

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);
    let owned = "vid".to_owned();
    let mut stream = cache.stream_with_language("vid", "test-model", "en", move |_| {
        calls_clone.fetch_add(1, Ordering::SeqCst);
        let article = article(&owned);
        async move { Ok(article) }
    });
    let events = drain(&mut stream).await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the cached article still replays after a cancel attempt"
    );
    assert_eq!(names(&events).last().copied(), Some("done"));
    assert!(cache.cached_for("vid", "test-model", "en").is_some());
}
