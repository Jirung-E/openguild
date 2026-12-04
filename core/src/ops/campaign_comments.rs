//! DEV-100: Campaign 댓글 / 메모 — quest 의 DEV-012 / DEV-094 패턴 확장.
//!
//! 저장 (file 진리원):
//! - 댓글: `.guild/campaigns/{slug}.comments.md` — og-comment 마커, git tracked.
//! - 메모: `.guild/campaigns/{slug}.memo.md` — plain text, gitignored.
//!
//! quest 와 달리 DB 캐시 (DEV-102 류) 는 아직 없음 — read 가 file 직접이고
//! snapshot 백업 합류는 후속 quest. entry 포맷 / reactions (DEV-108) 은
//! quest 와 동일 (`repo::comments` 공용).

use crate::events::{names as ev, payload};
use crate::lock::DocKey;
use serde_json::json;

use crate::error::{AppError, AppResult};
use crate::repo::comments::{self as repo, CommentEntry};
use crate::store::{Store, journal};

// ─── DEV-134: DB 캐시 sync (DEV-102 미러) — snapshot 백업 합류 ───

async fn lookup_campaign_id(store: &Store, slug: &str) -> AppResult<Option<i64>> {
    let id: Option<i64> = sqlx::query_scalar("SELECT id FROM campaigns WHERE campaign_slug = ?")
        .bind(slug)
        .fetch_optional(&store.index_pool)
        .await?;
    Ok(id)
}

async fn upsert_entry_db(store: &Store, slug: &str, entry: &CommentEntry) -> AppResult<()> {
    let Some(cid) = lookup_campaign_id(store, slug).await? else {
        return Ok(()); // 캐시에 캠페인 없으면 skip — reindex 가 복구.
    };
    sqlx::query(
        "INSERT INTO campaign_comments
            (campaign_id, entry_id, ts, author, body, parent_id, pinned, edited_at, reactions)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(campaign_id, entry_id) DO UPDATE SET
             ts        = excluded.ts,
             author    = excluded.author,
             body      = excluded.body,
             parent_id = excluded.parent_id,
             pinned    = excluded.pinned,
             edited_at = excluded.edited_at,
             reactions = excluded.reactions",
    )
    .bind(cid)
    .bind(entry.id as i64)
    .bind(&entry.ts)
    .bind(&entry.author)
    .bind(&entry.body)
    .bind(entry.parent_id.map(|n| n as i64))
    .bind(entry.pinned as i64)
    .bind(&entry.edited_at)
    .bind(entry.reactions.join(","))
    .execute(&store.index_pool)
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("upsert campaign_comments: {e}")))?;
    Ok(())
}

async fn delete_entry_db(store: &Store, slug: &str, id: u64) -> AppResult<()> {
    let Some(cid) = lookup_campaign_id(store, slug).await? else {
        return Ok(());
    };
    sqlx::query("DELETE FROM campaign_comments WHERE campaign_id = ? AND entry_id = ?")
        .bind(cid)
        .bind(id as i64)
        .execute(&store.index_pool)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("delete campaign_comments: {e}")))?;
    Ok(())
}

async fn upsert_memo_db(store: &Store, slug: &str, content: &str) -> AppResult<()> {
    let Some(cid) = lookup_campaign_id(store, slug).await? else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO campaign_memos (campaign_id, user_id, content, updated_at)
         VALUES (?, 0, ?, ?)
         ON CONFLICT(campaign_id, user_id) DO UPDATE SET
             content = excluded.content, updated_at = excluded.updated_at",
    )
    .bind(cid)
    .bind(content)
    .bind(crate::time::now_local_iso8601())
    .execute(&store.index_pool)
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("upsert campaign_memos: {e}")))?;
    Ok(())
}

/// 한 campaign 의 모든 댓글 entry.
pub fn list_entries(store: &Store, slug: &str) -> AppResult<Vec<CommentEntry>> {
    repo::read_entries_at(&store.paths.campaign_comments_path(slug))
        .map_err(|e| AppError::read_failed(slug, e))
}

