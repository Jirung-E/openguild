//! DEV-489 · DEV-490: 바뀐 일 없이 이벤트를 일으킨다 — 원격 앱 · 웹이 길드에 들어감, 원격 CLI 의 `event fire`.
//!
//! 서버에서 도는 플러그인(scope: server)이 받는다. 그 플러그인의 `notify` 는 이 요청을 보낸 창으로 간다
//! (`plugins::asks`) — 들어감은 그 창이 질문을 가지러 올 때 함께 가져가고, `fire` 는 기다렸다 응답으로 돌려준다.

use axum::{Json, extract::State};
use serde::Deserialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::error::{AppError, AppResult};
use openguild_core::Store;
use openguild_core::events::{fire, origin};
use openguild_core::plugins::asks;

/// `fire` 가 기다리는 가장 긴 시간 — 요청 하나를 너무 오래 붙들지 않게.
const MAX_WAIT_SECS: u64 = 120;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireBody {
    pub name: String,
    #[serde(default)]
    pub data: serde_json::Value,
    /// 기다리는 시간(초). 없으면 30.
    #[serde(default)]
    pub timeout: Option<u64>,
}

/// 커스텀 이벤트를 일으키고, 받은 줄이 끝나면 그 알림과 문제를 돌려준다.
pub async fn fire(
    State(store): State<Store>,
    Json(body): Json<FireBody>,
) -> AppResult<Json<serde_json::Value>> {
    // 알림을 돌려받을 창 이름 — 보낸 쪽이 이름을 안 붙였으면(터미널이 아닌 CLI · 에이전트) 이번 요청만의 이름을 짓는다.
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let mut chain = origin::current();
    let client = match chain.client() {
        Some(c) => c.to_string(),
        None => {
            let c = format!("fire-{}", SEQ.fetch_add(1, Ordering::Relaxed));
            chain = chain.with_client(Some(&c));
            c
        }
    };
    asks::touch(&client);
    let wait = Duration::from_secs(body.timeout.unwrap_or(30).min(MAX_WAIT_SECS));
    let (name, data) = (body.name, body.data);
    let fired =
        tokio::task::spawn_blocking(move || fire::fire_custom(&store, &name, data, chain, wait))
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!(e)))??;
    let notices = asks::take_notices(&client);
    Ok(Json(serde_json::json!({
        "listened": fired.listened,
        "finished": fired.finished,
        "notices": notices,
        "problems": fired.problems,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnteredBody {
    /// `app` 또는 `web`.
    pub via: String,
}

/// 원격 앱 · 웹이 이 길드에 들어갔다 — `guild.entered`. 기다리지 않는다.
pub async fn entered(
    State(store): State<Store>,
    Json(body): Json<EnteredBody>,
) -> AppResult<axum::http::StatusCode> {
    let chain = origin::current();
    tokio::task::spawn_blocking(move || fire::fire_entered(&store, &body.via, chain))
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!(e)))?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
