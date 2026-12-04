//! DEV-012 / DEV-094: Quest 별 댓글 / 메모 HTTP 어댑터.
//!
//! 댓글은 entry 단위 (`GET 목록 / POST 추가 / PATCH 본문수정 / DELETE`).
//! 메모는 단일 텍스트 그대로.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};

use crate::error::AppResult;
use openguild_core::Store;
use openguild_core::ops::comments as ops;
use openguild_core::repo::comments::CommentEntry;
use openguild_core::services::comments::{GlobalComment, GlobalCommentsFilter, search_global};

// ─── BUG-231: 길드 전체 댓글 검색 ───

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalCommentsQuery {
    pub author: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub grep: Option<String>,
    #[serde(default)]
    pub discussion: bool,
    #[serde(default)]
    pub unresolved: bool,
    /// 쿼리 문법(`author:claude discussion:unresolved`).
    pub q: Option<String>,
}

/// Quest + campaign 댓글을 한 길드 안에서 횡단 검색한다. 정렬/답글 트리/limit은
/// CLI가 로컬 모드와 동일하게 후처리할 수 있도록 전체 결과를 오래된 순으로 반환.
pub async fn search_comments(
    State(store): State<Store>,
    Query(query): Query<GlobalCommentsQuery>,
) -> AppResult<Json<Vec<GlobalComment>>> {
    let rows = search_global(
        &store.index_pool,
        GlobalCommentsFilter {
            author: query.author.as_deref(),
            since: query.since.as_deref(),
            until: query.until.as_deref(),
            grep: query.grep.as_deref(),
            discussion: query.discussion,
            unresolved: query.unresolved,
            query: query.q.as_deref(),
        },
    )
    .await?;
    Ok(Json(rows))
}

// ─── 메모: 단일 텍스트 ───

