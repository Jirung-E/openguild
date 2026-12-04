//! DEV-012 / DEV-094: Quest 별 댓글 / 메모 mutation orchestration.
//!
//! DEV-094 부터 **댓글은 entry 단위** — `services::comments::{add/update/delete}_entry`.
//! 메모는 그대로 단일 텍스트.
//!
//! 흐름 (DEV-102 부터):
//! 1. journal::append (의도 기록).
//! 2. service 호출 (파일 read → mutate → atomic write).
//! 3. DB cache sync (`quest_comments` / `quest_memos`) — snapshot 백업 대상.
//!
//! 파일이 진리원, DB 는 snapshot 백업 + 빠른 쿼리용 캐시. quest 가 index.db 에
//! 없으면 (drift 상태) DB UPSERT 는 silently skip — 다음 reindex 가 일관시킴.

use crate::events::{names as ev, payload};
use crate::lock::DocKey;
use serde_json::json;

use crate::error::{AppError, AppResult};
use crate::repo::comments as repo;
use crate::services::comments as svc;
use crate::store::{Store, journal};

pub use crate::repo::comments::CommentEntry;

/// DEV-102: slug → quests.id 매핑. drift 상태에선 None.
async fn lookup_quest_id(store: &Store, slug: &str) -> AppResult<Option<i64>> {
    sqlx::query_scalar::<_, i64>(
        "SELECT q.id FROM quests q
           JOIN quest_types t ON t.id = q.quest_type_id
          WHERE t.prefix || '-' || printf('%03d', q.number) = ?",
    )
    .bind(slug)
    .fetch_optional(&store.index_pool)
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("lookup quest id by slug: {e}")))
}

/// DEV-102: 한 댓글 entry 를 `quest_comments` 에 UPSERT. drift 상태 (quest 없음)
/// 면 skip — 다음 reindex 시 일관.
async fn upsert_comment_entry_db(store: &Store, slug: &str, entry: &CommentEntry) -> AppResult<()> {
    let Some(qid) = lookup_quest_id(store, slug).await? else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO quest_comments
            (quest_id, entry_id, ts, author, body, parent_id, discussion, resolved, pinned, edited_at, reactions)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(quest_id, entry_id) DO UPDATE SET
             ts         = excluded.ts,
             author     = excluded.author,
             body       = excluded.body,
             parent_id  = excluded.parent_id,
             discussion = excluded.discussion,
             resolved   = excluded.resolved,
             pinned     = excluded.pinned,
             edited_at  = excluded.edited_at,
             reactions  = excluded.reactions",
    )
    .bind(qid)
    .bind(entry.id as i64)
    .bind(&entry.ts)
    .bind(&entry.author)
    .bind(&entry.body)
    .bind(entry.parent_id.map(|n| n as i64))
    .bind(entry.discussion as i64)
    .bind(entry.resolved as i64)
    .bind(entry.pinned as i64)
    .bind(&entry.edited_at)
    .bind(entry.reactions.join(","))
    .execute(&store.index_pool)
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("upsert quest_comments: {e}")))?;
    Ok(())
}

/// DEV-102: 한 댓글 entry 를 `quest_comments` 에서 삭제.
async fn delete_comment_entry_db(store: &Store, slug: &str, id: u64) -> AppResult<()> {
    let Some(qid) = lookup_quest_id(store, slug).await? else {
        return Ok(());
    };
    sqlx::query("DELETE FROM quest_comments WHERE quest_id = ? AND entry_id = ?")
        .bind(qid)
        .bind(id as i64)
        .execute(&store.index_pool)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("delete quest_comments: {e}")))?;
    Ok(())
}

/// DEV-102: 메모를 `quest_memos` 에 UPSERT (single-user user_id=0).
async fn upsert_memo_db(store: &Store, slug: &str, content: &str) -> AppResult<()> {
    let Some(qid) = lookup_quest_id(store, slug).await? else {
        return Ok(());
    };
    let ts = crate::time::now_local_iso8601();
    sqlx::query(
        "INSERT INTO quest_memos (quest_id, user_id, content, updated_at)
         VALUES (?, 0, ?, ?)
         ON CONFLICT(quest_id, user_id) DO UPDATE SET
             content    = excluded.content,
             updated_at = excluded.updated_at",
    )
    .bind(qid)
    .bind(content)
    .bind(&ts)
    .execute(&store.index_pool)
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("upsert quest_memos: {e}")))?;
    Ok(())
}

/// DEV-102: legacy 전체-텍스트 댓글 sync — 파일의 entry 들을 한 번에 적재.
/// quest_comments 의 기존 row 는 DELETE 후 INSERT.
async fn replace_comments_db(store: &Store, slug: &str) -> AppResult<()> {
    let Some(qid) = lookup_quest_id(store, slug).await? else {
        return Ok(());
    };
    let entries = svc::list_entries(store, slug)?;
    let mut tx = crate::db::begin_write(&store.index_pool)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("begin tx: {e}")))?;
    sqlx::query("DELETE FROM quest_comments WHERE quest_id = ?")
        .bind(qid)
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("clear quest_comments: {e}")))?;
    for entry in &entries {
        sqlx::query(
            "INSERT INTO quest_comments
                (quest_id, entry_id, ts, author, body, parent_id, discussion, resolved, pinned)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(qid)
        .bind(entry.id as i64)
        .bind(&entry.ts)
        .bind(&entry.author)
        .bind(&entry.body)
        .bind(entry.parent_id.map(|n| n as i64))
        .bind(entry.discussion as i64)
        .bind(entry.resolved as i64)
        .bind(entry.pinned as i64)
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("insert quest_comments: {e}")))?;
    }
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("commit tx: {e}")))?;
    Ok(())
}