/// 새 댓글 entry 추가.
pub async fn add_entry(
    store: &Store,
    slug: &str,
    author: String,
    body: String,
    parent_id: Option<u64>,
) -> AppResult<CommentEntry> {
    let mut body_trimmed = body.trim().to_string();
    if body_trimmed.is_empty() {
        return Err(AppError::BadRequest("body is empty".into()));
    }
    // DEV-388: 저장 **직전**. 아직 id 가 없으므로 요청 내용만 싣는다(`ok`/`error` 는 붙지 않는다 —
    // 결과가 없다). 빈 본문처럼 애초에 저장될 수 없는 요청까지 흘리지 않도록 검증 뒤에 둔다.
    //
    // BUG-339: 예전엔 **보기만** 했다(`emit_pre`) — 플러그인 실행기는 그걸 받으면 아무것도 안 하므로,
    // `pre = ["comment.added"]` 로 댓글을 막는 플러그인이 퀘스트 댓글은 막고 캠페인 댓글은 못 막았다.
    // 퀘스트 댓글과 같이 **묻는다** — 막을 수 있고 본문을 고칠 수 있다. 자리도 같다: 잠금 전.
    let pre = store.ask_pre(ev::COMMENT_ADDED, || {
        json!({
            "target": payload::target("campaign", slug),
            "comment": { "author": author, "body": body_trimmed, "parent_id": parent_id },
        })
    });
    // DEV-465: 막았거나 플러그인이 대신 처리했다(댓글 명령).
    if let Some(e) = pre.refusal() {
        return Err(e);
    }
    if let Some(t) = pre.text("body") {
        body_trimmed = t;
    }
    // DEV-498: 퀘스트 댓글과 같이 처음부터 접어 둘 수 있다.
    let (pre_folded, pre_replies_folded) = (pre.flag("folded"), pre.flag("replies_folded"));
    let _g = store.lock_docs(&[DocKey::campaign(slug)]).await?;
    super::require_campaign(store, slug).await?;
    let _ = journal::append(
        &store.journal_pool,
        "add_campaign_comment",
        &json!({ "slug": slug, "author": author, "len": body_trimmed.len(), "parent_id": parent_id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;

    let path = store.paths.campaign_comments_path(slug);
    let mut entries = repo::read_entries_at(&path).map_err(AppError::Internal)?;
    if let Some(pid) = parent_id
        && !entries.iter().any(|e| e.id == pid)
    {
        return Err(AppError::BadRequest(format!(
            "parent comment {pid} not found for campaign {slug}"
        )));
    }
    let next_id = entries.iter().map(|e| e.id).max().unwrap_or(0) + 1;
    let entry = CommentEntry {
        id: next_id,
        ts: crate::time::now_local_iso8601(),
        author: author.trim().to_string(),
        body: body_trimmed,
        parent_id,
        reactions: Vec::new(),
        discussion: false,
        resolved: false,
        pinned: false,
        edited_at: None,
        folded: pre_folded.unwrap_or(false),
        replies_folded: pre_replies_folded.unwrap_or(false),
    };
    entries.push(entry.clone());
    repo::write_entries_at(&path, &entries).map_err(|e| AppError::save_failed(slug, e))?;
    // BUG-068: sibling 파일 mtime 캐시 동기화 (drift 오탐 방지).
    let _ = crate::file_mtime::touch(store, &path).await;
    // DEV-134: file 진리원 갱신 후 DB 캐시 UPSERT.
    upsert_entry_db(store, slug, &entry).await?;
    // REQ-008: 이 문서가 내보내는 cross-link 재계산 (실패해도 본 작업은 성공 —
    // 색인은 파생물이라 reindex 로 복구된다).
    let _ =
        crate::ops::backlinks::refresh_for(store, crate::repo::crosslink::DocKind::Campaign, slug)
            .await;
    // DEV-388: 캠페인 댓글도 `comment.*` 로 낸다(admin 확정 — 이름을 늘리지
    // 않는다). 대신 어디에 달렸는지는 `target` 이 가른다.
    store.emit_post(
        ev::COMMENT_ADDED,
        || json!({ "target": payload::target("campaign", slug), "comment": payload::comment(&entry) }),
    );
    Ok(entry)
}

/// entry 본문 수정 (ts / author 보존). `edited_at` 은 현재 시각으로 갱신
/// (DEV-182).
pub async fn update_entry(
    store: &Store,
    slug: &str,
    id: u64,
    body: String,
) -> AppResult<CommentEntry> {
    update_entry_with(store, slug, id, body, None).await
}

/// DEV-435: [`update_entry`] + 편집을 시작할 때 본 댓글 글 — 그사이 남이 고친 것과 합치거나, 같은 줄이면 거부한다.
pub async fn update_entry_with(
    store: &Store,
    slug: &str,
    id: u64,
    body: String,
    base: Option<String>,
) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::campaign(slug)]).await?;
    let body = match base {
        Some(b) => {
            let current = repo::read_entries_at(&store.paths.campaign_comments_path(slug))
                .map_err(AppError::Internal)?
                .into_iter()
                .find(|e| e.id == id)
                .map(|e| e.body)
                .unwrap_or_default();
            super::resolve_edit(&current, Some(&b), body, &format!("{slug} #{id}"))?
        }
        None => body,
    };
    let body_trimmed = body.trim().to_string();
    if body_trimmed.is_empty() {
        return Err(AppError::BadRequest("body is empty".into()));
    }
    let _ = journal::append(
        &store.journal_pool,
        "update_campaign_comment",
        &json!({ "slug": slug, "id": id, "len": body_trimmed.len() }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;

    let path = store.paths.campaign_comments_path(slug);
    let mut entries = repo::read_entries_at(&path).map_err(AppError::Internal)?;
    let entry = entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| AppError::NotFound(format!("comment {id} not found for {slug}")))?;
    entry.body = body_trimmed;
    entry.edited_at = Some(crate::time::now_local_iso8601());
    let updated = entry.clone();
    repo::write_entries_at(&path, &entries).map_err(|e| AppError::save_failed(slug, e))?;
    // BUG-068: sibling 파일 mtime 캐시 동기화 (drift 오탐 방지).
    let _ = crate::file_mtime::touch(store, &path).await;
    // DEV-134: 캐시 UPSERT.
    upsert_entry_db(store, slug, &updated).await?;
    // REQ-008: 이 문서가 내보내는 cross-link 재계산 (실패해도 본 작업은 성공 —
    // 색인은 파생물이라 reindex 로 복구된다).
    let _ =
        crate::ops::backlinks::refresh_for(store, crate::repo::crosslink::DocKind::Campaign, slug)
            .await;
    store.emit_post(
        ev::COMMENT_UPDATED,
        || json!({ "target": payload::target("campaign", slug), "comment": payload::comment(&updated) }),
    );
    Ok(updated)
}

/// entry 삭제.
pub async fn delete_entry(store: &Store, slug: &str, id: u64) -> AppResult<()> {
    let _g = store.lock_docs(&[DocKey::campaign(slug)]).await?;
    let _ = journal::append(
        &store.journal_pool,
        "delete_campaign_comment",
        &json!({ "slug": slug, "id": id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;

    let path = store.paths.campaign_comments_path(slug);
    let mut entries = repo::read_entries_at(&path).map_err(AppError::Internal)?;
    // DEV-388: 지우기 **전에** 내용을 잡아 둔다. 지운 뒤에는 어디서도 못 읽으므로
    // 구독자가 "무엇이 지워졌나" 를 영영 알 수 없다. 구독자가 없으면 복제도 안 한다.
    let doomed = if store.events_wanted(ev::COMMENT_DELETED, crate::events::Phase::Post) {
        entries.iter().find(|e| e.id == id).cloned()
    } else {
        None
    };
    let before = entries.len();
    entries.retain(|e| e.id != id);
    if entries.len() == before {
        return Err(AppError::NotFound(format!(
            "comment {id} not found for {slug}"
        )));
    }
    repo::write_entries_at(&path, &entries).map_err(|e| AppError::save_failed(slug, e))?;
    // BUG-068: sibling 파일 mtime 캐시 동기화 (drift 오탐 방지).
    let _ = crate::file_mtime::touch(store, &path).await;
    // DEV-134: 캐시 row 삭제.
    delete_entry_db(store, slug, id).await?;
    // REQ-008: 이 문서가 내보내는 cross-link 재계산 (실패해도 본 작업은 성공 —
    // 색인은 파생물이라 reindex 로 복구된다).
    let _ =
        crate::ops::backlinks::refresh_for(store, crate::repo::crosslink::DocKind::Campaign, slug)
            .await;
    store.emit_post(ev::COMMENT_DELETED, || {
        let comment = match &doomed {
            Some(e) => payload::comment(e),
            // 못 읽었으면 최소한 id 는 싣는다.
            None => payload::comment_ref(id),
        };
        json!({ "target": payload::target("campaign", slug), "comment": comment })
    });
    Ok(())
}

/// DEV-108 동일: 이모지 반응 토글 (author 별 — 누가 반응했는지 호버 표시).
pub async fn toggle_reaction(
    store: &Store,
    slug: &str,
    id: u64,
    emoji: &str,
    author: &str,
) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::campaign(slug)]).await?;
    let emoji = emoji.trim();
    let bad = |c: char| matches!(c, ',' | '"' | ':' | '|');
    if emoji.is_empty() || emoji.contains(bad) {
        return Err(AppError::BadRequest(crate::tf!(
            "emoji 는 비어있지 않아야 하고 , \" : | 를 포함할 수 없음",
            "emoji must not be empty or contain , \" : |"
        )));
    }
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
        "toggle_campaign_comment_reaction",
        &json!({ "slug": slug, "id": id, "emoji": emoji, "author": author }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;

    use crate::repo::comments::{join_reaction, split_reaction};
    let path = store.paths.campaign_comments_path(slug);
    let mut entries = repo::read_entries_at(&path).map_err(AppError::Internal)?;
    let entry = entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| AppError::NotFound(format!("comment {id} not found for {slug}")))?;
    if let Some(pos) = entry
        .reactions
        .iter()
        .position(|r| split_reaction(r).0 == emoji)
    {
        let (_, mut authors) = split_reaction(&entry.reactions[pos]);
        if let Some(ap) = authors.iter().position(|a| a == author) {
            authors.remove(ap);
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
    repo::write_entries_at(&path, &entries).map_err(|e| AppError::save_failed(slug, e))?;
    // BUG-068: sibling 파일 mtime 캐시 동기화 (drift 오탐 방지).
    let _ = crate::file_mtime::touch(store, &path).await;
    // 길드 전체 댓글 · 플러그인 시간 실행은 index 를 읽는다 — 반응도 같이 맞춘다.
    upsert_entry_db(store, slug, &updated).await?;
    store.emit_post(
        ev::COMMENT_REACTION_CHANGED,
        || json!({ "target": payload::target("campaign", slug), "comment": payload::comment(&updated) }),
    );
    Ok(updated)
}

/// DEV-234: 댓글 상단 고정(pin) 토글 — quest 와 동일 시맨틱, discussion 같은
/// 게이트 없음.
pub async fn toggle_pinned(store: &Store, slug: &str, id: u64) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::campaign(slug)]).await?;
    let _ = journal::append(
        &store.journal_pool,
        "toggle_campaign_comment_pinned",
        &json!({ "slug": slug, "id": id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;

    let path = store.paths.campaign_comments_path(slug);
    let mut entries = repo::read_entries_at(&path).map_err(AppError::Internal)?;
    let entry = entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| AppError::NotFound(format!("comment {id} not found for {slug}")))?;
    entry.pinned = !entry.pinned;
    let updated = entry.clone();
    repo::write_entries_at(&path, &entries).map_err(|e| AppError::save_failed(slug, e))?;
    // BUG-068: sibling 파일 mtime 캐시 동기화 (drift 오탐 방지).
    let _ = crate::file_mtime::touch(store, &path).await;
    upsert_entry_db(store, slug, &updated).await?;
    // DEV-388: `toggle_*` 은 내부 동사다. 공개 이벤트는 **방향까지** 가른다 —
    // "고정됨" 을 구독하는데 해제까지 오면 쓸모가 없다.
    let name = if updated.pinned {
        ev::COMMENT_PINNED
    } else {
        ev::COMMENT_UNPINNED
    };
    store.emit_post(
        name,
        || json!({ "target": payload::target("campaign", slug), "comment": payload::comment(&updated) }),
    );
    Ok(updated)
}

/// DEV-498: 기본 접힘 — 퀘스트 쪽 `comments::set_comment_fold` 와 같다.
pub async fn set_fold(
    store: &Store,
    slug: &str,
    id: u64,
    folded: Option<bool>,
    replies_folded: Option<bool>,
) -> AppResult<CommentEntry> {
    let _g = store.lock_docs(&[DocKey::campaign(slug)]).await?;
    let _ = journal::append(
        &store.journal_pool,
        "set_campaign_comment_fold",
        &json!({ "slug": slug, "id": id, "folded": folded, "replies_folded": replies_folded }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;
    let path = store.paths.campaign_comments_path(slug);
    let mut entries = repo::read_entries_at(&path).map_err(AppError::Internal)?;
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
    repo::write_entries_at(&path, &entries).map_err(|e| AppError::save_failed(slug, e))?;
    let _ = crate::file_mtime::touch(store, &path).await;
    Ok(updated)
}

/// DEV-497: 댓글과 그 밑의 답글을 모두 지운다 — 퀘스트 쪽
/// `comments::delete_comment_thread` 와 같은 방식(가장 깊은 답글부터 하나씩).
pub async fn delete_thread(store: &Store, slug: &str, id: u64) -> AppResult<Vec<u64>> {
    let entries = list_entries(store, slug)?;
    if !entries.iter().any(|e| e.id == id) {
        return Err(AppError::NotFound(format!(
            "comment {id} not found for campaign {slug}"
        )));
    }
    let order = crate::services::comments::thread_delete_order(&entries, id);
    for &each in &order {
        delete_entry(store, slug, each).await?;
    }
    Ok(order)
}

/// 메모 읽기. 부재 시 None.
pub fn get_memo(store: &Store, slug: &str) -> AppResult<Option<String>> {
    repo::read_text_at(&store.paths.campaign_memo_path(slug))
        .map_err(|e| AppError::read_failed(slug, e))
}

/// 메모 쓰기 (전체 교체).
///
/// DEV-388: 여기서는 이벤트를 내지 않는다 — 메모는 gitignore 되는 **사적 기록**
/// 이라 플러그인(=외부 프로세스)에 흘릴 것이 아니다. quest 쪽 `set_memo` 도 같은
/// 이유로 제외했다.
pub async fn set_memo(store: &Store, slug: &str, content: String) -> AppResult<()> {
    let _g = store.lock_docs(&[DocKey::campaign(slug)]).await?;
    super::require_campaign(store, slug).await?;
    let _ = journal::append(
        &store.journal_pool,
        "set_campaign_memo",
        &json!({ "slug": slug, "len": content.len() }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(AppError::Internal)?;
    repo::write_text_at(&store.paths.campaign_memo_path(slug), &content)
        .map_err(|e| AppError::save_failed(slug, e))?;
    let _ = crate::file_mtime::touch(store, &store.paths.campaign_memo_path(slug)).await;
    // DEV-134: 캐시 UPSERT — snapshot 백업 대상.
    upsert_memo_db(store, slug, &content).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::seed_guild_dir;

    async fn setup(label: &str) -> (std::path::PathBuf, Store) {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("og-camp-cmt-{label}-{ns}-{}", crate::test_seq()));
        std::fs::create_dir_all(&dir).unwrap();
        seed_guild_dir(&dir).unwrap();
        let store = Store::open(&dir).await.unwrap();
        std::fs::create_dir_all(store.paths.campaigns_dir()).unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn add_list_update_delete_roundtrip() {
        let (dir, store) = setup("crud").await;
        sqlx::query(
            "INSERT INTO campaigns (campaign_slug, title, status, created_at, updated_at)
             VALUES ('C-001', 'c', 'active', '', '')",
        )
        .execute(&store.index_pool)
        .await
        .unwrap();
        let e1 = add_entry(&store, "C-001", "alice".into(), "first".into(), None)
            .await
            .unwrap();
        assert_eq!(e1.id, 1);
        let e2 = add_entry(&store, "C-001", "bob".into(), "reply".into(), Some(1))
            .await
            .unwrap();
        assert_eq!(e2.parent_id, Some(1));

        let list = list_entries(&store, "C-001").unwrap();
        assert_eq!(list.len(), 2);

        let u = update_entry(&store, "C-001", 1, "edited".into())
            .await
            .unwrap();
        assert_eq!(u.body, "edited");
        assert_eq!(u.author, "alice", "author 보존");

        delete_entry(&store, "C-001", 2).await.unwrap();
        assert_eq!(list_entries(&store, "C-001").unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-134: 캠페인 row 가 캐시에 있으면 add/update/delete/set_memo 가
    /// campaign_comments / campaign_memos 캐시도 sync.
    #[tokio::test]
    async fn db_cache_sync_when_campaign_exists() {
        let (dir, store) = setup("cache").await;
        // 캐시에 campaign row 직접 INSERT (ops::campaigns::create 대신 최소 fixture).
        sqlx::query(
            "INSERT INTO campaigns (campaign_slug, title, status, display_order, created_at, updated_at)
             VALUES ('C-001', 't', 'active', 0, 'x', 'x')",
        )
        .execute(&store.index_pool)
        .await
        .unwrap();

        let e = add_entry(&store, "C-001", "a".into(), "hello".into(), None)
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaign_comments")
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(n, 1, "add 후 캐시 1 row");

        update_entry(&store, "C-001", e.id, "edited".into())
            .await
            .unwrap();
        let body: String =
            sqlx::query_scalar("SELECT body FROM campaign_comments WHERE entry_id = 1")
                .fetch_one(&store.index_pool)
                .await
                .unwrap();
        assert_eq!(body, "edited");

        set_memo(&store, "C-001", "note".into()).await.unwrap();
        let memo: String = sqlx::query_scalar("SELECT content FROM campaign_memos")
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(memo, "note");

        delete_entry(&store, "C-001", e.id).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaign_comments")
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(n, 0, "delete 후 캐시 0 row");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn reaction_toggle_and_memo() {
        let (dir, store) = setup("react").await;
        sqlx::query(
            "INSERT INTO campaigns (campaign_slug, title, status, created_at, updated_at)
             VALUES ('C-001', 'c', 'active', '', '')",
        )
        .execute(&store.index_pool)
        .await
        .unwrap();
        add_entry(&store, "C-001", "a".into(), "x".into(), None)
            .await
            .unwrap();
        let r1 = toggle_reaction(&store, "C-001", 1, "👍", "alice")
            .await
            .unwrap();
        assert_eq!(r1.reactions, vec!["👍:alice"]);
        let r2 = toggle_reaction(&store, "C-001", 1, "👍", "alice")
            .await
            .unwrap();
        assert!(r2.reactions.is_empty());

        assert!(get_memo(&store, "C-001").unwrap().is_none());
        set_memo(&store, "C-001", "private note".into())
            .await
            .unwrap();
        assert_eq!(
            get_memo(&store, "C-001").unwrap().as_deref(),
            Some("private note")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn add_rejects_missing_parent_and_empty_body() {
        let (dir, store) = setup("valid").await;
        assert!(
            add_entry(&store, "C-001", "a".into(), "  ".into(), None)
                .await
                .is_err()
        );
        assert!(
            add_entry(&store, "C-001", "a".into(), "x".into(), Some(99))
                .await
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-234: pin 토글 — 캠페인 댓글도 quest 와 동일하게 지원.
    #[tokio::test]
    async fn toggle_pinned_roundtrip() {
        let (dir, store) = setup("pin").await;
        sqlx::query(
            "INSERT INTO campaigns (campaign_slug, title, status, display_order, created_at, updated_at)
             VALUES ('C-001', 't', 'active', 0, 'x', 'x')",
        )
        .execute(&store.index_pool)
        .await
        .unwrap();

        let e = add_entry(&store, "C-001", "a".into(), "결정".into(), None)
            .await
            .unwrap();
        assert!(!e.pinned);

        let on = toggle_pinned(&store, "C-001", e.id).await.unwrap();
        assert!(on.pinned);
        let cached: i64 =
            sqlx::query_scalar("SELECT pinned FROM campaign_comments WHERE entry_id = ?")
                .bind(e.id as i64)
                .fetch_one(&store.index_pool)
                .await
                .unwrap();
        assert_eq!(cached, 1);

        let off = toggle_pinned(&store, "C-001", e.id).await.unwrap();
        assert!(!off.pinned);

        assert!(toggle_pinned(&store, "C-001", 999).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
