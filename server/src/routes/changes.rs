//! DEV-495: 길드 파일이 바뀐 것을 열린 화면(웹 · 원격 앱)에 밀어 준다 — Server-Sent Events.
//!
//! `GET /api/changes` 를 열어 두면 `change` 이벤트로 `{ kind, id, what }` 가 온다(`openguild_core::watch`).
//! 화면은 그 문서의 댓글만 다시 읽는다. 연결이 끊기면 브라우저(EventSource)가 스스로 다시 붙는다.

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream::{self, Stream};
use openguild_core::Store;
use openguild_core::watch;
use tokio::sync::broadcast::error::RecvError;

pub async fn stream(
    State(store): State<Store>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // 연결이 살아 있는 동안 감시를 쥔다 — 마지막 연결이 끊기면 감시도 멈춘다.
    let w = watch::shared(&store.paths.guild_root);
    let rx = w.subscribe();
    let s = stream::unfold((w, rx), |(w, mut rx)| async move {
        let ev = match rx.recv().await {
            Ok(c) => Event::default()
                .event("change")
                .json_data(&c)
                .unwrap_or_else(|_| Event::default().comment("bad change")),
            // 너무 밀렸다 — 몇 개를 놓쳤다. 화면이 전부 다시 읽게 한다.
            Err(RecvError::Lagged(_)) => Event::default().event("resync").data("{}"),
            Err(RecvError::Closed) => return None,
        };
        Some((Ok(ev), (w, rx)))
    });
    Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
}