#[derive(Debug, Serialize)]
pub struct ContentResponse {
    /// 파일 부재 시 `null`.
    pub content: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SetContentRequest {
    pub content: String,
}

pub async fn get_memo(
    State(store): State<Store>,
    Path(slug): Path<String>,
) -> AppResult<Json<ContentResponse>> {
    let content = ops::get_memo(&store, &slug)?;
    Ok(Json(ContentResponse { content }))
}

pub async fn set_memo(
    State(store): State<Store>,
    Path(slug): Path<String>,
    Json(body): Json<SetContentRequest>,
) -> AppResult<Json<ContentResponse>> {
    ops::set_memo(&store, &slug, body.content.clone()).await?;
    Ok(Json(ContentResponse {
        content: Some(body.content),
    }))
}

// ─── DEV-094: 댓글 entry 단위 ───

#[derive(Debug, Serialize)]
pub struct CommentsListResponse {
    pub entries: Vec<CommentEntry>,
}

#[derive(Debug, Deserialize)]
pub struct AddCommentRequest {
    #[serde(default)]
    pub author: String,
    pub body: String,
    /// DEV-094 후속: 답글이면 부모 entry id. None / 미지정 → top-level.
    #[serde(default)]
    pub parent_id: Option<u64>,
    /// DEV-366: 토론 댓글로 바로 생성. 미지정 → false 라서 이 필드를 모르는
    /// 구버전 클라이언트도 동작이 예전과 같다.
    #[serde(default)]
    pub discussion: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateCommentRequest {
    pub body: String,
    /// DEV-435: 편집을 시작할 때 본 댓글 글 — 그사이 남이 고친 것과 합치거나 같은 줄이면 409.
    #[serde(default)]
    pub base_body: Option<String>,
}

pub async fn list_comments(
    State(store): State<Store>,
    Path(slug): Path<String>,
) -> AppResult<Json<CommentsListResponse>> {
    let entries = ops::list_comment_entries(&store, &slug)?;
    Ok(Json(CommentsListResponse { entries }))
}

pub async fn add_comment(
    State(store): State<Store>,
    Path(slug): Path<String>,
    Json(body): Json<AddCommentRequest>,
) -> AppResult<(StatusCode, Json<CommentEntry>)> {
    let entry = ops::add_comment_entry(
        &store,
        &slug,
        body.author,
        body.body,
        body.parent_id,
        body.discussion,
    )
    .await?;
    // REQ-005: 다른 create 는 전부 201 인데 여기만 암묵적 200 이었다
    // (quests.rs:85 / campaigns.rs:51,120 / library.rs:94 / rules.rs:111).
    Ok((StatusCode::CREATED, Json(entry)))
}

pub async fn update_comment(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
    Json(body): Json<UpdateCommentRequest>,
) -> AppResult<Json<CommentEntry>> {
    let entry =
        ops::update_comment_entry_with(&store, &slug, id, body.body, body.base_body).await?;
    Ok(Json(entry))
}

/// DEV-497: `?replies=true` — 그 밑의 답글까지 모두 지운다.
#[derive(Debug, Default, Deserialize)]
pub struct DeleteCommentQuery {
    #[serde(default)]
    pub replies: bool,
}

pub async fn delete_comment(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
    Query(q): Query<DeleteCommentQuery>,
) -> AppResult<axum::http::StatusCode> {
    if q.replies {
        ops::delete_comment_thread(&store, &slug, id).await?;
    } else {
        ops::delete_comment_entry(&store, &slug, id).await?;
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}

// ─── DEV-108: 이모지 반응 ───

#[derive(Debug, Deserialize)]
pub struct ToggleReactionRequest {
    pub emoji: String,
    // DEV-108: 누가 반응했는지 — 미지정 시 빈 문자열 → ops 가 '(익명)' 처리.
    #[serde(default)]
    pub author: String,
}

pub async fn toggle_reaction(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
    Json(body): Json<ToggleReactionRequest>,
) -> AppResult<Json<CommentEntry>> {
    let entry = ops::toggle_comment_reaction(&store, &slug, id, &body.emoji, &body.author).await?;
    Ok(Json(entry))
}

// ─── DEV-142: 토론(discussion) 플래그 / resolve 토글 ───

pub async fn toggle_discussion(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
) -> AppResult<Json<CommentEntry>> {
    let entry = ops::toggle_comment_discussion(&store, &slug, id).await?;
    Ok(Json(entry))
}

pub async fn toggle_resolved(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
) -> AppResult<Json<CommentEntry>> {
    let entry = ops::toggle_comment_resolved(&store, &slug, id).await?;
    Ok(Json(entry))
}

// ─── DEV-234: 상단 고정(pin) 토글 ───

pub async fn toggle_pinned(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
) -> AppResult<Json<CommentEntry>> {
    let entry = ops::toggle_comment_pinned(&store, &slug, id).await?;
    Ok(Json(entry))
}

// ─── DEV-100: Campaign 댓글 / 메모 — quest 와 동일 형식 ───

use openguild_core::ops::campaign_comments as cops;

pub async fn camp_list_comments(
    State(store): State<Store>,
    Path(slug): Path<String>,
) -> AppResult<Json<CommentsListResponse>> {
    let entries = cops::list_entries(&store, &slug)?;
    Ok(Json(CommentsListResponse { entries }))
}

pub async fn camp_add_comment(
    State(store): State<Store>,
    Path(slug): Path<String>,
    Json(body): Json<AddCommentRequest>,
) -> AppResult<(StatusCode, Json<CommentEntry>)> {
    // DEV-366: 토론은 quest 전용이다. 조용히 무시하면 호출측은 토론을 만들었다고
    // 믿는데 평댓글이 생긴다 — DEV-361 이 없애려던 바로 그 상태라 명시적으로 막는다.
    if body.discussion {
        return Err(crate::error::HttpError(
            openguild_core::error::AppError::BadRequest(
                "discussion is only available for quest comments".into(),
            ),
        ));
    }
    let entry = cops::add_entry(&store, &slug, body.author, body.body, body.parent_id).await?;
    Ok((StatusCode::CREATED, Json(entry)))
}

pub async fn camp_update_comment(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
    Json(body): Json<UpdateCommentRequest>,
) -> AppResult<Json<CommentEntry>> {
    let entry = cops::update_entry_with(&store, &slug, id, body.body, body.base_body).await?;
    Ok(Json(entry))
}

pub async fn camp_delete_comment(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
    Query(q): Query<DeleteCommentQuery>,
) -> AppResult<axum::http::StatusCode> {
    if q.replies {
        cops::delete_thread(&store, &slug, id).await?;
    } else {
        cops::delete_entry(&store, &slug, id).await?;
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub async fn camp_toggle_reaction(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
    Json(body): Json<ToggleReactionRequest>,
) -> AppResult<Json<CommentEntry>> {
    let entry = cops::toggle_reaction(&store, &slug, id, &body.emoji, &body.author).await?;
    Ok(Json(entry))
}

// DEV-234: 캠페인 댓글도 pin 지원 (discussion 과 달리 quest 전용 아님).
/// DEV-498: 기본 접힘 — 준 칸만 바꾼다.
#[derive(Debug, Default, Deserialize)]
pub struct FoldRequest {
    #[serde(default)]
    pub folded: Option<bool>,
    #[serde(default)]
    pub replies_folded: Option<bool>,
}

pub async fn set_fold(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
    Json(body): Json<FoldRequest>,
) -> AppResult<Json<CommentEntry>> {
    let entry = ops::set_comment_fold(&store, &slug, id, body.folded, body.replies_folded).await?;
    Ok(Json(entry))
}

pub async fn camp_set_fold(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
    Json(body): Json<FoldRequest>,
) -> AppResult<Json<CommentEntry>> {
    let entry = cops::set_fold(&store, &slug, id, body.folded, body.replies_folded).await?;
    Ok(Json(entry))
}

pub async fn camp_toggle_pinned(
    State(store): State<Store>,
    Path((slug, id)): Path<(String, u64)>,
) -> AppResult<Json<CommentEntry>> {
    let entry = cops::toggle_pinned(&store, &slug, id).await?;
    Ok(Json(entry))
}

pub async fn camp_get_memo(
    State(store): State<Store>,
    Path(slug): Path<String>,
) -> AppResult<Json<ContentResponse>> {
    let content = cops::get_memo(&store, &slug)?;
    Ok(Json(ContentResponse { content }))
}

pub async fn camp_set_memo(
    State(store): State<Store>,
    Path(slug): Path<String>,
    Json(body): Json<SetContentRequest>,
) -> AppResult<Json<ContentResponse>> {
    cops::set_memo(&store, &slug, body.content.clone()).await?;
    Ok(Json(ContentResponse {
        content: Some(body.content),
    }))
}