// ─── DEV-012 legacy: 단일 텍스트 댓글 API (호환용, deprecated) ───
// DEV-094 의 entry API 가 권장. 본 함수는 frontend / CLI 가 아직 호출하지 않으면
// 제거 가능 — 단 reindex / migration 코드가 read_comments 를 직접 부르는 경우
// 안전 위해 유지.

pub fn get_comments(store: &Store, slug: &str) -> AppResult<Option<String>> {
    repo::read_comments(&store.paths, slug).map_err(|e| AppError::read_failed(slug, e))
}

pub async fn set_comments(store: &Store, slug: &str, content: String) -> AppResult<()> {
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    let _ = journal::append(
        &store.journal_pool,
        "set_comments",
        &json!({ "slug": slug, "len": content.len() }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;
    repo::write_comments(&store.paths, slug, &content)
        .map_err(|e| AppError::save_failed(slug, e))?;
    let _ = crate::file_mtime::touch(store, &store.paths.comments_path(slug)).await;
    // DEV-102: 파일을 통째로 갈았으므로 캐시도 전체 재적재.
    replace_comments_db(store, slug).await
}

// ─── DEV-094: entry 단위 ───

/// 한 quest 의 모든 댓글 entry 목록.
pub fn list_comment_entries(store: &Store, slug: &str) -> AppResult<Vec<CommentEntry>> {
    svc::list_entries(store, slug)
}

/// 새 댓글 entry 추가. `parent_id`: Some = 답글 (threaded reply), None = top-level.
pub async fn add_comment_entry(
    store: &Store,
    slug: &str,
    author: String,
    mut body: String,
    parent_id: Option<u64>,
    // DEV-366: 토론 댓글로 바로 생성. 예전의 add → toggle 2단계를 없앤다.
    discussion: bool,
) -> AppResult<CommentEntry> {
    // DEV-407: 저장 **직전**에 묻는다 — 막거나 본문을 고칠 수 있다. 아직 id 가 없으므로 요청
    // 내용만 싣는다(`ok`/`error` 도 없다 — 결과가 없다).
    let pre = store.ask_pre(ev::COMMENT_ADDED, || {
        json!({
            "target": payload::target("quest", slug),
            "comment": { "author": author, "body": body, "parent_id": parent_id },
        })
    });
    // DEV-465: 막았거나 플러그인이 대신 처리했다(댓글 명령).
    if let Some(e) = pre.refusal() {
        return Err(e);
    }
    if let Some(t) = pre.text("body") {
        body = t;
    }
    // DEV-498: 전 훅이 `#{ folded: true }` · `#{ replies_folded: true }` 로 처음부터 접어 둘 수 있다.
    let (pre_folded, pre_replies_folded) = (pre.flag("folded"), pre.flag("replies_folded"));
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    super::require_quest(store, slug).await?;
    let _ = journal::append(
        &store.journal_pool,
        "add_comment_entry",
        &json!({
            "slug": slug,
            "author": author,
            "len": body.len(),
            "parent_id": parent_id,
            "discussion": discussion,
        }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;
    let mut entry = svc::add_entry(store, slug, author, body, parent_id, discussion)
        .map_err(|e| e.on_save(slug))?;
    if pre_folded.is_some() || pre_replies_folded.is_some() {
        let mut entries = svc::list_entries(store, slug)?;
        if let Some(e) = entries.iter_mut().find(|e| e.id == entry.id) {
            e.folded = pre_folded.unwrap_or(e.folded);
            e.replies_folded = pre_replies_folded.unwrap_or(e.replies_folded);
            entry = e.clone();
        }
        crate::repo::comments::write_entries(&store.paths, slug, &entries)
            .map_err(|e| AppError::save_failed(slug, e))?;
    }
    let _ = crate::file_mtime::touch(store, &store.paths.comments_path(slug)).await;
    // DEV-102: file 진리원 갱신 후 DB 캐시 UPSERT.
    upsert_comment_entry_db(store, slug, &entry).await?;
    // REQ-008: 이 문서가 내보내는 cross-link 재계산 — 댓글에 건 참조도 backlink
    // 에 바로 반영되도록. 색인은 파생물이라 실패해도 본 작업은 성공으로 둔다
    // (reindex 로 언제든 복구된다).
    let _ = crate::ops::backlinks::refresh_for(store, crate::repo::crosslink::DocKind::Quest, slug)
        .await;
    store.emit_post(
        ev::COMMENT_ADDED,
        || json!({ "target": payload::target("quest", slug), "comment": payload::comment(&entry) }),
    );
    Ok(entry)
}

/// 댓글 entry 본문 수정 (ts / author 보존).
pub async fn update_comment_entry(
    store: &Store,
    slug: &str,
    id: u64,
    body: String,
) -> AppResult<CommentEntry> {
    update_comment_entry_with(store, slug, id, body, None).await
}

/// DEV-435: [`update_comment_entry`] + 편집을 시작할 때 본 댓글 글 — 그사이 남이 고친 것과 합치거나, 같은 줄이면
/// 거부한다.
pub async fn update_comment_entry_with(
    store: &Store,
    slug: &str,
    id: u64,
    body: String,
    base: Option<String>,
) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    let body = match base {
        Some(b) => {
            let current = svc::list_entries(store, slug)?
                .into_iter()
                .find(|e| e.id == id)
                .map(|e| e.body)
                .unwrap_or_default();
            super::resolve_edit(&current, Some(&b), body, &format!("{slug} #{id}"))?
        }
        None => body,
    };
    let _ = journal::append(
        &store.journal_pool,
        "update_comment_entry",
        &json!({ "slug": slug, "id": id, "len": body.len() }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;
    let updated = svc::update_entry(store, slug, id, body).map_err(|e| e.on_save(slug))?;
    let _ = crate::file_mtime::touch(store, &store.paths.comments_path(slug)).await;
    // DEV-102: 같은 entry_id 의 row 를 UPSERT (body 만 변경됨).
    upsert_comment_entry_db(store, slug, &updated).await?;
    // REQ-008: 이 문서가 내보내는 cross-link 재계산 — 댓글에 건 참조도 backlink
    // 에 바로 반영되도록. 색인은 파생물이라 실패해도 본 작업은 성공으로 둔다
    // (reindex 로 언제든 복구된다).
    let _ = crate::ops::backlinks::refresh_for(store, crate::repo::crosslink::DocKind::Quest, slug)
        .await;
    store.emit_post(
        ev::COMMENT_UPDATED,
        || json!({ "target": payload::target("quest", slug), "comment": payload::comment(&updated) }),
    );
    Ok(updated)
}

/// DEV-108: 이모지 반응 토글 — 있으면 제거, 없으면 추가. single-user 전제
/// (이모지당 on/off). 토글 후 entry 반환.
pub async fn toggle_comment_reaction(
    store: &Store,
    slug: &str,
    id: u64,
    emoji: &str,
    author: &str,
) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    let emoji = emoji.trim();
    let bad = |c: char| matches!(c, ',' | '"' | ':' | '|');
    if emoji.is_empty() || emoji.contains(bad) {
        return Err(AppError::BadRequest(crate::tf!(
            "emoji 는 비어있지 않아야 하고 , \" : | 를 포함할 수 없음",
            "emoji must not be empty or contain , \" : |"
        )));
    }
    // DEV-108: 누가 반응했는지 기록 — 빈 author 는 '(익명)' 으로 대체해 항상 1명
    // 이상 보장 (toggle 로직 단순화 + 호버에 표시할 이름 보장).
    let author = author.trim();
    if author.contains(bad) {
        return Err(AppError::BadRequest(crate::tf!(
            "author 는 , \" : | 를 포함할 수 없음",
            "author must not contain , \" : |"
        )));
    }
    let author = if author.is_empty() {
        "(익명)"
    } else {
        author
    };
    let _ = journal::append(
        &store.journal_pool,
        "toggle_comment_reaction",
        &json!({ "slug": slug, "id": id, "emoji": emoji, "author": author }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;

    use crate::repo::comments::{join_reaction, split_reaction};
    let mut entries = svc::list_entries(store, slug)?;
    let entry = entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| AppError::NotFound(format!("comment {id} not found for {slug}")))?;
    // 같은 emoji 항목을 찾아 author 를 토글. 없으면 새 항목.
    if let Some(pos) = entry
        .reactions
        .iter()
        .position(|r| split_reaction(r).0 == emoji)
    {
        let (_, mut authors) = split_reaction(&entry.reactions[pos]);
        if let Some(ap) = authors.iter().position(|a| a == author) {
            authors.remove(ap); // 이미 반응함 → 해제.
        } else {
            authors.push(author.to_string());
        }
        if authors.is_empty() {
            entry.reactions.remove(pos);
        } else {
            entry.reactions[pos] = join_reaction(emoji, &authors);
        }
    } else {
        entry
            .reactions
            .push(join_reaction(emoji, &[author.to_string()]));
    }
    let updated = entry.clone();
    crate::repo::comments::write_entries(&store.paths, slug, &entries)
        .map_err(AppError::Internal)?;
    // BUG-068: sibling 파일 mtime 캐시 동기화 (drift 오탐 방지).
    let _ = crate::file_mtime::touch(store, &store.paths.comments_path(slug)).await;
    // 길드 전체 댓글 · 플러그인 시간 실행은 index 를 읽는다 — 반응도 같이 맞춘다.
    upsert_comment_entry_db(store, slug, &updated).await?;
    store.emit_post(
        ev::COMMENT_REACTION_CHANGED,
        || json!({ "target": payload::target("quest", slug), "comment": payload::comment(&updated) }),
    );
    Ok(updated)
}

/// DEV-142: 댓글의 토론(discussion) 플래그 토글. discussion 이 켜지면 resolve
/// 전까지 quest 완료 전환이 차단된다. discussion 을 끄면 resolved 도 같이 해제
/// (의미 없는 잔여 상태 방지).
pub async fn toggle_comment_discussion(
    store: &Store,
    slug: &str,
    id: u64,
) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    let _ = journal::append(
        &store.journal_pool,
        "toggle_comment_discussion",
        &json!({ "slug": slug, "id": id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;

    let mut entries = svc::list_entries(store, slug)?;
    let entry = entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| AppError::NotFound(format!("comment {id} not found for {slug}")))?;
    entry.discussion = !entry.discussion;
    if !entry.discussion {
        entry.resolved = false;
    }
    let updated = entry.clone();
    crate::repo::comments::write_entries(&store.paths, slug, &entries)
        .map_err(AppError::Internal)?;
    // BUG-068: sibling 파일 mtime 캐시 동기화 (drift 오탐 방지).
    let _ = crate::file_mtime::touch(store, &store.paths.comments_path(slug)).await;
    // DEV-142 후속: discussion/resolved 를 DB 캐시에도 반영 (목록/홈 집계용).
    upsert_comment_entry_db(store, slug, &updated).await?;
    // DEV-374: `toggle_*` 은 내부 동사다. 공개 이벤트는 **방향까지** 가른다 —
    // "토론이 켜짐" 을 구독하는데 꺼짐까지 오면 쓸모가 없다.
    let name = if updated.discussion {
        ev::COMMENT_DISCUSSION_ON
    } else {
        ev::COMMENT_DISCUSSION_OFF
    };
    store.emit_post(
        name,
        || json!({ "target": payload::target("quest", slug), "comment": payload::comment(&updated) }),
    );
    Ok(updated)
}

/// DEV-142: discussion 댓글의 resolved 토글. discussion 이 아닌 댓글엔 BadRequest.
pub async fn toggle_comment_resolved(
    store: &Store,
    slug: &str,
    id: u64,
) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    let _ = journal::append(
        &store.journal_pool,
        "toggle_comment_resolved",
        &json!({ "slug": slug, "id": id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;

    let mut entries = svc::list_entries(store, slug)?;
    let entry = entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| AppError::NotFound(format!("comment {id} not found for {slug}")))?;
    if !entry.discussion {
        return Err(AppError::BadRequest(crate::tf!(
            "discussion 댓글이 아니면 resolve 할 수 없음",
            "only discussion comments can be resolved"
        )));
    }
    entry.resolved = !entry.resolved;
    let updated = entry.clone();
    crate::repo::comments::write_entries(&store.paths, slug, &entries)
        .map_err(AppError::Internal)?;
    // BUG-068: sibling 파일 mtime 캐시 동기화 (drift 오탐 방지).
    let _ = crate::file_mtime::touch(store, &store.paths.comments_path(slug)).await;
    // DEV-142 후속: discussion/resolved 를 DB 캐시에도 반영 (목록/홈 집계용).
    upsert_comment_entry_db(store, slug, &updated).await?;
    // DEV-236: resolve/reopen 전환을 quest_history 에 기록 — worklog 가 이미
    // quest_history 를 소스로 쓰므로 이것만으로 타임라인에 표출됨. discussion
    // 최초 표시(marked)는 범위 밖(admin 결정 — "과기록은 노이즈, 우선 resolve
    // 전환만").
    let op = if updated.resolved {
        "discussion_resolved"
    } else {
        "discussion_reopened"
    };
    record_discussion_history(store, slug, op, id).await?;
    // DEV-374: 방향까지 가른다 — "해결됨" 을 구독하는데 해제까지 오면 쓸모없다.
    let name = if updated.resolved {
        ev::COMMENT_RESOLVED
    } else {
        ev::COMMENT_UNRESOLVED
    };
    store.emit_post(
        name,
        || json!({ "target": payload::target("quest", slug), "comment": payload::comment(&updated) }),
    );
    Ok(updated)
}

/// DEV-236: discussion resolve/reopen 전환을 quest_history(+ 사이드카)에 기록.
/// worklog 활동 타임라인이 이미 quest_history 를 소스로 쓰므로 kind 매핑만
/// 추가하면(ops::worklog) 자동 표출된다. quest 가 drift 상태(캐시에 없음)면
/// silently skip — 다음 reindex 가 일관시킴(다른 history 기록과 동일 정책).
async fn record_discussion_history(
    store: &Store,
    slug: &str,
    op: &str,
    comment_id: u64,
) -> AppResult<()> {
    let Some(qid) = lookup_quest_id(store, slug).await? else {
        return Ok(());
    };
    let ts = crate::time::now_local_iso8601();
    let comment_id_str = comment_id.to_string();
    sqlx::query(
        "INSERT INTO quest_history (quest_id, quest_slug, ts, op, old_value, new_value)
         VALUES (?, ?, ?, ?, NULL, ?)",
    )
    .bind(qid)
    .bind(slug)
    .bind(&ts)
    .bind(op)
    .bind(&comment_id_str)
    .execute(&store.index_pool)
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("insert quest_history (discussion): {e}")))?;
    crate::repo::history::append(
        &store.paths,
        slug,
        &crate::repo::history::HistoryEntry {
            ts,
            op: op.to_string(),
            old: None,
            new: Some(comment_id_str),
        },
    )
    .map_err(AppError::Internal)?;
    Ok(())
}

/// DEV-234: 댓글 상단 고정(pin) 토글. discussion 과 달리 quest 전용 게이트
/// 없음 — root/답글 무관하게 켤 수 있고, 실제 "몇 개까지" "root 만" 같은
/// 제약은 GUI 가 담당(pin 버튼을 root 댓글에만 노출).
pub async fn toggle_comment_pinned(store: &Store, slug: &str, id: u64) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    let _ = journal::append(
        &store.journal_pool,
        "toggle_comment_pinned",
        &json!({ "slug": slug, "id": id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;

    let mut entries = svc::list_entries(store, slug)?;
    let entry = entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| AppError::NotFound(format!("comment {id} not found for {slug}")))?;
    entry.pinned = !entry.pinned;
    let updated = entry.clone();
    crate::repo::comments::write_entries(&store.paths, slug, &entries)
        .map_err(AppError::Internal)?;
    // BUG-068: sibling 파일 mtime 캐시 동기화 (drift 오탐 방지).
    let _ = crate::file_mtime::touch(store, &store.paths.comments_path(slug)).await;
    upsert_comment_entry_db(store, slug, &updated).await?;
    let name = if updated.pinned {
        ev::COMMENT_PINNED
    } else {
        ev::COMMENT_UNPINNED
    };
    store.emit_post(
        name,
        || json!({ "target": payload::target("quest", slug), "comment": payload::comment(&updated) }),
    );
    Ok(updated)
}

/// DEV-498: 기본 접힘(모두에게 같은 시작값)을 정한다. `None` 인 칸은 그대로 둔다.
/// 플러그인이 `run` 으로 부르는 CLI(`comment fold`)가 쓰는 길 — 이벤트는 내지 않는다(보기 상태).
pub async fn set_comment_fold(
    store: &Store,
    slug: &str,
    id: u64,
    folded: Option<bool>,
    replies_folded: Option<bool>,
) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    let _ = journal::append(
        &store.journal_pool,
        "set_comment_fold",
        &json!({ "slug": slug, "id": id, "folded": folded, "replies_folded": replies_folded }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;
    let mut entries = svc::list_entries(store, slug)?;
    let entry = entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| AppError::NotFound(format!("comment {id} not found for {slug}")))?;
    if let Some(v) = folded {
        entry.folded = v;
    }
    if let Some(v) = replies_folded {
        entry.replies_folded = v;
    }
    let updated = entry.clone();
    crate::repo::comments::write_entries(&store.paths, slug, &entries)
        .map_err(|e| AppError::save_failed(slug, e))?;
    let _ = crate::file_mtime::touch(store, &store.paths.comments_path(slug)).await;
    Ok(updated)
}

/// 댓글 entry 삭제.
pub async fn delete_comment_entry(store: &Store, slug: &str, id: u64) -> AppResult<()> {
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    let _ = journal::append(
        &store.journal_pool,
        "delete_comment_entry",
        &json!({ "slug": slug, "id": id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;
    // DEV-381: 지우기 **전에** 내용을 잡아 둔다. `delete_quest` 가 같은 이유로
    // 그렇게 한다 — 지운 뒤에는 어디서도 못 읽으므로, 구독자가 "무엇이
    // 지워졌나" 를 영영 알 수 없다. 구독자가 없으면 읽지도 않는다.
    let doomed = if store.events_wanted(ev::COMMENT_DELETED, crate::events::Phase::Post) {
        svc::list_entries(store, slug)
            .ok()
            .and_then(|es| es.into_iter().find(|e| e.id == id))
    } else {
        None
    };
    svc::delete_entry(store, slug, id).map_err(|e| e.on_save(slug))?;
    let _ = crate::file_mtime::touch(store, &store.paths.comments_path(slug)).await;
    // DEV-102: 같은 entry_id 의 cache row 도 삭제.
    delete_comment_entry_db(store, slug, id).await?;
    // REQ-008: 이 문서가 내보내는 cross-link 재계산 — 댓글에 건 참조도 backlink
    // 에 바로 반영되도록. 색인은 파생물이라 실패해도 본 작업은 성공으로 둔다
    // (reindex 로 언제든 복구된다).
    let _ = crate::ops::backlinks::refresh_for(store, crate::repo::crosslink::DocKind::Quest, slug)
        .await;
    store.emit_post(ev::COMMENT_DELETED, || {
        let comment = match &doomed {
            Some(e) => payload::comment(e),
            // 못 읽었으면 최소한 id 는 싣는다.
            None => payload::comment_ref(id),
        };
        json!({ "target": payload::target("quest", slug), "comment": comment })
    });
    Ok(())
}

/// DEV-497: 댓글과 그 밑의 답글을 **모두** 지운다 — 가장 깊은 답글부터.
/// 하나씩 `delete_comment_entry` 를 부르므로 journal · 이벤트(`comment.deleted`)가
/// 댓글마다 그대로 남는다. 지운 id 를 지운 순서대로 돌려준다.
pub async fn delete_comment_thread(store: &Store, slug: &str, id: u64) -> AppResult<Vec<u64>> {
    let entries = list_comment_entries(store, slug)?;
    if !entries.iter().any(|e| e.id == id) {
        return Err(AppError::NotFound(format!(
            "comment {id} not found for quest {slug}"
        )));
    }
    let order = svc::thread_delete_order(&entries, id);
    for &each in &order {
        delete_comment_entry(store, slug, each).await?;
    }
    Ok(order)
}

pub fn get_memo(store: &Store, slug: &str) -> AppResult<Option<String>> {
    repo::read_memo(&store.paths, slug).map_err(|e| AppError::read_failed(slug, e))
}

pub async fn set_memo(store: &Store, slug: &str, content: String) -> AppResult<()> {
    let _g = store.lock_docs(&[DocKey::quest(slug)]).await?;
    super::require_quest(store, slug).await?;
    let _ = journal::append(
        &store.journal_pool,
        "set_memo",
        &json!({ "slug": slug, "len": content.len() }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;
    repo::write_memo(&store.paths, slug, &content).map_err(|e| AppError::save_failed(slug, e))?;
    let _ = crate::file_mtime::touch(store, &store.paths.memo_path(slug)).await;
    // DEV-102: snapshot 백업 대상이 되도록 DB 캐시도 갱신.
    upsert_memo_db(store, slug, &content).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::CreateQuestRequest;
    use crate::ops::quests as quest_ops;
    use crate::repo::seed_guild_dir;

    async fn fresh(label: &str) -> (std::path::PathBuf, Store, String) {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "og-ops-comments-{label}-{ns}-{}",
            crate::test_seq()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        seed_guild_dir(&dir).unwrap();
        let store = Store::open(&dir).await.unwrap();
        // 정상 quest 1 개 생성 — DB에도 들어가야 lookup_quest_id 가 Some 반환.
        let q = quest_ops::create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "t".into(),
                description: None,
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();
        (dir, store, q.quest_id)
    }

    /// DEV-102: add_comment_entry 후 quest_comments 캐시에 row 생긴다.
    #[tokio::test]
    async fn add_comment_entry_syncs_db_cache() {
        let (dir, store, slug) = fresh("add").await;
        let e = add_comment_entry(&store, &slug, "alice".into(), "hello".into(), None, false)
            .await
            .unwrap();
        let row: (String, String, Option<i64>) =
            sqlx::query_as("SELECT author, body, parent_id FROM quest_comments WHERE entry_id = ?")
                .bind(e.id as i64)
                .fetch_one(&store.index_pool)
                .await
                .unwrap();
        assert_eq!(row.0, "alice");
        assert_eq!(row.1, "hello");
        assert_eq!(row.2, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-102: update_comment_entry 가 body 만 캐시에서도 갱신, ts/author 보존.
    #[tokio::test]
    async fn update_comment_entry_syncs_db_cache() {
        let (dir, store, slug) = fresh("upd").await;
        let e = add_comment_entry(&store, &slug, "alice".into(), "v1".into(), None, false)
            .await
            .unwrap();
        let _ = update_comment_entry(&store, &slug, e.id, "v2".into())
            .await
            .unwrap();
        let body: String = sqlx::query_scalar("SELECT body FROM quest_comments WHERE entry_id = ?")
            .bind(e.id as i64)
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(body, "v2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-498: 기본 접힘 — 준 칸만 바뀌고 파일에 남는다.
    #[tokio::test]
    async fn set_comment_fold_changes_only_the_given_flags() {
        let (dir, store, slug) = fresh("fold").await;
        let e = add_comment_entry(&store, &slug, "".into(), "x".into(), None, false)
            .await
            .unwrap();
        let a = set_comment_fold(&store, &slug, e.id, Some(true), None)
            .await
            .unwrap();
        assert!(a.folded && !a.replies_folded);
        let b = set_comment_fold(&store, &slug, e.id, None, Some(true))
            .await
            .unwrap();
        assert!(b.folded && b.replies_folded);
        let c = set_comment_fold(&store, &slug, e.id, Some(false), None)
            .await
            .unwrap();
        assert!(!c.folded && c.replies_folded);
        let listed = list_comment_entries(&store, &slug).unwrap();
        assert!(!listed[0].folded && listed[0].replies_folded);
        assert!(
            set_comment_fold(&store, &slug, 999, Some(true), None)
                .await
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-497: 스레드 삭제는 답글까지 지우고, 다른 스레드는 남긴다.
    #[tokio::test]
    async fn delete_comment_thread_removes_replies_too() {
        let (dir, store, slug) = fresh("del-thread").await;
        let root = add_comment_entry(&store, &slug, "".into(), "root".into(), None, false)
            .await
            .unwrap();
        let r1 = add_comment_entry(&store, &slug, "".into(), "r1".into(), Some(root.id), false)
            .await
            .unwrap();
        let r2 = add_comment_entry(&store, &slug, "".into(), "r2".into(), Some(r1.id), false)
            .await
            .unwrap();
        let other = add_comment_entry(&store, &slug, "".into(), "other".into(), None, false)
            .await
            .unwrap();
        let order = delete_comment_thread(&store, &slug, root.id).await.unwrap();
        assert_eq!(order, vec![r2.id, r1.id, root.id]);
        let left: Vec<u64> = list_comment_entries(&store, &slug)
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(left, vec![other.id]);
        assert!(delete_comment_thread(&store, &slug, 9999).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-102: delete_comment_entry 후 캐시 row 도 삭제됨.
    #[tokio::test]
    async fn delete_comment_entry_removes_from_db_cache() {
        let (dir, store, slug) = fresh("del").await;
        let e = add_comment_entry(&store, &slug, "".into(), "x".into(), None, false)
            .await
            .unwrap();
        delete_comment_entry(&store, &slug, e.id).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM quest_comments WHERE entry_id = ?")
            .bind(e.id as i64)
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-102: set_memo 가 user_id=0 row UPSERT — 두 번 호출해도 PK 충돌 없이
    /// content 갱신.
    #[tokio::test]
    async fn set_memo_upserts_db_cache() {
        let (dir, store, slug) = fresh("memo").await;
        set_memo(&store, &slug, "v1".into()).await.unwrap();
        set_memo(&store, &slug, "v2".into()).await.unwrap();
        let rows: Vec<(i64, String)> = sqlx::query_as("SELECT user_id, content FROM quest_memos")
            .fetch_all(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "single-user 단계 — row 1 개");
        assert_eq!(rows[0].0, 0);
        assert_eq!(rows[0].1, "v2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-108: 이모지 반응 토글 — 추가 / 제거 + 파일 roundtrip + validation.
    #[tokio::test]
    async fn toggle_reaction_roundtrip_and_validation() {
        let (dir, store, slug) = fresh("react").await;
        add_comment_entry(&store, &slug, "a".into(), "x".into(), None, false)
            .await
            .unwrap();

        // DEV-108: author 별 토글 — emoji:author 인코딩으로 누가 반응했는지 기록.
        let on = toggle_comment_reaction(&store, &slug, 1, "👍", "alice")
            .await
            .unwrap();
        assert_eq!(on.reactions, vec!["👍:alice"]);
        // 파일에 attr 로 남아 재파싱에도 살아있어야.
        let listed = list_comment_entries(&store, &slug).unwrap();
        assert_eq!(listed[0].reactions, vec!["👍:alice"]);

        // 다른 author 가 같은 emoji → authors 누적.
        let two = toggle_comment_reaction(&store, &slug, 1, "👍", "bob")
            .await
            .unwrap();
        assert_eq!(two.reactions, vec!["👍:alice|bob"]);

        // alice 재토글 → 본인만 빠짐.
        let one = toggle_comment_reaction(&store, &slug, 1, "👍", "alice")
            .await
            .unwrap();
        assert_eq!(one.reactions, vec!["👍:bob"]);

        // 마지막 author 빠지면 reaction 자체 제거.
        let off = toggle_comment_reaction(&store, &slug, 1, "👍", "bob")
            .await
            .unwrap();
        assert!(off.reactions.is_empty());

        // 빈 author → '(익명)' 으로 기록.
        let anon = toggle_comment_reaction(&store, &slug, 1, "✅", "")
            .await
            .unwrap();
        assert_eq!(anon.reactions, vec!["✅:(익명)"]);

        // validation — 빈 emoji / 콤마 / 콜론 거부, 없는 entry NotFound.
        assert!(
            toggle_comment_reaction(&store, &slug, 1, " ", "a")
                .await
                .is_err()
        );
        assert!(
            toggle_comment_reaction(&store, &slug, 1, "a,b", "a")
                .await
                .is_err()
        );
        assert!(
            toggle_comment_reaction(&store, &slug, 1, "a:b", "a")
                .await
                .is_err()
        );
        assert!(
            toggle_comment_reaction(&store, &slug, 99, "👍", "a")
                .await
                .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-102: 답글 추가 시 parent_id 컬럼이 정확히 세팅.
    #[tokio::test]
    async fn reply_comment_persists_parent_id_in_db() {
        let (dir, store, slug) = fresh("reply").await;
        let top = add_comment_entry(&store, &slug, "a".into(), "1".into(), None, false)
            .await
            .unwrap();
        let r = add_comment_entry(&store, &slug, "b".into(), "2".into(), Some(top.id), false)
            .await
            .unwrap();
        let parent_id: Option<i64> =
            sqlx::query_scalar("SELECT parent_id FROM quest_comments WHERE entry_id = ?")
                .bind(r.id as i64)
                .fetch_one(&store.index_pool)
                .await
                .unwrap();
        assert_eq!(parent_id, Some(top.id as i64));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-234: pin 토글 — 파일 attr + DB 캐시 모두 반영, discussion 과 달리
    /// 게이트 없이 아무 entry 나 켤 수 있음.
    #[tokio::test]
    async fn toggle_pinned_roundtrip_and_syncs_db_cache() {
        let (dir, store, slug) = fresh("pin").await;
        let e = add_comment_entry(&store, &slug, "a".into(), "결정사항".into(), None, false)
            .await
            .unwrap();
        assert!(!e.pinned);

        let on = toggle_comment_pinned(&store, &slug, e.id).await.unwrap();
        assert!(on.pinned);
        let cached: i64 =
            sqlx::query_scalar("SELECT pinned FROM quest_comments WHERE entry_id = ?")
                .bind(e.id as i64)
                .fetch_one(&store.index_pool)
                .await
                .unwrap();
        assert_eq!(cached, 1);
        // 파일에서 다시 읽어도 유지.
        let listed = list_comment_entries(&store, &slug).unwrap();
        assert!(listed[0].pinned);

        let off = toggle_comment_pinned(&store, &slug, e.id).await.unwrap();
        assert!(!off.pinned);

        assert!(toggle_comment_pinned(&store, &slug, 999).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-366: 생성과 동시에 토론으로 만들어야 한다 — 파일·DB 캐시 양쪽 모두.
    /// 예전엔 add 후 toggle 을 따로 불러야 해서, 원격에서 두 번째가 실패하면
    /// 평댓글이 남았다.
    #[tokio::test]
    async fn add_comment_entry_can_create_discussion_in_one_write() {
        let (dir, store, slug) = fresh("add-discussion").await;
        let e = add_comment_entry(
            &store,
            &slug,
            "a".into(),
            "토론으로 시작".into(),
            None,
            true,
        )
        .await
        .unwrap();
        assert!(e.discussion, "반환 entry 가 토론이어야 한다");
        assert!(!e.resolved, "새 토론은 미해결이어야 한다");

        // 진리원인 파일에 반영됐나 — 토글 없이 단 한 번의 쓰기로.
        let entries = list_comment_entries(&store, &slug).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].discussion);

        // DB 캐시(목록/완료 차단 집계용)에도.
        let flag: i64 =
            sqlx::query_scalar("SELECT discussion FROM quest_comments WHERE entry_id = ?")
                .bind(e.id as i64)
                .fetch_one(&store.index_pool)
                .await
                .unwrap();
        assert_eq!(flag, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// discussion=false 는 예전 그대로 — 기본 경로가 바뀌지 않았음을 못 박는다.
    #[tokio::test]
    async fn add_comment_entry_defaults_to_plain() {
        let (dir, store, slug) = fresh("add-plain").await;
        let e = add_comment_entry(&store, &slug, "a".into(), "그냥 댓글".into(), None, false)
            .await
            .unwrap();
        assert!(!e.discussion);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// REQ-003: 같은 문서에 댓글을 **동시에** 추가해도 하나도 사라지지 않는다.
    ///
    /// 사이드카는 전체 읽기 → 수정 → 통째 덮어쓰기라, 직렬화가 없으면 나중
    /// 쓰기가 먼저 것을 지운다(lost update). 프로세스 안 write_lock 이 그걸
    /// 막는지 본다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_comment_adds_do_not_lose_entries() {
        let (dir, store, slug) = fresh("concurrent-add").await;
        const N: usize = 12;
        let mut tasks = Vec::new();
        for i in 0..N {
            let st = store.clone();
            let sl = slug.clone();
            tasks.push(tokio::spawn(async move {
                add_comment_entry(&st, &sl, format!("a{i}"), format!("본문 {i}"), None, false)
                    .await
                    .unwrap()
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        // 진리원인 파일에 N 개가 전부 남아야 한다.
        let entries = list_comment_entries(&store, &slug).unwrap();
        assert_eq!(entries.len(), N, "댓글이 유실됐다: {} / {N}", entries.len());
        // id 도 겹치면 안 된다 — 겹치면 한쪽이 다른 쪽을 덮은 것이다.
        let ids: std::collections::HashSet<u64> = entries.iter().map(|e| e.id).collect();
        assert_eq!(ids.len(), N, "id 가 중복됐다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-236: resolve/reopen 전환이 quest_history 에 기록되는지(설계 공백
    /// 수정 — 이전엔 journal 감사로그에만 남아 worklog 에 안 잡혔음).
    #[tokio::test]
    async fn toggle_resolved_records_quest_history() {
        let (dir, store, slug) = fresh("history").await;
        let e = add_comment_entry(&store, &slug, "a".into(), "토론 필요".into(), None, false)
            .await
            .unwrap();
        toggle_comment_discussion(&store, &slug, e.id)
            .await
            .unwrap();
        // discussion 최초 표시는 기록 대상 아님(admin 결정 — 과기록 방지).
        let n0: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM quest_history WHERE quest_slug = ?")
            .bind(&slug)
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(n0, 0);

        toggle_comment_resolved(&store, &slug, e.id).await.unwrap();
        let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT op, old_value, new_value FROM quest_history WHERE quest_slug = ? ORDER BY id",
        )
        .bind(&slug)
        .fetch_all(&store.index_pool)
        .await
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "discussion_resolved");
        assert_eq!(rows[0].2.as_deref(), Some(e.id.to_string().as_str()));

        // 재개(unresolve) 도 기록.
        toggle_comment_resolved(&store, &slug, e.id).await.unwrap();
        let rows2: Vec<String> =
            sqlx::query_scalar("SELECT op FROM quest_history WHERE quest_slug = ? ORDER BY id")
                .bind(&slug)
                .fetch_all(&store.index_pool)
                .await
                .unwrap();
        assert_eq!(rows2, vec!["discussion_resolved", "discussion_reopened"]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
