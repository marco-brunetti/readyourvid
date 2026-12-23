//! SSE encoding for the article event stream.
//!
//! One `Event` becomes one SSE frame named for its variant, with the serialized event as JSON
//! data. The stream stops as soon as `done` or `error` has been sent.

use std::convert::Infallible;

use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use futures_util::stream::{Stream, unfold};

use crate::events::Event;
use crate::web::cache::EventStream;

/// Wrap an event stream as an SSE response.
///
/// If an event cannot be encoded, the stream emits one `error` frame and stops, rather than
/// sending the original frame name with an error payload that a consumer would misread.
pub fn sse_response(stream: EventStream) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let frames = unfold((stream, false), |(mut stream, ended)| async move {
        if ended {
            return None;
        }
        let event = stream.next_async().await?;
        match frame_for(&event) {
            Ok(frame) => Some((Ok(frame), (stream, false))),
            Err(message) => Some((Ok(error_frame(&message)), (stream, true))),
        }
    });
    Sse::new(frames).keep_alive(KeepAlive::default())
}

/// The SSE frame name for an event, matching the `SPEC.md` section 9 names.
pub fn event_name(event: &Event) -> &'static str {
    match event {
        Event::Stage { .. } => "stage",
        Event::Summary { .. } => "summary",
        Event::KeyPoints { .. } => "key_points",
        Event::Section { .. } => "section",
        Event::Done { .. } => "done",
        Event::Error { .. } => "error",
    }
}

fn frame_for(event: &Event) -> Result<SseEvent, String> {
    serde_json::to_string(event)
        .map(|data| SseEvent::default().event(event_name(event)).data(data))
        .map_err(|_| "could not encode the event".to_owned())
}

/// A terminal `error` frame for a failure that is not a pipeline event.
fn error_frame(message: &str) -> SseEvent {
    let data = serde_json::json!({ "event": "error", "message": message }).to_string();
    SseEvent::default().event("error").data(data)
}
