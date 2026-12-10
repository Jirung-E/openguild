//! Quest mutation orchestration — SQL + file + journal.
//!
//! 각 함수는 `&Store` 받고 `AppResult<T>` 반환.
//! 호출자 (server routes / cli Backend::Local) 가 사용.

use crate::error::{AppError, AppResult};
use crate::events::{Phase, names as ev, payload};
use crate::lock::DocKey;
use crate::models::{
    AddPrerequisiteRequest, ChangeParentRequest, ChangeStatusRequest, ChangeTypeRequest,
    CreateQuestRequest, QuestRow, UpdateQuestRequest,
};
use crate::repo::{QuestFile, QuestFrontmatter, QuestRef, QuestRelations, auto};
use crate::services::quests as sql;
use crate::snapshot;
use crate::store::{Store, journal};
use serde_json::json;
use sqlx::SqlitePool;

/// 매 mutation 끝에 호출 — 자동 백업 정책 검토 + 필요시 snapshot.
/// snapshot 실패해도 mutation 결과엔 영향 X (stderr 경고만).
///
/// BUG-340: 변경이 쥔 잠금을 **받아서 먼저 푼다.** 백업은 길드 잠금을 스스로 잡으므로, 쥔 채 부르면
/// 제 잠금을 기다린다. 그래서 변경 함수의 **맨 끝**(이벤트를 다 낸 뒤)에서 부른다 — 풀리는 순간
/// 모아 둔 "기다리는" 플러그인 줄이 돌기 때문에, 이벤트가 그보다 늦으면 다음 잠금까지 밀린다.
async fn after_mutation(store: &Store, guard: crate::lock::MutationGuard) {
    drop(guard);
    // DEV-022: journal replay 중에는 auto-snapshot 억제. replay 도중 snapshot 이
    // journal 을 truncate 하면 아직 적용 안 한 ops 가 사라져 replay 가 깨진다.
    if store.is_replaying() {
        return;
    }
    let mut policy = snapshot::AutoSnapshotPolicy::from_env();
    // DEV-299 후속: Store 별 override 가 있으면 env/기본값보다 우선.
    let ov = store
        .auto_snapshot_ops_override
        .load(std::sync::atomic::Ordering::SeqCst);
    if ov > 0 {
        policy.max_ops_since_last = ov;
    }

    // DEV-299: 스냅샷 생성은 ~2초 걸린다(BUG-167 이 줄인 건 매 mutation 의
    // *검사* 비용이고, 임계치에 걸렸을 때의 실제 생성은 여전히 동기다).
    // 서버/GUI 처럼 프로세스가 살아 있는 환경에서는 백그라운드로 돌려 응답을
    // 막지 않는다. CLI 는 명령이 끝나면 런타임째 종료돼 spawn 한 task 가
    // 유실되므로 기본(동기)을 유지한다 — 그래서 opt-in 이다.
    if store.background_snapshots_enabled() {
        use std::sync::atomic::Ordering;
        // 이미 돌고 있으면 건너뛴다 — 연속 mutation 이 스냅샷을 겹쳐 실행하면
        // 디스크 I/O 가 중복되고 journal truncate 와 맞물릴 수 있다.
        // 다음 mutation 이 다시 판단하므로 스냅샷을 영구히 놓치지는 않는다.
        if store
            .snapshot_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let bg = store.clone();
        // DEV-401: 떼어 낸 작업은 요청의 "누가 일으켰나" 를 잃는다 — 그대로 들고 간다.
        let origin = crate::events::origin::current();
        tokio::spawn(crate::events::origin::scope(origin, async move {
            let result = snapshot::maybe_auto_snapshot(&bg, policy).await;
            bg.snapshot_in_flight.store(false, Ordering::SeqCst);
            report_snapshot(result);
        }));
        return;
    }

    report_snapshot(snapshot::maybe_auto_snapshot(store, policy).await);
}

/// DEV-299: 동기/백그라운드 양쪽이 같은 형식으로 보고하도록 분리.
fn report_snapshot(result: anyhow::Result<Option<crate::snapshot::SnapshotInfo>>) {
    match result {
        Ok(Some(info)) => {
            eprintln!(
                "[auto-backup] snapshot 생성됨: {} ({} bytes)",
                info.timestamp, info.size_bytes
            );
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!("[auto-backup] snapshot 실패 (mutation 자체는 성공): {e:#}");
        }
    }
}

/// BUG-343: 타입을 바꿔 이름이 바뀔 때 퀘스트 옆 파일(댓글 · 메모 · 첨부 목록)을 새 이름으로 옮긴다. 번호(DEV-433)는
/// 파일째 옮기므로 이어진다.
///
/// 새 이름에 이미 파일이 있으면 **덮지 않는다** — 옛 파일은 그대로 두고 이유를 남긴다. 번호는 다시 안 주므로
/// 보통은 일어나지 않는다(손으로 만든 파일 정도). 이름은 이미 DB 에서 바뀌었으므로 여기서 전체를 실패시키지 않는다.
pub(crate) fn move_sidecars(store: &Store, old_slug: &str, new_slug: &str) -> AppResult<()> {
    let p = &store.paths;
    for (from, to) in [
        (p.comments_path(old_slug), p.comments_path(new_slug)),
        (p.memo_path(old_slug), p.memo_path(new_slug)),
        (
            p.quest_attachments_meta_path(old_slug),
            p.quest_attachments_meta_path(new_slug),
        ),
    ] {
        if !from.exists() {
            continue;
        }
        if to.exists() {
            eprintln!(
                "[change_type] {} 이 이미 있어 {} 를 옮기지 않았습니다 — 손으로 합쳐 주세요",
                to.display(),
                from.display()
            );
            continue;
        }
        std::fs::rename(&from, &to).map_err(|e| {
            crate::error::AppError::Internal(anyhow::anyhow!(
                "{} → {} 옮기기 실패: {e}",
                from.display(),
                to.display()
            ))
        })?;
    }
    Ok(())
}

/// DEV-432: 퀘스트 행 id → 문서 열쇠. 지워진 것도 준다(되살리기). 없는 id 는 건너뛴다 — 없으면 변경이
/// 잠근 뒤 "없음" 으로 끝난다.
async fn quest_keys(store: &Store, ids: &[i64]) -> AppResult<Vec<DocKey>> {
    let mut out = Vec::new();
    for id in ids {
        let slug: Option<String> = sqlx::query_scalar(
            "SELECT qt.prefix || '-' || printf('%03d', q.number)
               FROM quests q JOIN quest_types qt ON q.quest_type_id = qt.id
              WHERE q.id = ?",
        )
        .bind(id)
        .fetch_optional(&store.index_pool)
        .await?;
        out.extend(slug.map(|s| DocKey::quest(&s)));
    }
    Ok(out)
}

/// DEV-432: 퀘스트 하나의 열쇠 — 대부분의 변경이 이것만 잠근다.
async fn quest_key(store: &Store, id: i64) -> AppResult<Vec<DocKey>> {
    quest_keys(store, &[id]).await
}

/// DEV-432: 부모 · 선행 관계를 **바꾸는** 변경끼리는 줄 세운다. 각자 제 문서만 잠그면 서로 다른 두 변경이
/// 따로따로는 괜찮은데 합치면 고리(A 의 부모가 B, B 의 부모가 A 의 자손)가 되는 것을 못 막는다.
fn tree_key() -> DocKey {
    DocKey::single("quest-tree")
}

/// DEV-432: 퀘스트 만들기 — 타입별 번호(counter)와 부모. 새 문서 자신은 번호를 받기 전에는 이름이 없고,
/// 번호를 쥔 동안 남이 같은 이름을 만들 수 없다.
async fn create_keys(store: &Store, type_id: i64, parent: Option<i64>) -> AppResult<Vec<DocKey>> {
    let prefix: Option<String> = sqlx::query_scalar("SELECT prefix FROM quest_types WHERE id = ?")
        .bind(type_id)
        .fetch_optional(&store.index_pool)
        .await?;
    let mut out: Vec<DocKey> = prefix
        .map(|p| DocKey::new("counter", p))
        .into_iter()
        .collect();
    out.extend(quest_keys(store, parent.as_slice()).await?);
    Ok(out)
}

/// DEV-432: 이 퀘스트와 부모 · 선행 · 후행으로 이어진 퀘스트(지워지지 않은 것).
async fn neighbour_ids(store: &Store, id: i64) -> AppResult<Vec<i64>> {
    let mut ids: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT q.id FROM quests q
         JOIN quest_dependencies d
           ON q.id = d.quest_id OR q.id = d.prerequisite_id
         WHERE (d.quest_id = ? OR d.prerequisite_id = ?)
           AND q.id != ? AND q.deleted_at IS NULL",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .fetch_all(&store.index_pool)
    .await?;
    ids.extend(parent_id_of(&store.index_pool, id).await?);
    Ok(ids)
}

/// DEV-432: 지우기 — 지울 것 전부, 그 부모 · 이웃, 떨어져 나갈 자식.
async fn delete_keys(store: &Store, id: i64, cascade_ids: &[i64]) -> AppResult<Vec<DocKey>> {
    let mut ids: Vec<i64> = std::iter::once(id)
        .chain(cascade_ids.iter().copied())
        .collect();
    for d in std::iter::once(id).chain(cascade_ids.iter().copied()) {
        ids.extend(neighbour_ids(store, d).await?);
    }
    let children: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM quests WHERE parent_quest_id = ? AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_all(&store.index_pool)
    .await?;
    ids.extend(children);
    let mut keys = quest_keys(store, &ids).await?;
    keys.push(tree_key());
    Ok(keys)
}

/// DEV-432: 되살리기 — 자신, 부모, 이웃. 부모 밑으로 돌아가므로 나무를 바꾸는 변경이다.
async fn restore_keys(store: &Store, id: i64) -> AppResult<Vec<DocKey>> {
    let mut ids = vec![id];
    ids.extend(neighbour_ids(store, id).await?);
    let mut keys = quest_keys(store, &ids).await?;
    keys.push(tree_key());
    Ok(keys)
}

/// DEV-432: 부모 바꾸기 — 자신, 옛 부모, 새 부모.
async fn parent_keys(store: &Store, id: i64, new_parent: Option<i64>) -> AppResult<Vec<DocKey>> {
    let mut ids = vec![id];
    ids.extend(parent_id_of(&store.index_pool, id).await?);
    ids.extend(new_parent);
    let mut keys = quest_keys(store, &ids).await?;
    keys.push(tree_key());
    Ok(keys)
}

/// DEV-435: 본문 파일의 번호(DEV-433) — 상세를 돌려줄 때 채운다. 편집하는 쪽이 들고 있다가 `base_version` 으로 보낸다.
pub fn file_version(store: &Store, slug: &str) -> u64 {
    crate::repo::version::read(
        &store.paths.quest_path(slug),
        crate::repo::version::Place::Frontmatter,
    )
}

/// DEV-435: 퀘스트 저장을 지금 상태와 맞춘다 — 이름이 바뀌었거나 지워졌으면 거부, 번호가 다르면 거부, 본문은
/// 그사이 바뀐 것과 합친다. 확인용 칸은 비워서 돌려준다(journal 에 안 남게).
async fn guard_quest_edit(store: &Store, id: i64, body: &mut UpdateQuestRequest) -> AppResult<()> {
    use crate::error::EditConflict;
    let expected = body.expected_id.take();
    let base = body.base_description.take();
    let base_version = body.base_version.take();
    if expected.is_none() && base.is_none() && base_version.is_none() {
        return Ok(());
    }
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT qt.prefix || '-' || printf('%03d', q.number), q.deleted_at
           FROM quests q JOIN quest_types qt ON q.quest_type_id = qt.id
          WHERE q.id = ?",
    )
    .bind(id)
    .fetch_optional(&store.index_pool)
    .await?;
    let Some((slug, deleted_at)) = row else {
        return Err(AppError::NotFound(format!("quest {id} not found")));
    };
    let refuse = |reason: &'static str, message: String, new_id: Option<String>| {
        Err(AppError::EditConflict(Box::new(EditConflict {
            reason,
            message,
            current: None,
            segments: Vec::new(),
            new_id,
        })))
    };
    if let Some(exp) = &expected {
        if deleted_at.is_some() {
            return refuse(
                "deleted",
                crate::tf!(
                    "{exp} 은 편집하는 사이 삭제되었습니다",
                    "{exp} was deleted while you were editing"
                ),
                None,
            );
        }
        if *exp != slug {
            return refuse(
                "renamed",
                crate::tf!(
                    "{exp} 은 편집하는 사이 {slug} 로 바뀌었습니다",
                    "{exp} became {slug} while you were editing"
                ),
                Some(slug.clone()),
            );
        }
    }
    let path = store.paths.quest_path(&slug);
    let current = || {
        QuestFile::read(&path)
            .map(|q| q.description)
            .unwrap_or_default()
    };
    super::check_base_version(
        &path,
        crate::repo::version::Place::Frontmatter,
        base_version,
        current,
        &slug,
    )?;
    if base.is_some()
        && let Some(mine) = body.description.take()
    {
        body.description = Some(super::resolve_edit(
            &current(),
            base.as_deref(),
            mine,
            &slug,
        )?);
    }
    Ok(())
}

/// 새 quest 생성. 영향:
/// - 새 파일 `.guild/quests/{slug}.md` 생성.
/// - parent 가 지정되었으면 그 quest 파일의 auto 블록 갱신 (sub-quest 목록에 추가).
pub async fn create_quest(store: &Store, mut body: CreateQuestRequest) -> AppResult<QuestRow> {
    // DEV-407: 바뀌기 **전에** 묻는다 — 막을지, 들어갈 값을 고칠지. 잠금 **전에** 묻는 이유:
    // 플러그인이 답하는 동안 다른 작업을 세우지 않기 위해서다(밖으로 나갈 수도 있는 시간이다).
    let pre = store.ask_pre(ev::QUEST_CREATED, || {
        json!({
            "quest": {
                "title": body.title,
                "status": body.status_slug,
                "urgency": body.urgency.unwrap_or(3),
            }
        })
    });
    // DEV-465: 막았거나 플러그인이 대신 처리했다.
    if let Some(e) = pre.refusal() {
        return Err(e);
    }
    if let Some(t) = pre.text("title") {
        body.title = t;
    }
    if let Some(u) = pre.int("urgency") {
        body.urgency = Some(u);
    }
    let (type_id, parent) = (body.quest_type_id, body.parent_quest_id);
    let _g = super::lock_resolved(store, || create_keys(store, type_id, parent)).await?;
    // 1. journal append (의도 기록).
    let _ = journal::append(
        &store.journal_pool,
        "create_quest",
        &body,
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    // 2. SQL mutation (기존 검증 + INSERT 재사용).
    let parent_id = body.parent_quest_id;
    // BUG-389: 번호는 파일 기준 — 캐시가 뒤처져도 있는 파일을 덮어쓰지 않는다.
    let floor = last_number_in_files(store, type_id).await?;
    let quest = sql::create_after(&store.index_pool, body, floor).await?;
    let path = store.paths.quest_path(&quest.quest_id);
    if path.exists() {
        sqlx::query("DELETE FROM quests WHERE id = ?")
            .bind(quest.id)
            .execute(&store.index_pool)
            .await?;
        return Err(refuse_existing_file(&quest.quest_id, &path));
    }

    // 3. 새 파일 작성. description 은 create body 가 명시 (Some 또는 None).
    write_quest_file(store, &quest, true).await?;

    // 3b. DEV-242: type 파일 counter 도 함께 갱신 — 이전엔 DB(quest_counters)
    // 만 올라가고 파일은 `check counters --fix` 를 수동 실행해야만 갱신돼
    // file-truth 원칙(§1: mutation 은 파일+DB 동시 기록)과 어긋난 채 낡았음.
    sync_type_counter_file(store, &quest.type_prefix, quest.number).await;

    // 4. parent 있으면 부모 파일의 auto 블록 갱신. parent description 은 안 건드림.
    if let Some(pid) = parent_id {
        let parent = sql::fetch_by_id(&store.index_pool, pid).await?;
        write_quest_file(store, &parent, false).await?;
    }

    // DEV-501: 새 문서의 본문 cross-link 도 바로 색인한다 — 고칠 때만 했더니 만든 본문의 링크는 reindex
    // 전까지 "이 문서를 참고하는 문서" 에 안 나왔다.
    let _ = crate::ops::backlinks::refresh_for(
        store,
        crate::repo::crosslink::DocKind::Quest,
        &quest.quest_id,
    )
    .await;

    // DEV-374: 성공한 뒤에만 낸다. journal 은 위에서 **의도**를 먼저 적었지만
    // 이벤트는 일어난 일만 실어야 한다.
    store.emit_post(
        ev::QUEST_CREATED,
        || json!({ "quest": payload::quest(&quest) }),
    );
    after_mutation(store, _g).await;
    Ok(quest)
}

/// BUG-389: 새 문서가 있는 파일을 덮으려 하면 멈춘다. 번호를 파일에서 받으니 나오지 않아야 할 일이고, 나오더라도
/// 사라지는 것보다 실패가 낫다.
pub(crate) fn refuse_existing_file(slug: &str, path: &std::path::Path) -> AppError {
    AppError::BadRequest(crate::tf!(
        "{slug} 파일이 이미 있어 새로 만들지 않았습니다: {} — `openguild reindex` 를 돌린 뒤 다시 하세요",
        "{slug} already exists on disk, so nothing was created: {} — run `openguild reindex` and retry",
        path.display()
    ))
}

/// BUG-389: 이 타입의 마지막 번호를 **파일에서** — `types/{타입}.toml` 카운터와 `quests/{타입}-NNN.md` 중 큰 쪽
/// (도서관의 `allocate_number` 와 같은 방식). soft-delete 된 문서도 파일이 남아 있으니 센다.
async fn last_number_in_files(store: &Store, type_id: i64) -> AppResult<i64> {
    let prefix: Option<String> = sqlx::query_scalar("SELECT prefix FROM quest_types WHERE id = ?")
        .bind(type_id)
        .fetch_optional(&store.index_pool)
        .await?;
    let Some(prefix) = prefix else {
        return Ok(0); // 없는 타입 — 뒤의 INSERT 가 알린다.
    };
    last_number_of_prefix(store, &prefix)
}

fn last_number_of_prefix(store: &Store, prefix: &str) -> AppResult<i64> {
    let counter = crate::repo::TypeFile::read(store.paths.type_path(prefix))
        .map(|tf| tf.counter.last_number)
        .unwrap_or(0);
    let files = crate::repo::fs::list_quest_body_files(store.paths.quests_dir())
        .map_err(AppError::Internal)?;
    let wanted = format!("{}-", prefix.to_ascii_uppercase());
    let in_files = files
        .iter()
        .filter_map(|p| p.file_stem()?.to_str())
        .filter_map(|stem| {
            stem.to_ascii_uppercase()
                .strip_prefix(&wanted)?
                .parse::<i64>()
                .ok()
        })
        .max()
        .unwrap_or(0);
    Ok(counter.max(in_files))
}

/// DEV-242: `.guild/types/{prefix}.toml` 의 `[counter].last_number` 를 새로
/// 부여된 번호로 끌어올린다(파일 값이 더 크면 보존 — 단조 증가). 실패는
/// 경고만 — 번호 부여의 실제 정합성은 DB counter + self-heal 이 담당하고,
/// 파일 counter 는 백업/표시 값이라 생성 자체를 막을 이유가 없음.
async fn sync_type_counter_file(store: &Store, prefix: &str, number: i64) {
    // REQ-003: read → compare → write 가 SQLite 카운터 트랜잭션 **바깥**이라
    // 동시 생성 시 디스크 카운터가 역행할 수 있었다(위 주석이 보장한다는
    // 단조증가 위반). 부르는 진입점이 쥔 잠금이 막는다 — 여기서 또 잡으면 교착.
    let path = store.paths.type_path(prefix);
    match crate::repo::TypeFile::read(&path) {
        Ok(mut tf) => {
            if tf.counter.last_number < number {
                tf.counter.last_number = number;
                if let Err(e) = tf.write(&path) {
                    tracing::warn!("type counter 파일 갱신 실패 ({prefix}): {e:#}");
                    return;
                }
                // BUG-177: 파일을 썼으면 mtime 캐시도 갱신해야 한다. 안 하면 다음
                // `check drift` 가 "파일이 캐시보다 새롭다"고 **거짓 경고**를
                // 내고(퀘스트를 만들 때마다), 사용자가 `--resync` 를 돌려 전체
                // reindex 를 유발한다 — DEV-246 으로 줄인 비용을 되돌리는 셈.
                // 댓글/메모 쓰기 경로가 이미 쓰는 것과 같은 패턴.
                let _ = crate::file_mtime::touch(store, &path).await;
            }
        }
        Err(e) => tracing::warn!("type 파일 읽기 실패 ({prefix}): {e:#}"),
    }
}

/// REQ-010: 목록 조회 — 첨부 **이름** 검색까지 지원한다.
///
/// 첨부는 index.db 캐시가 없고 사이드카 JSON 뿐이라(BUG-188 로 blob 폐기) SQL 로
/// 직접 걸 수 없다. 사이드카는 *첨부가 있는 문서만* 가지므로 훑는 비용이 작다
/// (실측: 퀘스트 607개에 사이드카 2개, 0.54ms). 여기서 토큰별 매치 slug 를 만들어
/// 서비스에 넘긴다.
///
/// 이 사전 스캔을 **한 곳에만** 두려고 ops 에 뒀다 — CLI/서버/GUI 세 호출부가
/// 각자 하면 갈라진다.
pub async fn list_quests(
    store: &Store,
    query: &crate::models::ListQuery,
) -> AppResult<Vec<QuestRow>> {
    if !query.search_attachments {
        return crate::services::quests::list(&store.index_pool, query).await;
    }
    let tokens: Vec<String> = query
        .search
        .as_deref()
        .unwrap_or("")
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect();

    // 사이드카 전수 스캔 — (slug, 첨부 이름들).
    let mut per_doc: Vec<(String, Vec<String>)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(store.paths.quests_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(slug) = name.strip_suffix(".attachments.json") else {
                continue;
            };
            let names: Vec<String> = crate::ops::attachments::list_quest_attachments(store, slug)
                .into_iter()
                .map(|a| a.name)
                .collect();
            if !names.is_empty() {
                per_doc.push((slug.to_string(), names));
            }
        }
    }

    let matches: Vec<Vec<String>> = tokens
        .iter()
        .map(|tok| {
            per_doc
                .iter()
                .filter(|(_, names)| names.iter().any(|n| crate::loose::contains(n, tok)))
                .map(|(slug, _)| slug.clone())
                .collect()
        })
        .collect();

    crate::services::quests::list_with_attachment_matches(&store.index_pool, query, &matches).await
}

/// Quest 의 title / description / urgency 수정.
pub async fn update_quest(
    store: &Store,
    id: i64,
    mut body: UpdateQuestRequest,
) -> AppResult<QuestRow> {
    let _g = super::lock_resolved(store, || quest_key(store, id)).await?;
    // DEV-435: 잠금 안에서 — 그사이 남이 고친 본문 · 바뀐 이름과 맞춘다. journal 에는 맞춘 결과만 남는다.
    guard_quest_edit(store, id, &mut body).await?;
    let _ = journal::append(
        &store.journal_pool,
        "update_quest",
        &json!({ "id": id, "body": body }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    // DEV-066: description 이 mutation 의 명시적 대상인지 (file→DB sync 분기용).
    let description_explicit = body.description.is_some();
    let quest = sql::update(&store.index_pool, id, body).await?;
    write_quest_file(store, &quest, description_explicit).await?;
    // REQ-008: 이 문서가 내보내는 cross-link 재계산 — BUG-189 가 doc_history 를
    // 즉시 투영한 것과 같은 이유다(reindex 전까지 반영 안 되면 없는 기능과 같다).
    let _ = crate::ops::backlinks::refresh_for(
        store,
        crate::repo::crosslink::DocKind::Quest,
        &quest.quest_id,
    )
    .await;
    store.emit_post(
        ev::QUEST_UPDATED,
        || json!({ "quest": payload::quest(&quest) }),
    );
    after_mutation(store, _g).await;
    Ok(quest)
}

/// DEV-076: 희망 / 필수 기한 변경 — DB 갱신 + 파일 sync.
///
/// 각 인자: `Some(Some(date))` = 설정, `Some(None)` = 해제, `None` = 변경 없음.
pub async fn set_due_dates(
    store: &Store,
    id: i64,
    desired_due: Option<Option<String>>,
    required_due: Option<Option<String>>,
) -> AppResult<QuestRow> {
    let _g = super::lock_resolved(store, || quest_key(store, id)).await?;
    let _ = journal::append(
        &store.journal_pool,
        "set_due_dates",
        &json!({ "id": id, "desired_due": desired_due, "required_due": required_due }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    // DEV-386: 이전 값은 바꾸기 **전에만** 읽을 수 있다. 구독자가 없으면
    // 조회조차 안 한다(`events_wanted` 게이트).
    let (old_desired, old_required) =
        if store.events_wanted(ev::QUEST_DUE_CHANGED, crate::events::Phase::Post) {
            match sql::fetch_by_id(&store.index_pool, id).await {
                Ok(before) => (before.desired_due, before.required_due),
                Err(_) => (None, None),
            }
        } else {
            (None, None)
        };
    let quest = sql::set_due_dates(&store.index_pool, id, desired_due, required_due).await?;
    write_quest_file(store, &quest, false).await?;
    store.emit_post(ev::QUEST_DUE_CHANGED, || {
        json!({
            "quest": payload::quest(&quest),
            // DEV-386: 새 값만 있고 **이전 값이 없었다** — "당겨졌나 밀렸나" 를
            // 구독자가 알 수 없다. 다른 변경 이벤트와 같은 `change` 모양으로.
            "change": payload::change(
                json!({ "desired": old_desired, "required": old_required }),
                json!({ "desired": quest.desired_due, "required": quest.required_due }),
            ),
        })
    });
    after_mutation(store, _g).await;
    Ok(quest)
}

/// DEV-068: 한 quest 의 tags 전체 교체. file frontmatter + DB 캐시 모두 갱신.
///
/// 입력 tags 는 trim + 빈 문자열 제거 + 중복 제거 후 stable order 보존
/// (들어온 순서대로, 같은 tag 의 첫 등장만). 새 tags 가 비면 frontmatter
/// 에서 키 자체 생략.
pub async fn set_quest_tags(store: &Store, id: i64, tags: Vec<String>) -> AppResult<QuestRow> {
    let _g = super::lock_resolved(store, || quest_key(store, id)).await?;
    let quest = set_quest_tags_locked(store, id, tags).await?;
    after_mutation(store, _g).await;
    Ok(quest)
}

/// BUG-287: 태그를 붙이고 뗀다 — 잠금을 쥔 채 **지금** 파일의 목록에 적용한다.
/// 저널에는 결과 전체가 `set_quest_tags` 로 남는다(복원 재생이 그대로 쓴다).
pub async fn edit_quest_tags(store: &Store, id: i64, edit: super::TagEdit) -> AppResult<QuestRow> {
    let _g = super::lock_resolved(store, || quest_key(store, id)).await?;
    let quest = sql::fetch_by_id(&store.index_pool, id).await?;
    let current = list_quest_tags(store, &quest.quest_id)?;
    let quest = set_quest_tags_locked(store, id, edit.apply(current)).await?;
    after_mutation(store, _g).await;
    Ok(quest)
}

async fn set_quest_tags_locked(store: &Store, id: i64, tags: Vec<String>) -> AppResult<QuestRow> {
    use std::collections::HashSet;

    // 정규화: trim + 빈 거 제거 + 중복 제거 (순서 보존).
    let mut seen: HashSet<String> = HashSet::new();
    let normalized: Vec<String> = tags
        .into_iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .filter(|t| seen.insert(t.clone()))
        .collect();

    let _ = journal::append(
        &store.journal_pool,
        "set_quest_tags",
        &json!({ "id": id, "tags": &normalized }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    let mut quest = sql::fetch_by_id(&store.index_pool, id).await?;

    // 1) DB 캐시 갱신 — 트랜잭션 안에서 wipe + INSERT.
    let mut tx = crate::db::begin_write(&store.index_pool)
        .await
        .map_err(|e| crate::error::AppError::Internal(anyhow::anyhow!("begin tx: {e}")))?;
    sqlx::query("DELETE FROM quest_tags WHERE quest_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| crate::error::AppError::Internal(anyhow::anyhow!("clear quest_tags: {e}")))?;
    for tag in &normalized {
        sqlx::query("INSERT INTO quest_tags (quest_id, tag) VALUES (?, ?)")
            .bind(id)
            .bind(tag)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                crate::error::AppError::Internal(anyhow::anyhow!("insert quest_tags: {e}"))
            })?;
    }
    tx.commit()
        .await
        .map_err(|e| crate::error::AppError::Internal(anyhow::anyhow!("commit tx: {e}")))?;
    // DEV-381: 행은 태그를 쓰기 **전에** 읽었다 — 방금 쓴 값으로 덮지 않으면
    // `quest.tags_changed` 가 옛 태그를 싣는다(반환값도 마찬가지).
    quest.tags = normalized.clone();

    // 2) 파일 frontmatter 갱신 — write_quest_file 이 existing tags 보존하므로
    //    여기선 직접 frontmatter 갱신 후 다시 read 해서 강제 sync.
    //    가장 단순: write_quest_file 한 번 호출하기 전 파일의 tags 를 새 값으로
    //    덮어쓰기 — 파일 한 번 더 read + write.
    let path = store.paths.quest_path(&quest.quest_id);
    if let Ok(mut qf) = crate::repo::QuestFile::read(&path) {
        qf.frontmatter.tags = normalized.clone();
        qf.write(&path).map_err(crate::error::AppError::Internal)?;
    }

    // set_quest_tags 에선 sql:: 함수가 따로 없어 write_quest_file 만으로는
    // tags 갱신 안 됨 (existing 보존). 그래서 위에서 직접 frontmatter 수정.
    store.emit_post(
        ev::QUEST_TAGS_CHANGED,
        || json!({ "quest": payload::quest(&quest) }),
    );
    Ok(quest)
}

/// Quest frontmatter의 태그를 저장 순서 그대로 반환한다. `quest_tags`는 검색용
/// projection이라 순서 컬럼이 없으므로 전용 태그 조회에는 파일 진리원을 쓴다.
pub fn list_quest_tags(store: &Store, slug: &str) -> AppResult<Vec<String>> {
    let path = store.paths.quest_path(slug);
    let quest = crate::repo::QuestFile::read(&path)
        .map_err(|e| crate::error::AppError::read_failed(slug, e))?;
    Ok(quest.frontmatter.tags)
}

/// BUG-389: 플러그인에게 보여 줄 현재 모습 — 밖에서 고친 파일을 먼저 읽는다. 답을 기다리는 동안 다른 작업을
/// 세우지 않으려고 잠금은 바로 푼다. 파일을 못 읽으면 물을 것이 없다 — 곧이어 쓰기가 같은 이유로 거부된다.
async fn fresh_row_for_pre(store: &Store, id: i64) -> Option<QuestRow> {
    let q = sql::fetch_by_id(&store.index_pool, id).await.ok()?;
    let lock = store.lock_docs(&[DocKey::quest(&q.quest_id)]).await.ok()?;
    drop(lock);
    sql::fetch_by_id(&store.index_pool, id).await.ok()
}

/// 상태 변경.
/// DEV-407: 상태를 바꾸기 전에 플러그인에게 묻는다 — 막을 이유가 있으면 그 문장.
///
/// **잠금 밖에서** 부른다(답이 밖으로 나갔다 올 수도 있는 시간이다). 묻는 데 쓸 현재 상태를
/// 읽는 것도 여기 안에 둔다 — 잠금 안에서 하는 검증용 읽기와 구분된다.
async fn ask_status_pre(store: &Store, id: i64, to: &str) -> Option<crate::error::AppError> {
    if !store.events_wanted(ev::QUEST_STATUS_CHANGED, Phase::Pre) {
        return None;
    }
    let q = fresh_row_for_pre(store, id).await?;
    store
        .ask_pre(ev::QUEST_STATUS_CHANGED, || {
            json!({
                "quest": payload::quest(&q),
                "change": payload::change(q.status_slug.clone(), to.to_string()),
            })
        })
        .refusal()
}

pub async fn change_status(
    store: &Store,
    id: i64,
    body: ChangeStatusRequest,
) -> AppResult<QuestRow> {
    // DEV-407: 바뀌기 전에 묻는다 — "리뷰 태그가 없으면 완료 못 함" 같은 규칙이 여기 붙는다.
    if let Some(e) = ask_status_pre(store, id, &body.status_slug).await {
        return Err(e);
    }
    // DEV-463: 든 캠페인의 이력에도 쓴다('연결 퀘스트 모두 완료') — 그 캠페인들도 잠근다.
    let _g = super::lock_resolved(store, || async move {
        let mut keys = quest_key(store, id).await?;
        keys.extend(super::campaigns::campaign_keys_of_quest(store, id).await?);
        Ok(keys)
    })
    .await?;
    // BUG-011: no-op (현재 상태 == 요청 상태) 면 일찍 반환 — journal/history/
    // updated_at 모두 변동 없음.
    // DEV-048: slug 기반 비교로 변경 — body.status_slug 와 현재 status.slug 직접 비교.
    let old_status_slug: Option<String> = sqlx::query_scalar(
        "SELECT s.slug
         FROM quests q JOIN quest_statuses s ON s.id = q.status_id
         WHERE q.id = ?",
    )
    .bind(id)
    .fetch_optional(&store.index_pool)
    .await?;

    if old_status_slug.as_deref() == Some(body.status_slug.as_str()) {
        // 이미 그 상태 — 그대로 반환. quest_history 기록 X.
        return sql::fetch_by_id(&store.index_pool, id).await;
    }

    // DEV-142: 완료(counts_as_done=true) 상태로의 전환은 미해결 토론(discussion)
    // 댓글이 하나라도 있으면 차단 — CLI / GUI 공통 게이트. 댓글은 file 진리원에서
    // 직접 확인 (discussion/resolved 는 마커 attr, DB 캐시 컬럼 없음).
    let target_counts_as_done: Option<bool> =
        sqlx::query_scalar("SELECT counts_as_done FROM quest_statuses WHERE slug = ?")
            .bind(&body.status_slug)
            .fetch_optional(&store.index_pool)
            .await?;
    if target_counts_as_done == Some(true) {
        let slug: Option<String> = sqlx::query_scalar(
            "SELECT qt.prefix || '-' || printf('%03d', q.number)
             FROM quests q JOIN quest_types qt ON q.quest_type_id = qt.id
             WHERE q.id = ?",
        )
        .bind(id)
        .fetch_optional(&store.index_pool)
        .await?;
        if let Some(slug) = slug {
            let entries = crate::repo::comments::read_entries(&store.paths, &slug)
                .map_err(crate::error::AppError::Internal)?;
            let unresolved: Vec<u64> = entries
                .iter()
                .filter(|e| e.discussion && !e.resolved)
                .map(|e| e.id)
                .collect();
            if !unresolved.is_empty() {
                let ids = unresolved
                    .iter()
                    .map(|i| format!("#{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let e = crate::error::AppError::BadRequest(crate::tf!(
                    "미해결 토론(discussion) 댓글 {}개({ids})를 먼저 resolve 해야 \
                     완료 상태로 전환할 수 있습니다.",
                    "resolve the {} open discussion comment(s) ({ids}) before moving to a done status.",
                    unresolved.len()
                ));
                // DEV-381: **실패도 이벤트다.** [[DEV-373]] 이 "이벤트 수를 안
                // 늘리고 `ok`/`error` 만 갈린다" 로 확정했는데, 지금까지
                // `emit_post_failed` 의 호출 지점이 0곳이라 구독자는 성공만
                // 봤다. 사용자가 실제로 부딪히는 거부부터 채운다.
                store.emit_post_failed(ev::QUEST_STATUS_CHANGED, &e, || {
                    json!({
                        "quest": payload::quest_ref(&slug),
                        "change": payload::change(
                            old_status_slug.clone(),
                            Some(body.status_slug.clone()),
                        ),
                    })
                });
                return Err(e);
            }
        }
    }

    let _ = journal::append(
        &store.journal_pool,
        "change_status",
        &json!({ "id": id, "status_slug": body.status_slug }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    let new_status_slug = body.status_slug.clone();
    let campaigns_before = super::campaigns::quests_done_before(store, id).await?;
    let quest = sql::change_status(&store.index_pool, id, body).await?;

    // BUG-395: 파일을 먼저 쓴다 — 실패하면 기록도 남기지 않는다(전에는 기록이 먼저 남아 파일과 어긋났다).
    write_quest_file(store, &quest, false).await?;
    // DEV-013: history 기록. DEV-041: ts 명시 bind. DEV-042: status slug 저장.
    // DEV-049: quest_slug 도 함께 저장. DEV-048: new_status_slug 는 body 에서 그대로.
    let ts = crate::time::now_local_iso8601();
    sqlx::query(
        "INSERT INTO quest_history (quest_id, quest_slug, ts, op, old_value, new_value) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(&quest.quest_id)
    .bind(&ts)
    .bind("change_status")
    .bind(&old_status_slug)
    .bind(&new_status_slug)
    .execute(&store.index_pool)
    .await?;
    // DEV-180: 파일 사이드카에도 append — 파일이 진리원, quest_history 는 캐시.
    crate::repo::history::append(
        &store.paths,
        &quest.quest_id,
        &crate::repo::history::HistoryEntry {
            ts: ts.clone(),
            op: "change_status".into(),
            old: old_status_slug.clone(),
            new: Some(new_status_slug.clone()),
        },
    )
    .map_err(crate::error::AppError::Internal)?;

    super::campaigns::note_quests_all_done(store, &campaigns_before).await?;
    store.emit_post(ev::QUEST_STATUS_CHANGED, || {
        json!({
            "quest": payload::quest(&quest),
            "change": payload::change(old_status_slug.clone(), quest.status_slug.clone()),
        })
    });
    after_mutation(store, _g).await;
    Ok(quest)
}

/// DEV-055: quest 의 type 변경.
///
/// slug 가 바뀌므로 (예 `DEV-001` → `BUG-013`) cascade 가 필요:
/// 1. SQL: `quests.quest_type_id` / `number` 갱신, `quest_history.quest_slug`,
///    `quest_positions.quest_slug` 도 cascade (services::change_type 가 담당).
/// 2. 본 함수가 추가로:
///    - quest_history INSERT — op="change_type", old_slug → new_slug 기록.
///    - 파일: `.guild/quests/<old_slug>.md` → `<new_slug>.md` rename.
///    - 관련 quest 들 (parent / sub / prereq / dependent) 의 .md 파일 auto-block
///      재생성 — 그쪽이 본인을 mention 하던 게 새 slug 로 갱신되어야.
///
/// **본문 안 자유 텍스트 mention** (예 다른 quest 의 description 에 "DEV-001
/// 참조" 같은 게 적힌 것) 은 자동 갱신 X — 사용자 결정 (DEV-055 본문 정책).
/// 사용자가 grep + replace 필요 시 직접.
pub async fn change_quest_type(
    store: &Store,
    id: i64,
    body: ChangeTypeRequest,
) -> AppResult<QuestRow> {
    // DEV-432: 이름(번호)이 바뀌고 보드 위치 · 번호 파일까지 고친다 — 길드 독점.
    let _g = store.lock_guild().await?;
    crate::incremental::sync_before_guild_write(store).await?;
    let _ = journal::append(
        &store.journal_pool,
        "change_quest_type",
        &json!({ "id": id, "new_type_prefix": &body.new_type_prefix }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    let (quest, old_slug, new_slug) = sql::change_type_after(
        &store.index_pool,
        id,
        &body.new_type_prefix,
        last_number_of_prefix(store, &body.new_type_prefix)?,
    )
    .await?;

    // NoOp (같은 type) — 추가 작업 없이 반환.
    if old_slug == new_slug {
        return Ok(quest);
    }

    // BUG-286: 보드 위치 파일의 키도 옮긴다. `positions.json` 은 slug 로 키를 잡으므로,
    // 안 옮기면 다음 reindex 가 옛 slug 로 찾다가 못 찾아 이 퀘스트의 위치를 버린다.
    // 실패해도 타입 변경 자체는 이미 끝났다 — 위치를 잃는 것은 UI 상태 손실이지
    // 데이터 손상이 아니므로, 여기서 전체를 실패시키지 않는다.
    let _ =
        crate::repo::positions::rename_keys(&store.paths, &[(old_slug.clone(), new_slug.clone())]);
    // DEV-443: 형광펜도 slug 로 키를 잡는다 — 같은 이유로 옮긴다.
    let _ = crate::repo::highlights::rename_targets(
        &store.paths,
        &[(format!("quest:{old_slug}"), format!("quest:{new_slug}"))],
    );

    // history INSERT — type 변경 자체를 audit.
    let ts = crate::time::now_local_iso8601();
    sqlx::query(
        "INSERT INTO quest_history (quest_id, quest_slug, ts, op, old_value, new_value)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(&new_slug)
    .bind(&ts)
    .bind("change_type")
    .bind(&old_slug)
    .bind(&new_slug)
    .execute(&store.index_pool)
    .await?;
    // DEV-180: 사이드카도 rename cascade 후 append (파일이 진리원).
    crate::repo::history::rename(&store.paths, &old_slug, &new_slug)
        .map_err(crate::error::AppError::Internal)?;
    // BUG-343: 댓글 · 메모 · 첨부 목록도 같은 문서다 — 안 옮기면 옛 이름에 남아 아무 퀘스트에도 안 붙는다.
    move_sidecars(store, &old_slug, &new_slug)?;
    // BUG-389: 캠페인 파일의 연결도 이름으로 적혀 있다 — 안 고치면 다음 재색인에 끊긴다.
    crate::ops::campaigns::rename_linked_quests(store, &[(old_slug.clone(), new_slug.clone())])
        .await?;
    crate::repo::history::append(
        &store.paths,
        &new_slug,
        &crate::repo::history::HistoryEntry {
            ts: ts.clone(),
            op: "change_type".into(),
            old: Some(old_slug.clone()),
            new: Some(new_slug.clone()),
        },
    )
    .map_err(crate::error::AppError::Internal)?;

    // 파일: 새 slug 로 새 파일 쓰고 옛 파일 삭제.
    let old_path = store.paths.quest_path(&old_slug);
    let new_path = store.paths.quest_path(&new_slug);
    // DEV-066: rename 이라 path 도 새 경로 — 파일 본문이 옛 경로에 있으므로
    // 옛 파일에서 description 을 미리 읽어 보존. 옛 파일 삭제 직전.
    // 새 경로엔 파일이 없으니 false 모드로는 file→DB sync 가 안 됨.
    // 미리 보존된 description 을 직접 DB sync 후 write.
    if let Ok(old_qf) = QuestFile::read(&old_path)
        && !old_qf.description.trim().is_empty()
    {
        let db_desc = quest.description.as_deref().unwrap_or("");
        if old_qf.description != db_desc {
            sqlx::query("UPDATE quests SET description = ? WHERE id = ?")
                .bind(&old_qf.description)
                .bind(quest.id)
                .execute(&store.index_pool)
                .await?;
        }
    }
    let quest = sql::fetch_by_id(&store.index_pool, quest.id).await?;
    // DEV-433: 새 이름으로 **옮긴 뒤** 쓴다 — 같은 문서라 번호가 이어지고, 쓰기가 옛 파일의 태그를 읽어
    // 보존한다(새 경로에 새로 쓰면 둘 다 잃었다).
    if old_path != new_path && old_path.exists() && !new_path.exists() {
        std::fs::rename(&old_path, &new_path).map_err(|e| {
            crate::error::AppError::Internal(anyhow::anyhow!("퀘스트 파일 이름 바꾸기 실패: {e}"))
        })?;
    }
    write_quest_file(store, &quest, true).await?; // new_path (description 이미 sync 됨)
    if old_path != new_path {
        let _ = std::fs::remove_file(&old_path);
    }
    // DEV-242: 대상 type 에 새 번호가 부여됐으므로 그 type 파일 counter 도 갱신.
    sync_type_counter_file(store, &quest.type_prefix, quest.number).await;

    // 관련 quest 파일 갱신 — auto-block 안 sub-quests / prerequisites / parent
    // 표기에 본인 slug 가 들어가므로 새 slug 로 갱신되어야.
    let related_ids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT q.id FROM quests q
        WHERE q.deleted_at IS NULL
          AND (
            -- 본인의 parent
            q.id = (SELECT parent_quest_id FROM quests WHERE id = ?1)
            -- 본인의 sub-quest 들
            OR q.parent_quest_id = ?1
            -- 본인의 prereq 들
            OR q.id IN (SELECT prerequisite_id FROM quest_dependencies WHERE quest_id = ?1)
            -- 본인을 prereq 으로 갖는 quest 들 (dependent)
            OR q.id IN (SELECT quest_id FROM quest_dependencies WHERE prerequisite_id = ?1)
          )
        "#,
    )
    .bind(id)
    .fetch_all(&store.index_pool)
    .await?;

    for rid in related_ids {
        if let Ok(q) = sql::fetch_by_id(&store.index_pool, rid).await {
            write_quest_file(store, &q, false).await?;
        }
    }

    store.emit_post(ev::QUEST_TYPE_CHANGED, || {
        json!({
            "quest": payload::quest(&quest),
            // DEV-386: 이 이벤트는 **무엇에서 무엇으로** 가 전부인데 그게 없었다.
            "change": payload::change(
                old_slug.split('-').next().unwrap_or("").to_string(),
                quest.type_prefix.clone(),
            ),
            // 타입이 바뀌면 **공개 식별자 자체가 바뀐다**(DEV-001 → BUG-001).
            // 이걸 안 알리면 구독자는 새 퀘스트가 생긴 줄 안다.
            "renamed": payload::change(old_slug.clone(), new_slug.clone()),
        })
    });
    after_mutation(store, _g).await;
    Ok(quest)
}

/// 부모 변경 (또는 분리).
/// 영향: 본인 / 옛 부모 (sub 목록 변화) / 새 부모 (sub 추가).
pub async fn change_parent(
    store: &Store,
    id: i64,
    body: ChangeParentRequest,
) -> AppResult<QuestRow> {
    let new_parent = body.parent_quest_id;
    let _g = super::lock_resolved(store, || parent_keys(store, id, new_parent)).await?;
    let _ = journal::append(
        &store.journal_pool,
        "change_parent",
        &json!({ "id": id, "parent_quest_id": body.parent_quest_id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    // 옛 부모 id 확보 (SQL 호출 전).
    let old_parent_id = parent_id_of(&store.index_pool, id).await?;
    // DEV-386: 이벤트에는 내부 id 가 아니라 공개 식별자를 싣는다.
    let slug_of = async |pid: Option<i64>| -> Option<String> {
        match pid {
            Some(p) => sql::fetch_by_id(&store.index_pool, p)
                .await
                .ok()
                .map(|q| q.quest_id),
            None => None,
        }
    };
    let old_parent_slug = slug_of(old_parent_id).await;
    let new_parent_slug = slug_of(body.parent_quest_id).await;
    let new_parent_id = body.parent_quest_id;

    let quest = sql::change_parent(&store.index_pool, id, body).await?;
    write_quest_file(store, &quest, false).await?;

    // 옛 부모 / 새 부모 파일 갱신 (서로 다른 경우만 별개로).
    let mut touched: Vec<i64> = Vec::new();
    if let Some(p) = old_parent_id {
        touched.push(p);
    }
    if let Some(p) = new_parent_id
        && !touched.contains(&p)
    {
        touched.push(p);
    }
    for pid in touched {
        if let Ok(q) = sql::fetch_by_id(&store.index_pool, pid).await {
            write_quest_file(store, &q, false).await?;
        }
    }
    store.emit_post(ev::QUEST_PARENT_CHANGED, || {
        json!({
            "quest": payload::quest(&quest),
            // DEV-386: "부모가 바뀌었다" 만 알리고 **누구에서 누구로** 가
            // 없었다. 그러면 구독자가 할 수 있는 일이 없다.
            "change": payload::change(
                old_parent_slug.clone().map_or(serde_json::Value::Null, serde_json::Value::String),
                new_parent_slug.clone().map_or(serde_json::Value::Null, serde_json::Value::String),
            ),
        })
    });
    after_mutation(store, _g).await;
    Ok(quest)
}

/// DEV-407: 지우기 전에 묻는다 — 여기서 막을 수 있다(지워지기 전이 마지막 기회다).
///
/// BUG-339: **잠금 전에** 묻는다(생성 · 상태 변경 · 댓글과 같은 자리). 예전엔 잠금을 쥔 채 물어서, 그 훅이
/// `openguild` 로 같은 길드를 고치려 하면 자기 자신을 기다리다 시한에 잘렸다. 묻는 사이 누가 그 퀘스트를
/// 고치면 훅이 본 내용이 조금 낡을 수 있지만, 잠금 안에서 바깥을 기다리는 것보다 낫다.
async fn ask_delete_pre(store: &Store, id: i64) -> Option<crate::error::AppError> {
    if !store.events_wanted(ev::QUEST_DELETED, Phase::Pre) {
        return None;
    }
    let q = fresh_row_for_pre(store, id).await?;
    store
        .ask_pre(ev::QUEST_DELETED, || json!({ "quest": payload::quest(&q) }))
        .refusal()
}

/// soft delete + cascade. 영향:
/// - 본인: soft-deleted (frontmatter deleted: true)
/// - cascade 자식: 같이 soft-deleted
/// - cascade 안 한 직계 자식: parent 분리 → 그들 파일도 갱신 (Parent 섹션 사라짐)
/// - 삭제 대상과 prerequisite 관계로 연결된 alive quest 들: Prerequisites / Successors
///   표시에서 삭제 대상이 빠지도록 양쪽 파일 갱신.
pub async fn delete_quest(store: &Store, id: i64, cascade_ids: &[i64]) -> AppResult<()> {
    if let Some(e) = ask_delete_pre(store, id).await {
        return Err(e);
    }
    let _g = super::lock_resolved(store, || delete_keys(store, id, cascade_ids)).await?;
    // DEV-374: 삭제 뒤에는 무엇이었는지 알 수 없다 — 지우기 **전에** 잡아 둔다(잠금 안 — 막 바뀐 것까지).
    // 구독자가 없으면 이 조회도 하지 않는다.
    let doomed = if store.events_wanted(ev::QUEST_DELETED, Phase::Post) {
        sql::fetch_by_id(&store.index_pool, id).await.ok()
    } else {
        None
    };
    let _ = journal::append(
        &store.journal_pool,
        "delete_quest",
        &json!({ "id": id, "cascade_ids": cascade_ids }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    // 영향받는 quest id 들 (cascade 안 된 자식, 삭제 대상과 prerequisite 관계로
    // 연결된 quest 들) 사전 수집.
    let detached_children: Vec<i64> = if cascade_ids.is_empty() {
        sqlx::query_scalar("SELECT id FROM quests WHERE parent_quest_id = ? AND deleted_at IS NULL")
            .bind(id)
            .fetch_all(&store.index_pool)
            .await?
    } else {
        let placeholders = cascade_ids
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(",");
        let sql_str = format!(
            "SELECT id FROM quests WHERE parent_quest_id = ? AND deleted_at IS NULL AND id NOT IN ({placeholders})"
        );
        let mut q = sqlx::query_scalar(&sql_str).bind(id);
        for c in cascade_ids {
            q = q.bind(c);
        }
        q.fetch_all(&store.index_pool).await?
    };

    let mut relation_neighbours: Vec<i64> = Vec::new();
    for deleted_id in std::iter::once(&id).chain(cascade_ids.iter()) {
        let neighbours: Vec<i64> = sqlx::query_scalar(
            "SELECT q.id FROM quests q
             JOIN quest_dependencies d
               ON q.id = d.quest_id OR q.id = d.prerequisite_id
             WHERE (d.quest_id = ? OR d.prerequisite_id = ?)
               AND q.id != ? AND q.deleted_at IS NULL",
        )
        .bind(deleted_id)
        .bind(deleted_id)
        .bind(deleted_id)
        .fetch_all(&store.index_pool)
        .await?;
        for neighbour in neighbours {
            if !relation_neighbours.contains(&neighbour) {
                relation_neighbours.push(neighbour);
            }
        }
    }

    // 본인 quest_id slug (deleted 표시할 때 frontmatter 갱신용)
    let self_quest = sql::fetch_by_id(&store.index_pool, id).await?;
    let cascade_quests: Vec<QuestRow> = {
        let mut v = Vec::new();
        for cid in cascade_ids {
            if let Ok(q) = sql::fetch_by_id(&store.index_pool, *cid).await {
                v.push(q);
            }
        }
        v
    };

    // SQL mutation 실행 (soft delete + 자식 처리).
    sql::delete(&store.index_pool, id, cascade_ids).await?;

    // 본인 파일 — frontmatter deleted: true 로.
    write_quest_file_as_deleted(store, &self_quest).await?;
    for cq in &cascade_quests {
        write_quest_file_as_deleted(store, cq).await?;
    }

    // 분리된 자식 파일 갱신 (Parent 섹션 제거)
    for cid in detached_children {
        if let Ok(q) = sql::fetch_by_id(&store.index_pool, cid).await {
            write_quest_file(store, &q, false).await?;
        }
    }
    // 삭제 대상과 prerequisite 관계로 연결된 quest 들의 auto 블록 갱신.
    for related_id in relation_neighbours {
        if let Ok(q) = sql::fetch_by_id(&store.index_pool, related_id).await {
            write_quest_file(store, &q, false).await?;
        }
    }
    store.emit_post(ev::QUEST_DELETED, || match &doomed {
        Some(q) => json!({ "quest": payload::quest(q) }),
        None => json!({}),
    });
    // DEV-381: cascade 로 함께 지워진 하위 퀘스트도 지워진 것이다. 부모 것만
    // 내보내면 구독자 쪽 상태가 조용히 갈라진다 — 미러링 플러그인은 하위
    // 퀘스트를 영원히 열어 둔다. 행은 파일 쓰기용으로 이미 읽어 뒀으므로
    // 추가 비용이 없고, `emit_post` 는 구독자가 없으면 알아서 no-op 이다.
    for cq in &cascade_quests {
        store.emit_post(ev::QUEST_DELETED, || json!({ "quest": payload::quest(cq) }));
    }
    after_mutation(store, _g).await;
    Ok(())
}

/// soft delete 취소.
pub async fn restore_quest(store: &Store, id: i64) -> AppResult<QuestRow> {
    let _g = super::lock_resolved(store, || restore_keys(store, id)).await?;
    let _ = journal::append(
        &store.journal_pool,
        "restore_quest",
        &json!({ "id": id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    let quest = sql::restore(&store.index_pool, id).await?;
    write_quest_file(store, &quest, false).await?;
    // 부모 영향 — restore 가 alive 상태로 되돌리므로 부모의 sub 목록에 다시 포함됨.
    if let Some(pid) = parent_id_of(&store.index_pool, id).await?
        && let Ok(p) = sql::fetch_by_id(&store.index_pool, pid).await
    {
        write_quest_file(store, &p, false).await?;
    }
    // prerequisite 관계 양쪽 영향 — 이 퀘스트가 다시 Prerequisites / Successors
    // 목록에 나타나므로 연결된 alive quest 파일을 모두 갱신.
    let relation_neighbours: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT q.id FROM quests q
         JOIN quest_dependencies d
           ON q.id = d.quest_id OR q.id = d.prerequisite_id
         WHERE (d.quest_id = ? OR d.prerequisite_id = ?)
           AND q.id != ? AND q.deleted_at IS NULL",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .fetch_all(&store.index_pool)
    .await?;
    for related_id in relation_neighbours {
        if let Ok(q) = sql::fetch_by_id(&store.index_pool, related_id).await {
            write_quest_file(store, &q, false).await?;
        }
    }
    store.emit_post(
        ev::QUEST_RESTORED,
        || json!({ "quest": payload::quest(&quest) }),
    );
    after_mutation(store, _g).await;
    Ok(quest)
}

pub async fn add_prerequisite(
    store: &Store,
    id: i64,
    body: AddPrerequisiteRequest,
) -> AppResult<()> {
    // DEV-432: 선행 고리도 나무와 같은 까닭으로 줄 세운다.
    let prereq = body.prerequisite_id;
    let _g = super::lock_resolved(store, || async move {
        let mut keys = quest_keys(store, &[id, prereq]).await?;
        keys.push(tree_key());
        Ok(keys)
    })
    .await?;
    let prereq_id = body.prerequisite_id;
    let _ = journal::append(
        &store.journal_pool,
        "add_prerequisite",
        &json!({ "id": id, "prerequisite_id": prereq_id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    sql::add_prerequisite(&store.index_pool, id, body).await?;
    // 본인 prerequisites 와 선행 퀘스트의 successors 를 함께 갱신.
    let quest = sql::fetch_by_id(&store.index_pool, id).await?;
    write_quest_file(store, &quest, false).await?;
    let prereq = sql::fetch_by_id(&store.index_pool, prereq_id).await?;
    write_quest_file(store, &prereq, false).await?;
    store.emit_post(
        ev::QUEST_PREREQ_ADDED,
        || json!({ "quest": payload::quest(&quest), "prerequisite": payload::quest(&prereq) }),
    );
    after_mutation(store, _g).await;
    Ok(())
}

pub async fn remove_prerequisite(store: &Store, id: i64, prereq_id: i64) -> AppResult<()> {
    let _g = super::lock_resolved(store, || async move {
        quest_keys(store, &[id, prereq_id]).await
    })
    .await?;
    let _ = journal::append(
        &store.journal_pool,
        "remove_prerequisite",
        &json!({ "id": id, "prerequisite_id": prereq_id }),
        None::<&serde_json::Value>,
    )
    .await
    .map_err(crate::error::AppError::Internal)?;

    sql::remove_prerequisite(&store.index_pool, id, prereq_id).await?;
    let removed_self = sql::fetch_by_id(&store.index_pool, id).await.ok();
    if let Some(q) = &removed_self {
        write_quest_file(store, q, false).await?;
    }
    let removed_prereq = sql::fetch_by_id(&store.index_pool, prereq_id).await.ok();
    if let Some(prereq) = &removed_prereq {
        write_quest_file(store, prereq, false).await?;
    }
    store.emit_post(ev::QUEST_PREREQ_REMOVED, || {
        let mut m = serde_json::Map::new();
        if let Some(q) = &removed_self {
            m.insert("quest".into(), payload::quest(q));
        }
        if let Some(p) = &removed_prereq {
            m.insert("prerequisite".into(), payload::quest(p));
        }
        serde_json::Value::Object(m)
    });
    after_mutation(store, _g).await;
    Ok(())
}

// ─────────────────────────── 내부 헬퍼 ───────────────────────────

/// BUG-389: 지운 퀘스트 파일의 칸 하나를 고친다(타입 · 상태 이름 바꾸기). 행으로는 못 읽으니 파일을 읽어 고친다.
pub(crate) async fn rewrite_deleted_quest_file(
    store: &Store,
    id: i64,
    slug: &str,
    edit: impl FnOnce(&mut QuestFrontmatter),
) -> AppResult<()> {
    let path = store.paths.quest_path(slug);
    if !path.exists() {
        return Ok(());
    }
    let mut file = QuestFile::read(&path).map_err(crate::error::AppError::Internal)?;
    edit(&mut file.frontmatter);
    file.write(&path)
        .map_err(crate::error::AppError::Internal)?;
    sqlx::query("UPDATE quests SET cached_mtime = ? WHERE id = ?")
        .bind(crate::repo::fs::mtime_unix_nanos(&path))
        .bind(id)
        .execute(&store.index_pool)
        .await?;
    Ok(())
}

/// soft-deleted quest 의 파일을 frontmatter `deleted: true` 로 작성.
/// 본인은 더 이상 alive 가 아니므로 `write_quest_file` 의 fetch_relations 가
/// 본인을 못 찾을 가능성 (deleted_at filter). 직접 frontmatter 만 갱신.
/// BUG-395: 퀘스트 파일 쓰기가 실패했을 때. 캐시(index.db)는 이 작업이 이미 바꿔 놓았고 파일은 그대로다 — 파일이
/// 진리원이니 캐시를 파일 쪽으로 되돌린다. 전에는 목록은 바뀐 상태, 파일은 옛 상태로 어긋난 채 남았고 `check drift` 도
/// 못 잡았다(파일 시각이 그대로라).
///
/// 같은 작업이 앞서 바꾼 다른 행(부모 · 하위 · 선행 퀘스트)도 있을 수 있어, 모든 행을 "파일을 다시 읽을 것"
/// (`cached_mtime` 0)으로 표시하고 **그 자리에서** 퀘스트 파일 전체를 다시 옮긴다(`sync_changed_quest_files` — 내용이
/// 같은 파일은 시각만 고친다, BUG-103). 표시만 해 두면 그사이 `check drift` 가 모든 퀘스트를 어긋났다고 보고했다.
/// 파일이 아예 없는 행(새로 만들다 실패)은 같은 동기화가 지운다.
///
/// 되돌리려면 파일을 읽을 수 있어야 한다 — 읽기조차 막힌 파일(윈도우에서 다른 프로그램이 독점으로 잡음)은
/// `Store::lock_docs` 가 캐시를 바꾸기 **전에** 거절한다(`ensure_docs_writable`). 여기 오는 것은 파일은 읽히는데
/// 쓰기가 안 되는 경우(폴더가 읽기 전용, 디스크 가득 참)다.
///
/// 문서 잠금만 쥔 채 전체를 다시 읽으므로 다른 문서를 쓰는 중인 쪽과 겹칠 수 있다 — 그래도 파일을 기준으로 맞추고,
/// 늦게 쓴 쪽의 파일 시각이 더 새것이라 다음 동기화가 다시 맞춘다. 실패한 경우에만 도는 길이다.
/// 되돌리기 자체의 실패는 삼킨다 — 돌려줄 오류는 원래의 쓰기 실패다. 표시는 남으니 다음 동기화가 다시 한다.
async fn restore_cache_after_failed_write(store: &Store) {
    let _ = sqlx::query("UPDATE quests SET cached_mtime = 0")
        .execute(&store.index_pool)
        .await;
    let _ = crate::incremental::sync_changed_quest_files(store).await;
}

async fn write_quest_file_as_deleted(store: &Store, quest: &QuestRow) -> AppResult<()> {
    // BUG-012 와 동일 — DB 의 description 이 truth. 기존 파일 fallback 제거.
    let path = store.paths.quest_path(&quest.quest_id);
    let frontmatter = QuestFrontmatter {
        quest_id: quest.quest_id.clone(),
        title: quest.title.clone(),
        status: quest.status_slug.clone(),
        urgency: quest.urgency,
        parent: None, // soft-deleted 는 parent 표시 X (sub 관계 끊긴 것으로 간주)
        prerequisites: vec![],
        created_at: quest.created_at.clone(),
        updated_at: quest.updated_at.clone(),
        deleted: true,
        desired_due: None,
        required_due: None,
        tags: vec![],
    };
    let qf = QuestFile {
        frontmatter,
        description: quest.description.clone().unwrap_or_default(),
        auto_block: String::new(),
    };
    if let Err(e) = qf.write(&path) {
        restore_cache_after_failed_write(store).await;
        return Err(crate::error::AppError::save_failed(&quest.quest_id, e));
    }
    // drift: soft-delete 로 쓴 파일도 cached_mtime 동기화 (오탐 방지).
    let mtime = crate::repo::fs::mtime_unix_nanos(&path);
    sqlx::query("UPDATE quests SET cached_mtime = ? WHERE id = ?")
        .bind(mtime)
        .bind(quest.id)
        .execute(&store.index_pool)
        .await?;
    Ok(())
}

/// 한 quest 의 파일을 현재 SQL 상태로 재작성.
/// frontmatter / description / auto 블록 모두 fresh 하게 구성.
///
/// `description_explicit` 의 의미 (DEV-066):
/// - `true` — 호출자가 description 을 명시적으로 mutation 한 경우
///   (`update_quest` 가 `body.description = Some(...)` 받았을 때). DB 의
///   description 을 그대로 파일에 반영 → GUI / CLI 편집이 파일에 정확히 적용.
/// - `false` — description 을 안 건드리는 mutation (`change_status` /
///   `change_parent` / `add_prerequisite` 등). 이때:
///     - 기존 파일이 있고 description 본문이 비어있지 않으면 **파일의 본문을
///       truth 로 사용** + DB 도 그것으로 sync (`UPDATE quests SET description`).
///       → BUG-012 가 의도적으로 제거한 fallback 의 안전한 재도입: 사용자가
///       파일을 외부 편집한 뒤 reindex 없이 status/parent 등을 mutation 해도
///       외부 편집이 보존되고 DB 도 점진적으로 정합.
///     - 파일이 없거나 본문이 비어있으면 DB 값 사용 (현재 동작).
///
/// 외부 편집 보존은 description 본문만 — frontmatter (status/urgency/parent/
/// prereq) 는 항상 DB 가 truth (AGENTS.md 정책: 사용자가 frontmatter 직접
/// 수정 금지).
pub(crate) async fn write_quest_file(
    store: &Store,
    quest: &QuestRow,
    description_explicit: bool,
) -> AppResult<()> {
    let pool = &store.index_pool;
    let path = store.paths.quest_path(&quest.quest_id);

    let relations = fetch_relations(pool, quest.id).await?;
    let auto_block = auto::render(&relations).trim().to_string();

    // DEV-066: description 본문 결정.
    //   - description_explicit=true → DB 값 그대로 (BUG-012 의 의도).
    //   - false + 파일 존재 + 파일 본문 non-empty → 파일 본문 사용 + DB sync.
    //   - 그 외 → DB 값.
    // DEV-068: tags 는 frontmatter 가 진리원. write_quest_file 이 매 mutation
    // 마다 호출되므로 기존 파일의 tags 를 보존 (없으면 빈 vec). description
    // 보존 패턴과 동일.
    let existing_file = QuestFile::read(&path).ok();
    let existing_tags: Vec<String> = existing_file
        .as_ref()
        .map(|q| q.frontmatter.tags.clone())
        .unwrap_or_default();

    let description = if description_explicit {
        quest.description.clone().unwrap_or_default()
    } else {
        match &existing_file {
            Some(existing) if !existing.description.trim().is_empty() => {
                // 파일 본문이 DB 와 다르면 DB 도 sync.
                let db_desc = quest.description.as_deref().unwrap_or("");
                if existing.description != db_desc {
                    sqlx::query("UPDATE quests SET description = ? WHERE id = ?")
                        .bind(&existing.description)
                        .bind(quest.id)
                        .execute(pool)
                        .await?;
                }
                existing.description.clone()
            }
            _ => quest.description.clone().unwrap_or_default(),
        }
    };

    let frontmatter = QuestFrontmatter {
        quest_id: quest.quest_id.clone(),
        title: quest.title.clone(),
        status: quest.status_slug.clone(),
        urgency: quest.urgency,
        parent: relations.parent.as_ref().map(|r| r.quest_id.clone()),
        prerequisites: relations
            .prerequisites
            .iter()
            .map(|r| r.quest_id.clone())
            .collect(),
        created_at: quest.created_at.clone(),
        updated_at: quest.updated_at.clone(),
        deleted: false, // 본 함수는 alive quest 만 다룸; soft-delete 는 별도 ops
        // DEV-076: DB → 파일 sync. quest 의 due 필드 그대로 propagate.
        desired_due: quest.desired_due.clone(),
        required_due: quest.required_due.clone(),
        // DEV-068: 기존 frontmatter 의 tags 그대로 보존. set_tags 는 별도 함수.
        tags: existing_tags,
    };

    let qf = QuestFile {
        frontmatter,
        description,
        auto_block,
    };

    if let Err(e) = qf.write(&path) {
        restore_cache_after_failed_write(store).await;
        return Err(crate::error::AppError::save_failed(&quest.quest_id, e));
    }

    // drift/DEV-121: 방금 쓴 파일의 mtime 을 cached_mtime 에 기록. detect_drift 와
    // incremental sync 가 per-row cached_mtime 으로 "파일이 DB 보다 새것인가" 를
    // 판단하므로, ops 가 쓴 파일이 곧바로 stale 로 오탐되지 않게 동기화해 둔다.
    let mtime = crate::repo::fs::mtime_unix_nanos(&path);
    sqlx::query("UPDATE quests SET cached_mtime = ? WHERE id = ?")
        .bind(mtime)
        .bind(quest.id)
        .execute(pool)
        .await?;
    Ok(())
}

/// quest id 의 관계 fetch (auto 블록 렌더링용).
async fn fetch_relations(pool: &SqlitePool, id: i64) -> AppResult<QuestRelations> {
    // parent
    let parent = if let Some(pid) = parent_id_of(pool, id).await? {
        let p = sql::fetch_by_id(pool, pid).await?;
        Some(QuestRef::new(p.quest_id))
    } else {
        None
    };

    // sub-quests (alive children whose parent_quest_id == id)
    let subs: Vec<String> = sqlx::query_scalar(
        "SELECT qt.prefix || '-' || printf('%03d', q.number)
         FROM quests q JOIN quest_types qt ON q.quest_type_id = qt.id
         WHERE q.parent_quest_id = ? AND q.deleted_at IS NULL
         ORDER BY q.id",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;

    // prerequisites
    let prereqs: Vec<String> = sqlx::query_scalar(
        "SELECT qt.prefix || '-' || printf('%03d', q.number)
         FROM quests q JOIN quest_types qt ON q.quest_type_id = qt.id
         JOIN quest_dependencies d ON q.id = d.prerequisite_id
         WHERE d.quest_id = ? AND q.deleted_at IS NULL
         ORDER BY q.id",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;

    // successors (alive quests that have id as a prerequisite)
    let successors: Vec<String> = sqlx::query_scalar(
        "SELECT qt.prefix || '-' || printf('%03d', q.number)
         FROM quests q JOIN quest_types qt ON q.quest_type_id = qt.id
         JOIN quest_dependencies d ON q.id = d.quest_id
         WHERE d.prerequisite_id = ? AND q.deleted_at IS NULL
         ORDER BY q.id",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;

    Ok(QuestRelations {
        parent,
        children: subs.into_iter().map(QuestRef::new).collect(),
        prerequisites: prereqs.into_iter().map(QuestRef::new).collect(),
        successors: successors.into_iter().map(QuestRef::new).collect(),
    })
}

async fn parent_id_of(pool: &SqlitePool, id: i64) -> AppResult<Option<i64>> {
    let row: Option<Option<i64>> = sqlx::query_scalar(
        "SELECT parent_quest_id FROM quests WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.flatten())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::seed_guild_dir;

    fn fresh_tmp(label: &str) -> std::path::PathBuf {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("og-ops-{label}-{ns}-{}", crate::test_seq()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    async fn setup_store(dir: &std::path::Path) -> Store {
        seed_guild_dir(dir).unwrap();
        Store::open(dir).await.unwrap()
    }

    #[tokio::test]
    async fn create_quest_writes_file_and_journal() {
        let dir = fresh_tmp("create");
        let store = setup_store(&dir).await;

        let body = CreateQuestRequest {
            quest_type_id: 1, // DEV
            title: "first quest".into(),
            description: Some("body text".into()),
            status_slug: "open".into(),
            urgency: Some(2),
            parent_quest_id: None,
        };
        let quest = create_quest(&store, body).await.unwrap();
        assert_eq!(quest.quest_id, "DEV-001");
        assert_eq!(quest.title, "first quest");

        // 파일 생성됨
        let path = dir.join(".guild/quests/DEV-001.md");
        assert!(path.is_file(), "quest file should be created");

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("quest_id = \"DEV-001\""));
        assert!(content.contains("title = \"first quest\""));
        assert!(content.contains("status = \"open\""));
        assert!(content.contains("urgency = 2"));
        assert!(content.contains("body text")); // description 본문에 들어감

        // auto 블록도 있음 (root quest 라 Parent 섹션 없음)
        assert!(content.contains("openguild:auto-begin"));
        assert!(content.contains("Sub-quests"));
        assert!(content.contains("- (없음)")); // 자식 없으니 표시

        // journal 에 1 op
        let count = journal::count(&store.journal_pool).await.unwrap();
        assert_eq!(count, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-287: 화면이 들고 있던 목록과 상관없이 **지금** 목록에 붙이고 뗀다. 남이 그
    /// 사이에 붙인 태그가 살아남고, 파일(진리원)과 반환값이 같은 것을 말한다.
    #[tokio::test]
    async fn edit_quest_tags_keeps_what_someone_else_added() {
        let dir = fresh_tmp("edit-tags");
        let store = setup_store(&dir).await;
        let q = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "t".into(),
                description: None,
                status_slug: "open".into(),
                urgency: None,
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();
        let edit = |add: &[&str], remove: &[&str]| crate::ops::TagEdit {
            add: add.iter().map(|s| s.to_string()).collect(),
            remove: remove.iter().map(|s| s.to_string()).collect(),
        };

        set_quest_tags(&store, q.id, vec!["a".into(), "old".into()])
            .await
            .unwrap();
        // 화면은 ["a", "old"] 를 들고 있다. 그 사이 에이전트가 "b" 를 붙인다.
        edit_quest_tags(&store, q.id, edit(&["b"], &[]))
            .await
            .unwrap();
        // 화면이 "c" 를 붙이고 "old" 를 뗀다 — 들고 있던 목록으로 덮으면 "b" 가 사라진다.
        let after = edit_quest_tags(&store, q.id, edit(&["c"], &["old"]))
            .await
            .unwrap();

        assert_eq!(after.tags, vec!["a", "b", "c"]);
        assert_eq!(
            list_quest_tags(&store, &q.quest_id).unwrap(),
            vec!["a", "b", "c"]
        );

        let err = edit_quest_tags(&store, 9999, edit(&["x"], &[]))
            .await
            .unwrap_err();
        assert!(matches!(err, crate::error::AppError::NotFound(_)), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn create_subquest_updates_parent_file() {
        let dir = fresh_tmp("sub");
        let store = setup_store(&dir).await;

        // parent 만들기
        let parent = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "parent".into(),
                description: None,
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();

        // 자식 만들기
        let child = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "child".into(),
                description: None,
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: Some(parent.id),
            },
        )
        .await
        .unwrap();

        // 자식 파일은 parent 표시
        let child_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-002.md")).unwrap();
        assert!(child_content.contains("parent = \"DEV-001\""));
        assert!(child_content.contains("## Parent"));
        assert!(child_content.contains("[DEV-001](DEV-001.md)"));

        // 부모 파일은 sub-quest 목록 갱신됨
        let parent_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(parent_content.contains("[DEV-002](DEV-002.md)"));
        assert!(
            !parent_content.contains("child"),
            "auto-block 에 관계 quest 제목을 중복하지 않아야 함"
        );

        // journal: 2 ops
        let count = journal::count(&store.journal_pool).await.unwrap();
        assert_eq!(count, 2);

        // child 의 id 도 확실히 다른지
        assert_ne!(parent.id, child.id);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn change_status_updates_file_frontmatter() {
        let dir = fresh_tmp("status");
        let store = setup_store(&dir).await;
        let q = create_quest(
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

        change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "in_progress".into(),
            },
        )
        .await
        .unwrap();

        let content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(content.contains("status = \"in_progress\""));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-395: 파일을 못 쓰면 캐시 · 기록도 바뀌지 않은 채여야 한다(전에는 캐시만 바뀌고 기록 줄도 남았다).
    #[cfg(unix)]
    #[tokio::test]
    async fn change_status_failed_write_keeps_cache_and_history_as_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_tmp("status-ro");
        let store = setup_store(&dir).await;
        let q = create_quest(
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
        let quests_dir = dir.join(".guild/quests");
        let history_file = dir.join(".guild/history/DEV-001.jsonl");
        let history_before = std::fs::read_to_string(&history_file).unwrap_or_default();
        std::fs::set_permissions(&quests_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let res = change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "in_progress".into(),
            },
        )
        .await;
        std::fs::set_permissions(&quests_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        if res.is_ok() {
            // root 처럼 권한을 무시하는 환경 — 실패를 만들 수 없다.
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        // 앱 · CLI 에 보이는 문구: 문서 번호와 짧은 원인, 경로는 없다.
        let err = res.unwrap_err();
        assert!(
            matches!(&err, AppError::SaveFailed(f) if f.doc == "DEV-001" && f.cause == crate::error::SaveCause::ReadOnly),
            "{err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("DEV-001") && !msg.contains(".guild"), "{msg}");

        let row = sql::fetch_by_id(&store.index_pool, q.id).await.unwrap();
        assert_eq!(row.status_slug, "open", "캐시가 파일과 같아야 한다");
        let content = std::fs::read_to_string(quests_dir.join("DEV-001.md")).unwrap();
        assert!(content.contains("status = \"open\""));
        assert_eq!(
            std::fs::read_to_string(&history_file).unwrap_or_default(),
            history_before,
            "기록 줄이 남으면 안 된다"
        );
        // 실패 직후에도 drift 가 깨끗해야 한다 — 전에는 모든 행을 '다시 읽을 것' 으로만 표시해 모두 어긋났다고 나왔다.
        let d = crate::drift::detect_drift(&store).await.unwrap();
        assert!(d.is_clean(), "실패 뒤 drift: {:?}", d.fresh_files);
        let tmp_left = std::fs::read_dir(&quests_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"));
        assert!(!tmp_left, "임시 파일이 남으면 안 된다");

        // 다음 쓰기는 그대로 된다.
        change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "in_progress".into(),
            },
        )
        .await
        .unwrap();
        let row = sql::fetch_by_id(&store.index_pool, q.id).await.unwrap();
        assert_eq!(row.status_slug, "in_progress");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-395: 쓸 수 없는 파일이면 캐시를 바꾸기 **전에** 멈춘다 — 되돌리기는 파일을 읽어야 하는데, 윈도우에서 다른
    /// 프로그램이 독점으로 잡으면 읽기도 막혀 목록이 새 값으로 남았다. 여기서는 읽기 전용 파일로 같은 길을 탄다.
    #[cfg(unix)]
    #[tokio::test]
    async fn read_only_file_is_refused_before_cache_changes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_tmp("file-ro");
        let store = setup_store(&dir).await;
        let q = create_quest(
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
        let file = dir.join(".guild/quests/DEV-001.md");
        let before = std::fs::read_to_string(&file).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().append(true).open(&file).is_ok() {
            // root 처럼 권한을 무시하는 환경 — 실패를 만들 수 없다.
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let res = change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "in_progress".into(),
            },
        )
        .await;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        // 유닉스는 읽기 전용 파일도 이름 바꾸기로 덮어쓸 수 있다 — 미리 거절하지 않으면 여기서 성공해 버린다.
        let err = res.unwrap_err();
        assert!(
            matches!(&err, AppError::SaveFailed(f) if f.doc == "DEV-001" && f.cause == crate::error::SaveCause::ReadOnly),
            "{err:?}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        let row = sql::fetch_by_id(&store.index_pool, q.id).await.unwrap();
        assert_eq!(row.status_slug, "open");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-395 (라): 읽을 수 없는 퀘스트 파일 — 상세 화면의 오류가 경로 없는 짧은 문구다.
    #[cfg(unix)]
    #[tokio::test]
    async fn unreadable_file_is_read_failure_without_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_tmp("file-unreadable");
        let store = setup_store(&dir).await;
        create_quest(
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
        let file = dir.join(".guild/quests/DEV-001.md");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&file).is_ok() {
            // root 처럼 권한을 무시하는 환경 — 실패를 만들 수 없다.
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let res = list_quest_tags(&store, "DEV-001");
        // 시작 알림 · CLI 경고: 내용 문제(캐시에서 제외 · reindex)가 아니라 읽지 못함으로, 경로 없이.
        let scan = crate::health::scan_quest_files(&store).await;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(scan.problems.is_empty(), "{:?}", scan.problems);
        assert_eq!(scan.unreadable.len(), 1, "{:?}", scan.unreadable);
        assert!(
            scan.unreadable[0].contains("DEV-001"),
            "{:?}",
            scan.unreadable
        );
        assert!(
            !scan.unreadable[0].contains(".guild"),
            "{:?}",
            scan.unreadable
        );
        let err = res.unwrap_err();
        assert!(
            matches!(&err, AppError::SaveFailed(f) if f.doc == "DEV-001"
                && f.action == crate::error::DocAction::Read
                && f.cause == crate::error::SaveCause::ReadOnly),
            "{err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("DEV-001"), "{msg}");
        assert!(!msg.contains(".guild"), "경로가 보이면 안 된다: {msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-395: 윈도우 — 다른 프로그램이 파일을 독점으로 잡고 있으면(공유 없음) 저장 실패로 멈추고 캐시 · 파일이 그대로다.
    /// 윈도우 세션이 0.6.0 점검에서 찾았다: 전에는 목록 · CLI 가 새 상태로 남았다.
    #[cfg(windows)]
    #[tokio::test]
    async fn file_held_by_another_program_is_refused_on_windows() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = fresh_tmp("file-held");
        let store = setup_store(&dir).await;
        let q = create_quest(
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
        let file = dir.join(".guild/quests/DEV-001.md");
        let held = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&file)
            .unwrap();
        let res = change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "in_progress".into(),
            },
        )
        .await;
        drop(held);
        let err = res.unwrap_err();
        assert!(
            matches!(&err, AppError::SaveFailed(f) if f.doc == "DEV-001" && f.cause == crate::error::SaveCause::InUse),
            "{err:?}"
        );
        let row = sql::fetch_by_id(&store.index_pool, q.id).await.unwrap();
        assert_eq!(row.status_slug, "open", "목록이 새 값으로 남으면 안 된다");
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("status = \"open\"")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-395: 새로 만들다 파일을 못 쓰면 캐시에 행이 남지 않는다.
    #[cfg(unix)]
    #[tokio::test]
    async fn create_quest_failed_write_leaves_no_row() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_tmp("create-ro");
        let store = setup_store(&dir).await;
        let quests_dir = dir.join(".guild/quests");
        std::fs::set_permissions(&quests_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let res = create_quest(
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
        .await;
        std::fs::set_permissions(&quests_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        if res.is_ok() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM quests")
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(n, 0, "파일 없는 퀘스트가 목록에 남으면 안 된다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-142: 미해결 discussion 댓글이 있으면 완료(done) 전환 차단,
    /// resolve 후엔 통과.
    #[tokio::test]
    async fn change_status_blocked_by_unresolved_discussion() {
        let dir = fresh_tmp("disc-gate");
        let store = setup_store(&dir).await;
        let q = create_quest(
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
        let slug = q.quest_id.clone();

        // discussion 댓글 추가 + discussion 플래그 on.
        let c = crate::ops::comments::add_comment_entry(
            &store,
            &slug,
            "admin".into(),
            "논의 필요".into(),
            None,
            false,
        )
        .await
        .unwrap();
        crate::ops::comments::toggle_comment_discussion(&store, &slug, c.id)
            .await
            .unwrap();

        // done(counts_as_done) 전환 → 차단.
        let blocked = change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "done".into(),
            },
        )
        .await;
        assert!(blocked.is_err(), "미해결 discussion 이면 완료 차단되어야");

        // in_progress(counts_as_done=false) 전환 → 허용 (게이트는 완료에만 적용).
        change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "in_progress".into(),
            },
        )
        .await
        .expect("non-done 전환은 허용");

        // resolve 후 done 전환 → 통과.
        crate::ops::comments::toggle_comment_resolved(&store, &slug, c.id)
            .await
            .unwrap();
        change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "done".into(),
            },
        )
        .await
        .expect("resolve 후엔 완료 가능");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn update_quest_changes_title_in_file() {
        let dir = fresh_tmp("upd");
        let store = setup_store(&dir).await;
        let q = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "old".into(),
                description: None,
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();

        update_quest(
            &store,
            q.id,
            UpdateQuestRequest {
                title: Some("new title".into()),
                description: None,
                urgency: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(content.contains("title = \"new title\""));
        assert!(content.contains("urgency = 1"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-012: GUI 에서 description 수정 → 파일에도 반영되어야 함.
    /// 이전엔 write_quest_file 의 "기존 파일 description 보존" fallback 이
    /// DB 의 새 description 을 덮어써서 파일이 옛 값 그대로 유지됐음.
    #[tokio::test]
    async fn update_quest_description_writes_to_file() {
        let dir = fresh_tmp("upd-desc");
        let store = setup_store(&dir).await;
        let q = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "x".into(),
                description: Some("original body".into()),
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();

        // 1차 수정: original → new body.
        update_quest(
            &store,
            q.id,
            UpdateQuestRequest {
                title: None,
                description: Some("new body".into()),
                urgency: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(
            content.contains("new body"),
            "새 description 이 파일에 반영"
        );
        assert!(
            !content.contains("original body"),
            "옛 description 은 사라져야"
        );

        // 2차 수정: new → newer.
        update_quest(
            &store,
            q.id,
            UpdateQuestRequest {
                title: None,
                description: Some("newer body".into()),
                urgency: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(content.contains("newer body"));
        assert!(!content.contains("new body\n")); // 'new body' substring 은 'newer body' 안에도 있으니 newline 으로 정확 매칭.

        // 3차: description 안 건드리는 mutation 은 description 보존.
        update_quest(
            &store,
            q.id,
            UpdateQuestRequest {
                title: Some("renamed".into()),
                description: None,
                urgency: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(content.contains("renamed"));
        assert!(
            content.contains("newer body"),
            "description 안 건드린 mutation 에선 보존"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-066: 외부 편집한 description 이 description 안 건드리는 mutation
    /// (change_status) 호출 시 보존되고 DB 에도 sync 되어야 함.
    /// BUG-012 이후 의도된 trade-off (외부 편집 → DB 옛 값으로 덮어쓰기) 의 해결.
    #[tokio::test]
    async fn change_status_preserves_external_description_and_syncs_db() {
        let dir = fresh_tmp("dev066-ext-edit");
        let store = setup_store(&dir).await;
        let q = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "x".into(),
                description: Some("initial body".into()),
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();

        let path = dir.join(".guild/quests/DEV-001.md");

        // 외부 편집 시뮬: 파일을 직접 열어 description 본문을 새로 씀.
        // (reindex 호출 안 함 — 사용자가 의도적으로 skip 한 시나리오.)
        let raw = std::fs::read_to_string(&path).unwrap();
        let edited = raw.replace("initial body", "EXTERNALLY EDITED BODY");
        std::fs::write(&path, edited).unwrap();

        // description 안 건드리는 mutation 호출 (status 변경).
        change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "in_progress".into(),
            },
        )
        .await
        .unwrap();

        // 1) 외부 편집한 본문이 파일에서 보존되어야 함.
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(
            content.contains("EXTERNALLY EDITED BODY"),
            "외부 편집 보존. 실제: {content}"
        );
        assert!(
            !content.contains("initial body"),
            "옛 DB 값으로 덮어쓰지 않음. 실제: {content}"
        );

        // 2) status 변경은 정상 반영.
        assert!(content.contains("status = \"in_progress\""));

        // 3) DB 도 외부 편집 값으로 sync 되어야 함.
        let q2 = crate::services::quests::fetch_by_id(&store.index_pool, q.id)
            .await
            .unwrap();
        assert_eq!(
            q2.description.as_deref().unwrap_or(""),
            "EXTERNALLY EDITED BODY",
            "DB description 이 파일 본문으로 sync 됨"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn change_parent_updates_three_files() {
        let dir = fresh_tmp("parent");
        let store = setup_store(&dir).await;
        let p1 = create_quest(&store, mk("p1", None)).await.unwrap();
        let p2 = create_quest(&store, mk("p2", None)).await.unwrap();
        let c = create_quest(&store, mk("c", Some(p1.id))).await.unwrap();

        // c 의 부모를 p1 → p2 로 변경.
        change_parent(
            &store,
            c.id,
            ChangeParentRequest {
                parent_quest_id: Some(p2.id),
            },
        )
        .await
        .unwrap();

        // c 파일 parent 갱신
        let c_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-003.md")).unwrap();
        assert!(c_content.contains("parent = \"DEV-002\""));

        // 옛 부모 p1 파일에 c 는 더 이상 sub 가 아님
        let p1_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(!p1_content.contains("[DEV-003](DEV-003.md)"));

        // 새 부모 p2 파일에 c 가 sub 로 표시
        let p2_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-002.md")).unwrap();
        assert!(p2_content.contains("[DEV-003](DEV-003.md)"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delete_quest_marks_deleted_in_file() {
        let dir = fresh_tmp("del");
        let store = setup_store(&dir).await;
        let q = create_quest(&store, mk("to-delete", None)).await.unwrap();

        delete_quest(&store, q.id, &[]).await.unwrap();

        let content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(content.contains("deleted = true"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delete_with_cascade_marks_children_deleted() {
        let dir = fresh_tmp("del-cas");
        let store = setup_store(&dir).await;
        let p = create_quest(&store, mk("p", None)).await.unwrap();
        let c = create_quest(&store, mk("c", Some(p.id))).await.unwrap();

        delete_quest(&store, p.id, &[c.id]).await.unwrap();

        let p_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        let c_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-002.md")).unwrap();
        assert!(p_content.contains("deleted = true"));
        assert!(c_content.contains("deleted = true"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delete_without_cascade_detaches_children() {
        let dir = fresh_tmp("del-detach");
        let store = setup_store(&dir).await;
        let p = create_quest(&store, mk("p", None)).await.unwrap();
        let _ = create_quest(&store, mk("c", Some(p.id))).await.unwrap();

        delete_quest(&store, p.id, &[]).await.unwrap();

        // 자식 c 는 alive 지만 parent 가 없음
        let c_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-002.md")).unwrap();
        assert!(
            !c_content.contains("parent ="),
            "parent should be omitted: {c_content}"
        );
        assert!(!c_content.contains("deleted = true"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn restore_quest_clears_deleted_flag() {
        let dir = fresh_tmp("restore");
        let store = setup_store(&dir).await;
        let q = create_quest(&store, mk("x", None)).await.unwrap();
        delete_quest(&store, q.id, &[]).await.unwrap();
        restore_quest(&store, q.id).await.unwrap();

        let content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(content.contains("deleted = false"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn add_remove_prerequisite_updates_file() {
        let dir = fresh_tmp("prereq");
        let store = setup_store(&dir).await;
        let q1 = create_quest(&store, mk("q1", None)).await.unwrap();
        let q2 = create_quest(&store, mk("q2", None)).await.unwrap();

        add_prerequisite(
            &store,
            q1.id,
            AddPrerequisiteRequest {
                prerequisite_id: q2.id,
            },
        )
        .await
        .unwrap();

        let q1_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(q1_content.contains("prerequisites = [\"DEV-002\"]"));
        assert!(q1_content.contains("[DEV-002](DEV-002.md)"));
        let q2_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-002.md")).unwrap();
        assert!(q2_content.contains("## Successors\n- [DEV-001](DEV-001.md)"));

        remove_prerequisite(&store, q1.id, q2.id).await.unwrap();
        let q1_after = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(q1_after.contains("prerequisites = []"));
        let q2_after = std::fs::read_to_string(dir.join(".guild/quests/DEV-002.md")).unwrap();
        assert!(q2_after.contains("## Successors\n- (없음)"));
        assert!(!q2_after.contains("[DEV-001](DEV-001.md)"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ─── DEV-055: change_quest_type ───

    #[tokio::test]
    async fn change_quest_type_renames_file_and_cascades_slug() {
        let dir = fresh_tmp("type-rename");
        let store = setup_store(&dir).await;

        let q = create_quest(&store, mk("first", None)).await.unwrap();
        assert_eq!(q.quest_id, "DEV-001");
        assert!(dir.join(".guild/quests/DEV-001.md").exists());

        // status 한 번 바꿔서 history row 1개 만들기.
        let _ = change_status(
            &store,
            q.id,
            ChangeStatusRequest {
                status_slug: "in_progress".into(),
            },
        )
        .await
        .unwrap();

        // type 변경: DEV → BUG.
        let updated = change_quest_type(
            &store,
            q.id,
            ChangeTypeRequest {
                new_type_prefix: "BUG".into(),
            },
        )
        .await
        .unwrap();

        assert_eq!(
            updated.quest_id, "BUG-001",
            "새 slug 부여 (BUG counter=0+1)"
        );
        assert_eq!(updated.type_prefix, "BUG");
        assert_eq!(updated.number, 1);

        // 파일 rename 확인.
        assert!(
            !dir.join(".guild/quests/DEV-001.md").exists(),
            "옛 파일 삭제"
        );
        assert!(
            dir.join(".guild/quests/BUG-001.md").exists(),
            "새 파일 생성"
        );
        let content = std::fs::read_to_string(dir.join(".guild/quests/BUG-001.md")).unwrap();
        assert!(content.contains("quest_id = \"BUG-001\""));

        // quest_history.quest_slug 가 cascade.
        let slugs: Vec<String> =
            sqlx::query_scalar("SELECT quest_slug FROM quest_history WHERE quest_id = ?")
                .bind(q.id)
                .fetch_all(&store.index_pool)
                .await
                .unwrap();
        assert!(
            slugs.iter().all(|s| s == "BUG-001"),
            "history slug cascade: {slugs:?}"
        );

        // change_type 자체도 history 에 기록됨.
        let ops: Vec<String> =
            sqlx::query_scalar("SELECT op FROM quest_history WHERE quest_id = ? ORDER BY id")
                .bind(q.id)
                .fetch_all(&store.index_pool)
                .await
                .unwrap();
        assert!(ops.contains(&"change_type".to_string()), "ops: {ops:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn change_quest_type_same_type_is_noop() {
        let dir = fresh_tmp("type-noop");
        let store = setup_store(&dir).await;

        let q = create_quest(&store, mk("x", None)).await.unwrap();
        let before_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM quest_history WHERE quest_id = ?")
                .bind(q.id)
                .fetch_one(&store.index_pool)
                .await
                .unwrap();

        let result = change_quest_type(
            &store,
            q.id,
            ChangeTypeRequest {
                new_type_prefix: "dev".into(),
            }, // 대소문자 무시.
        )
        .await
        .unwrap();

        assert_eq!(result.quest_id, "DEV-001");
        let after_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM quest_history WHERE quest_id = ?")
                .bind(q.id)
                .fetch_one(&store.index_pool)
                .await
                .unwrap();
        assert_eq!(before_count, after_count, "NoOp — history 변화 없음");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn change_quest_type_rejects_unknown_type() {
        let dir = fresh_tmp("type-unknown");
        let store = setup_store(&dir).await;
        let q = create_quest(&store, mk("x", None)).await.unwrap();

        let err = change_quest_type(
            &store,
            q.id,
            ChangeTypeRequest {
                new_type_prefix: "NOPE".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, crate::AppError::BadRequest(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn change_quest_type_updates_related_quest_files() {
        // 부모 / 자식 / 선행 관계 — 그쪽 파일들의 auto-block 안 slug 도 갱신.
        let dir = fresh_tmp("type-related");
        let store = setup_store(&dir).await;

        let parent = create_quest(&store, mk("p", None)).await.unwrap(); // DEV-001
        let child = create_quest(&store, mk("c", Some(parent.id)))
            .await
            .unwrap(); // DEV-002
        let prereq = create_quest(&store, mk("pre", None)).await.unwrap(); // DEV-003

        // child 에 prereq 추가.
        add_prerequisite(
            &store,
            child.id,
            AddPrerequisiteRequest {
                prerequisite_id: prereq.id,
            },
        )
        .await
        .unwrap();

        // child (DEV-002) 의 type 을 BUG 로 변경 → BUG-001.
        let updated = change_quest_type(
            &store,
            child.id,
            ChangeTypeRequest {
                new_type_prefix: "BUG".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(updated.quest_id, "BUG-001");

        // 부모 파일의 sub-quest 목록에 새 slug (BUG-001) 표시.
        let parent_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(
            parent_content.contains("BUG-001"),
            "parent.sub 갱신:\n{parent_content}"
        );
        assert!(!parent_content.contains("DEV-002"), "옛 slug 사라져야");

        // prereq 파일의 successor 목록도 새 slug 로 갱신.
        let prereq_content = std::fs::read_to_string(dir.join(".guild/quests/DEV-003.md")).unwrap();
        assert!(prereq_content.contains("## Successors\n- [BUG-001](BUG-001.md)"));
        assert!(!prereq_content.contains("DEV-002"), "옛 slug 사라져야");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 간단한 CreateQuestRequest 빌더.
    fn mk(title: &str, parent: Option<i64>) -> CreateQuestRequest {
        CreateQuestRequest {
            quest_type_id: 1,
            title: title.into(),
            description: None,
            status_slug: "open".into(),
            urgency: Some(3),
            parent_quest_id: parent,
        }
    }

    #[tokio::test]
    async fn create_preserves_description_on_overwrite() {
        // 같은 파일이 이미 있을 때 (외부 편집 후 mutate 같은 시나리오) description 보존.
        // 본 케이스에서는 동일 slug 로 두 번 create 불가하니, 대신 외부 파일을 미리 두고 mutate 동작 검증.
        // 다만 동일 slug 2회 create 시도는 SQL 단에서 unique constraint 위반.
        // 본 테스트는 description preservation 로직만 격리 검증 — skip 가능 시 별도 unit test 로.
        // 여기서는 단순 sanity check: 첫 create 후 description 이 파일에 있는지.
        let dir = fresh_tmp("desc");
        let store = setup_store(&dir).await;
        let _ = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "x".into(),
                description: Some("custom body".into()),
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();
        let content = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(content.contains("custom body"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-242: quest 생성이 type 파일의 [counter].last_number 도 갱신 —
    /// 이전엔 DB 만 올라가고 파일은 --fix 수동 실행 전까지 낡아 있었음.
    #[tokio::test]
    async fn create_quest_syncs_type_counter_file() {
        let dir = fresh_tmp("counter-file");
        let store = setup_store(&dir).await;

        let before = crate::repo::TypeFile::read(store.paths.type_path("DEV")).unwrap();
        assert_eq!(before.counter.last_number, 0);

        let q = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "counter sync".into(),
                description: None,
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(q.number, 1);

        let after = crate::repo::TypeFile::read(store.paths.type_path("DEV")).unwrap();
        assert_eq!(after.counter.last_number, 1, "파일 counter 도 함께 갱신");

        // 파일 counter 가 더 크면(수동 --fix 등) 보존 — 단조 증가.
        let mut tf = crate::repo::TypeFile::read(store.paths.type_path("DEV")).unwrap();
        tf.counter.last_number = 99;
        tf.write(store.paths.type_path("DEV")).unwrap();
        sync_type_counter_file(&store, "DEV", 2).await;
        let kept = crate::repo::TypeFile::read(store.paths.type_path("DEV")).unwrap();
        assert_eq!(kept.counter.last_number, 99, "더 큰 파일 값은 안 내림");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG: 외부 편집으로 quests 테이블의 max(number) 가 counter 보다 커진 경우
    /// (ef010d5 같은 사용자 직접 추가), 다음 create_quest 가 counter+1 로 INSERT 시도
    /// → `UNIQUE (quest_type_id, number)` 충돌. self-heal 이 자동 보정해야 함.
    #[tokio::test]
    async fn create_self_heals_when_counter_lags_behind_actual_max() {
        let dir = fresh_tmp("counter-lag");
        let store = setup_store(&dir).await;

        // 1) 정상 경로로 DEV-001 만들고,
        let q1 = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "first".into(),
                description: None,
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(q1.number, 1);

        // 2) 외부 편집을 시뮬레이션 — quests 에 DEV-005 직접 INSERT (counter 는 안 건드림).
        sqlx::query(
            "INSERT INTO quests
               (id, quest_type_id, number, title, status_id, urgency, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, datetime('now'), datetime('now'))",
        )
        .bind(100)
        .bind(1)
        .bind(5)
        .bind("external")
        .bind(1)
        .bind(3)
        .execute(&store.index_pool)
        .await
        .unwrap();
        // 이 시점 counter.last_number = 1 (DEV-001 으로 +1 만 됨), max(number) = 5.

        // 3) 새 quest 만들면 self-heal 이 counter 를 5 로 끌어올린 뒤 +1 → DEV-006.
        let q2 = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "after heal".into(),
                description: None,
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(q2.number, 6, "self-heal 이 max(actual)+1 부여해야");
        assert_eq!(q2.quest_id, "DEV-006");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-299: 백그라운드 모드에서 auto-snapshot 은 mutation 을 막지 않는다.
    ///
    /// 기본(동기)에서는 임계치에 걸린 mutation 이 스냅샷 생성(~2초)만큼 멈춘다.
    /// 여기서는 "mutation 반환 시점에 스냅샷이 아직 안 끝났을 수 있고, 잠시 뒤엔
    /// 완료된다"를 확인한다 — journal truncate 로 관측.
    #[tokio::test]
    async fn background_snapshot_does_not_block_mutation() {
        let dir = fresh_tmp("bg-snap");
        let store = setup_store(&dir).await;
        store.set_background_snapshots(true);
        // SAFETY: 이 테스트 프로세스 안에서만 정책을 낮춘다(임계치 1회 도달용).
        // DEV-299 후속: 전역 env 대신 이 Store 에만 임계치를 지정 — 병렬 실행
        // 중 다른 테스트(replay 등)가 예기치 않게 스냅샷을 만들지 않는다.
        store.set_auto_snapshot_ops(1);

        for i in 0..3 {
            create_quest(
                &store,
                CreateQuestRequest {
                    quest_type_id: 1,
                    title: format!("q{i}"),
                    description: None,
                    status_slug: "open".into(),
                    urgency: Some(3),
                    parent_quest_id: None,
                },
            )
            .await
            .unwrap();
        }

        // 백그라운드 task 가 끝날 시간을 준다(스냅샷은 파일 복사라 짧다).
        for _ in 0..40 {
            if !store
                .snapshot_in_flight
                .load(std::sync::atomic::Ordering::SeqCst)
                && crate::snapshot::latest_snapshot_timestamp(&store.paths)
                    .ok()
                    .flatten()
                    .is_some()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        assert!(
            crate::snapshot::latest_snapshot_timestamp(&store.paths)
                .unwrap()
                .is_some(),
            "백그라운드 스냅샷이 실제로 생성돼야 한다(유실 금지)"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-299: 기본값은 동기 — CLI 처럼 즉시 종료되는 프로세스에서 스냅샷이
    /// 유실되면 안 되므로, 켜지 않으면 mutation 반환 시점에 이미 끝나 있어야 한다.
    #[tokio::test]
    async fn snapshot_is_synchronous_by_default() {
        let dir = fresh_tmp("sync-snap");
        let store = setup_store(&dir).await;
        assert!(
            !store.background_snapshots_enabled(),
            "기본값이 백그라운드면 CLI 에서 스냅샷이 유실된다"
        );
        // DEV-299 후속: 전역 env 대신 이 Store 에만 임계치를 지정 — 병렬 실행
        // 중 다른 테스트(replay 등)가 예기치 않게 스냅샷을 만들지 않는다.
        store.set_auto_snapshot_ops(1);

        for i in 0..3 {
            create_quest(
                &store,
                CreateQuestRequest {
                    quest_type_id: 1,
                    title: format!("q{i}"),
                    description: None,
                    status_slug: "open".into(),
                    urgency: Some(3),
                    parent_quest_id: None,
                },
            )
            .await
            .unwrap();
        }

        // 대기 없이 즉시 — 동기라면 이미 존재해야 한다.
        assert!(
            crate::snapshot::latest_snapshot_timestamp(&store.paths)
                .unwrap()
                .is_some(),
            "동기 모드는 mutation 반환 전에 스냅샷이 끝나 있어야 한다"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-433: 타입을 바꿔 이름이 바뀌어도(DEV-001 → BUG-001) 같은 문서다 — 번호가 이어지고 태그가
    /// 따라간다(예전엔 새 경로에 새로 써서 둘 다 잃었다).
    #[tokio::test]
    async fn changing_the_type_keeps_the_number_and_tags() {
        let dir = fresh_tmp("type-keeps");
        let store = setup_store(&dir).await;
        let q = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "t".into(),
                description: None,
                status_slug: "open".into(),
                urgency: None,
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();
        set_quest_tags(&store, q.id, vec!["keep".into()])
            .await
            .unwrap();
        let place = crate::repo::version::Place::Frontmatter;
        let before = crate::repo::version::read(&dir.join(".guild/quests/DEV-001.md"), place);
        assert!(before >= 2, "만들기 + 태그 = 두 번은 고쳤다: {before}");

        let moved = change_quest_type(
            &store,
            q.id,
            ChangeTypeRequest {
                new_type_prefix: "BUG".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(moved.quest_id, "BUG-001");
        let after = crate::repo::version::read(&dir.join(".guild/quests/BUG-001.md"), place);
        assert!(
            after > before,
            "이름이 바뀌며 번호가 처음부터 다시 셌다: {before} → {after}"
        );
        assert_eq!(
            list_quest_tags(&store, "BUG-001").unwrap(),
            vec!["keep"],
            "태그가 사라졌다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-343: 타입을 바꾸면 댓글 · 메모 · 첨부 목록도 새 이름을 따라간다. 댓글 번호(DEV-433)도 이어진다.
    #[tokio::test]
    async fn changing_the_type_carries_comments_memo_and_attachments() {
        let dir = fresh_tmp("type-sidecars");
        let store = setup_store(&dir).await;
        let q = create_quest(
            &store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "t".into(),
                description: None,
                status_slug: "open".into(),
                urgency: None,
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();
        crate::ops::comments::add_comment_entry(
            &store,
            "DEV-001",
            "a".into(),
            "남을 댓글".into(),
            None,
            false,
        )
        .await
        .unwrap();
        crate::ops::comments::set_memo(&store, "DEV-001", "남을 메모".into())
            .await
            .unwrap();
        crate::ops::attachments::add_quest_attachment(&store, "DEV-001", "attachments/x.txt", "x")
            .await
            .unwrap();

        change_quest_type(
            &store,
            q.id,
            ChangeTypeRequest {
                new_type_prefix: "BUG".into(),
            },
        )
        .await
        .unwrap();

        let comments = crate::ops::comments::list_comment_entries(&store, "BUG-001").unwrap();
        assert_eq!(comments.len(), 1, "댓글이 새 이름을 따라오지 않았다");
        assert_eq!(
            crate::ops::comments::get_memo(&store, "BUG-001")
                .unwrap()
                .as_deref(),
            Some("남을 메모")
        );
        assert_eq!(
            crate::ops::attachments::list_quest_attachments(&store, "BUG-001").len(),
            1
        );
        for left in [
            "DEV-001.comments.md",
            "DEV-001.memo.md",
            "DEV-001.attachments.json",
        ] {
            assert!(
                !dir.join(".guild/quests").join(left).exists(),
                "{left} 이 옛 이름에 남았다"
            );
        }
        // 다음 댓글은 번호가 이어진다.
        crate::ops::comments::add_comment_entry(
            &store,
            "BUG-001",
            "a".into(),
            "둘째".into(),
            None,
            false,
        )
        .await
        .unwrap();
        let place = crate::repo::version::Place::CommentsHeader;
        assert_eq!(
            crate::repo::version::read(&store.paths.comments_path("BUG-001"), place),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── DEV-435: 같은 본문 동시 편집 ─────────────────────────────

    async fn quest_with_body(store: &Store, body: &str) -> QuestRow {
        create_quest(
            store,
            CreateQuestRequest {
                quest_type_id: 1,
                title: "동시 편집".into(),
                description: Some(body.into()),
                status_slug: "open".into(),
                urgency: None,
                parent_quest_id: None,
            },
        )
        .await
        .unwrap()
    }

    fn edit(base: &str, mine: &str) -> UpdateQuestRequest {
        UpdateQuestRequest {
            description: Some(mine.into()),
            base_description: Some(base.into()),
            expected_id: Some("DEV-001".into()),
            ..Default::default()
        }
    }

    const START: &str = "첫 줄\n둘째 줄\n셋째 줄\n넷째 줄\n다섯째 줄";

    /// 겹치지 않는 두 편집은 둘 다 남는다 — 먼저 저장한 쪽이 조용히 사라지지 않는다.
    #[tokio::test]
    async fn edits_to_different_lines_are_both_kept() {
        let dir = fresh_tmp("merge-clean");
        let store = setup_store(&dir).await;
        let q = quest_with_body(&store, START).await;
        // A 가 먼저 첫 줄을 고쳐 저장한다.
        update_quest(
            &store,
            q.id,
            edit(START, &START.replace("첫 줄", "첫 줄 (A)")),
        )
        .await
        .unwrap();
        // B 는 A 전의 본문으로 시작해 마지막 줄을 고친다.
        let saved = update_quest(
            &store,
            q.id,
            edit(START, &START.replace("다섯째 줄", "다섯째 줄 (B)")),
        )
        .await
        .unwrap();
        let d = saved.description.unwrap();
        assert!(
            d.contains("첫 줄 (A)") && d.contains("다섯째 줄 (B)"),
            "{d}"
        );
        let on_disk = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(on_disk.contains("첫 줄 (A)") && on_disk.contains("다섯째 줄 (B)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 같은 줄을 둘 다 고치면 거부 — 먼저 쓴 글이 남고, 파일에 충돌 표시가 없고, 무엇이 부딪혔는지 돌려준다.
    #[tokio::test]
    async fn the_same_line_conflicts_and_nothing_is_overwritten() {
        let dir = fresh_tmp("merge-conflict");
        let store = setup_store(&dir).await;
        let q = quest_with_body(&store, START).await;
        update_quest(
            &store,
            q.id,
            edit(START, &START.replace("셋째 줄", "셋째 줄 — A")),
        )
        .await
        .unwrap();
        let err = update_quest(
            &store,
            q.id,
            edit(START, &START.replace("셋째 줄", "셋째 줄 — B")),
        )
        .await
        .unwrap_err();
        let crate::error::AppError::EditConflict(c) = err else {
            panic!("편집 충돌이어야 한다: {err}")
        };
        assert_eq!(c.reason, "text");
        assert!(c.current.as_deref().unwrap().contains("셋째 줄 — A"));
        assert!(c.segments.iter().any(|s| matches!(
            s,
            crate::merge::Segment::Conflict { current, mine, .. } if current.contains("— A") && mine.contains("— B")
        )));
        let on_disk = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        assert!(
            on_disk.contains("셋째 줄 — A") && !on_disk.contains("— B"),
            "먼저 쓴 글이 덮였다"
        );
        assert!(!on_disk.contains("<<<<<<<"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 편집하던 퀘스트의 타입이 바뀌었거나 지워졌으면 저장을 막는다 — 행 id 로는 조용히 저장됐다.
    #[tokio::test]
    async fn saving_a_renamed_or_deleted_quest_is_refused() {
        let dir = fresh_tmp("merge-renamed");
        let store = setup_store(&dir).await;
        let q = quest_with_body(&store, START).await;
        change_quest_type(
            &store,
            q.id,
            ChangeTypeRequest {
                new_type_prefix: "BUG".into(),
            },
        )
        .await
        .unwrap();
        let err = update_quest(&store, q.id, edit(START, "내 글"))
            .await
            .unwrap_err();
        let crate::error::AppError::EditConflict(c) = err else {
            panic!("{err}")
        };
        assert_eq!(
            (c.reason, c.new_id.as_deref()),
            ("renamed", Some("BUG-001"))
        );

        let q2 = quest_with_body(&store, START).await;
        delete_quest(&store, q2.id, &[]).await.unwrap();
        let mut e = edit(START, "내 글");
        e.expected_id = Some(q2.quest_id.clone());
        let err = update_quest(&store, q2.id, e).await.unwrap_err();
        let crate::error::AppError::EditConflict(c) = err else {
            panic!("{err}")
        };
        assert_eq!(c.reason, "deleted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 번호로만 아는 쪽(CLI) — 시작한 뒤 바뀌었으면 합치지 않고 거부, 같으면 저장.
    #[tokio::test]
    async fn a_stale_version_is_refused_and_a_fresh_one_saves() {
        let dir = fresh_tmp("merge-version");
        let store = setup_store(&dir).await;
        let q = quest_with_body(&store, START).await;
        let path = dir.join(".guild/quests/DEV-001.md");
        let seen = crate::repo::version::read(&path, crate::repo::version::Place::Frontmatter);
        update_quest(
            &store,
            q.id,
            UpdateQuestRequest {
                title: Some("남이 고침".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let stale = UpdateQuestRequest {
            description: Some("내 글".into()),
            base_version: Some(seen),
            ..Default::default()
        };
        let err = update_quest(&store, q.id, stale).await.unwrap_err();
        let crate::error::AppError::EditConflict(c) = err else {
            panic!("{err}")
        };
        assert_eq!(c.reason, "stale");
        assert_eq!(c.current.as_deref(), Some(START));

        let now = crate::repo::version::read(&path, crate::repo::version::Place::Frontmatter);
        let fresh = UpdateQuestRequest {
            description: Some("내 글".into()),
            base_version: Some(now),
            ..Default::default()
        };
        assert_eq!(
            update_quest(&store, q.id, fresh)
                .await
                .unwrap()
                .description
                .as_deref(),
            Some("내 글")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 확인용 칸 없이 보내면 예전처럼 덮는다(단일값은 나중 값이 남는다).
    #[tokio::test]
    async fn without_a_base_the_last_save_wins_as_before() {
        let dir = fresh_tmp("merge-none");
        let store = setup_store(&dir).await;
        let q = quest_with_body(&store, START).await;
        update_quest(
            &store,
            q.id,
            UpdateQuestRequest {
                description: Some("A".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let saved = update_quest(
            &store,
            q.id,
            UpdateQuestRequest {
                description: Some("B".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(saved.description.as_deref(), Some("B"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── BUG-389: 파일이 진실 — 인덱스가 뒤처져도 쓰기가 파일을 덮지 않는다 ─────────

    fn dev_request(title: &str) -> CreateQuestRequest {
        CreateQuestRequest {
            quest_type_id: 1,
            title: title.into(),
            description: None,
            status_slug: "open".into(),
            urgency: None,
            parent_quest_id: None,
        }
    }

    fn urgency_only(urgency: i64) -> UpdateQuestRequest {
        UpdateQuestRequest {
            title: None,
            description: None,
            urgency: Some(urgency),
            base_description: None,
            base_version: None,
            expected_id: None,
        }
    }

    /// 인덱스를 거치지 않고 파일만 고친다(git pull · 다른 도구 · 손 편집).
    fn edit_file(path: &std::path::Path, from: &str, to: &str) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let raw = std::fs::read_to_string(path).unwrap();
        assert!(raw.contains(from), "{from} 없음: {raw}");
        std::fs::write(path, raw.replace(from, to)).unwrap();
    }

    #[tokio::test]
    async fn new_number_comes_from_files_when_index_is_behind() {
        let dir = fresh_tmp("bug389-number");
        let store = setup_store(&dir).await;
        create_quest(&store, dev_request("one")).await.unwrap();

        // 받아 온 문서 — 인덱스에는 아직 없다.
        let raw = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        let pulled = dir.join(".guild/quests/DEV-007.md");
        std::fs::write(&pulled, raw.replace("DEV-001", "DEV-007")).unwrap();
        let before = std::fs::read_to_string(&pulled).unwrap();

        let q = create_quest(&store, dev_request("next")).await.unwrap();
        assert_eq!(q.quest_id, "DEV-008");
        assert_eq!(std::fs::read_to_string(&pulled).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn create_without_index_keeps_files_and_deleted_number() {
        let dir = fresh_tmp("bug389-noindex");
        let store = setup_store(&dir).await;
        create_quest(&store, dev_request("one")).await.unwrap();
        create_quest(&store, dev_request("two")).await.unwrap();
        let first = dir.join(".guild/quests/DEV-001.md");
        let before = std::fs::read_to_string(&first).unwrap();
        // 지운 번호도 다시 쓰지 않는다 — 번호 파일이 기억한다.
        std::fs::remove_file(dir.join(".guild/quests/DEV-002.md")).unwrap();

        store.index_pool.close().await;
        drop(store);
        for name in ["index.db", "index.db-wal", "index.db-shm"] {
            let _ = std::fs::remove_file(dir.join(".guild").join(name));
        }
        let store = Store::open(&dir).await.unwrap();

        let q = create_quest(&store, dev_request("three")).await.unwrap();
        assert_eq!(q.quest_id, "DEV-003");
        assert_eq!(std::fs::read_to_string(&first).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn write_keeps_external_edit_of_the_same_quest() {
        let dir = fresh_tmp("bug389-title");
        let store = setup_store(&dir).await;
        let q = create_quest(&store, dev_request("old")).await.unwrap();
        let path = dir.join(".guild/quests/DEV-001.md");
        edit_file(&path, "title = \"old\"", "title = \"from outside\"");

        let saved = update_quest(&store, q.id, urgency_only(3)).await.unwrap();

        assert_eq!(saved.title, "from outside");
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("title = \"from outside\""), "{raw}");
        assert!(raw.contains("urgency = 3"), "{raw}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn write_refuses_a_file_it_cannot_read() {
        let dir = fresh_tmp("bug389-broken");
        let store = setup_store(&dir).await;
        let q = create_quest(&store, dev_request("old")).await.unwrap();
        let path = dir.join(".guild/quests/DEV-001.md");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let broken = "+++\nnot toml [[[\n+++\nhand written\n";
        std::fs::write(&path, broken).unwrap();

        assert!(update_quest(&store, q.id, urgency_only(3)).await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn write_works_on_a_quest_the_index_has_not_seen() {
        let dir = fresh_tmp("bug389-unseen");
        let store = setup_store(&dir).await;
        create_quest(&store, dev_request("one")).await.unwrap();
        let raw = std::fs::read_to_string(dir.join(".guild/quests/DEV-001.md")).unwrap();
        let pulled = dir.join(".guild/quests/DEV-007.md");
        std::fs::write(
            &pulled,
            raw.replace("DEV-001", "DEV-007")
                .replace("title = \"one\"", "title = \"pulled\""),
        )
        .unwrap();

        crate::incremental::sync_if_changed(&store).await.unwrap();

        let id: i64 = sqlx::query_scalar("SELECT id FROM quests WHERE title = 'pulled'")
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        update_quest(&store, id, urgency_only(3)).await.unwrap();
        let raw = std::fs::read_to_string(&pulled).unwrap();
        assert!(raw.contains("title = \"pulled\""), "{raw}");
        assert!(raw.contains("urgency = 3"), "{raw}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn change_type_keeps_outside_edit_of_a_related_quest() {
        let dir = fresh_tmp("bug389-retype");
        let store = setup_store(&dir).await;
        let first = create_quest(&store, dev_request("first")).await.unwrap();
        let second = create_quest(&store, dev_request("second")).await.unwrap();
        add_prerequisite(
            &store,
            second.id,
            AddPrerequisiteRequest {
                prerequisite_id: first.id,
            },
        )
        .await
        .unwrap();
        edit_file(
            &dir.join(".guild/quests/DEV-002.md"),
            "title = \"second\"",
            "title = \"from outside\"",
        );

        change_quest_type(
            &store,
            first.id,
            ChangeTypeRequest {
                new_type_prefix: "BUG".into(),
            },
        )
        .await
        .unwrap();

        let raw = std::fs::read_to_string(dir.join(".guild/quests/DEV-002.md")).unwrap();
        assert!(raw.contains("title = \"from outside\""), "{raw}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn change_type_keeps_campaign_link_after_reindex() {
        let dir = fresh_tmp("bug389-retype-link");
        let store = setup_store(&dir).await;
        let q = create_quest(&store, dev_request("q")).await.unwrap();
        let c = crate::ops::campaigns::create_campaign(
            &store,
            crate::models::CreateCampaignRequest {
                title: "c".into(),
                description: None,
                started_at: None,
                ended_at: None,
            },
        )
        .await
        .unwrap();
        crate::ops::campaigns::link_quest_by_slug(&store, c.id, &q.quest_id)
            .await
            .unwrap();
        change_quest_type(
            &store,
            q.id,
            ChangeTypeRequest {
                new_type_prefix: "BUG".into(),
            },
        )
        .await
        .unwrap();
        crate::reindex::reindex(&store).await.unwrap();
        let links: i64 = sqlx::query_scalar("SELECT count(*) FROM campaign_quests")
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(links, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn comment_and_memo_refuse_a_deleted_document() {
        let dir = fresh_tmp("bug389-orphan");
        let store = setup_store(&dir).await;
        create_quest(&store, dev_request("q")).await.unwrap();
        std::fs::remove_file(dir.join(".guild/quests/DEV-001.md")).unwrap();
        for _ in 0..2 {
            let c = crate::ops::comments::add_comment_entry(
                &store,
                "DEV-001",
                "a".into(),
                "x".into(),
                None,
                false,
            )
            .await;
            assert!(c.is_err());
            assert!(
                crate::ops::comments::set_memo(&store, "DEV-001", "x".into())
                    .await
                    .is_err()
            );
        }
        assert!(!dir.join(".guild/quests/DEV-001.comments.md").exists());
        assert!(!dir.join(".guild/quests/DEV-001.memo.md").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn book_update_refuses_deleted_and_unreadable_files() {
        let dir = fresh_tmp("bug389-book");
        let store = setup_store(&dir).await;
        crate::ops::library::create_book(&store, "one", "body", "")
            .await
            .unwrap();
        crate::ops::library::create_book(&store, "two", "body", "")
            .await
            .unwrap();
        let broken_path = store.paths.book_path("BOOK-001");
        let broken = "+++\nnot toml [[[\n+++\nhand\n";
        std::fs::write(&broken_path, broken).unwrap();
        assert!(
            crate::ops::library::update_book(&store, "BOOK-001", Some("z"), None, None)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&broken_path).unwrap(), broken);

        let gone = store.paths.book_path("BOOK-002");
        std::fs::remove_file(&gone).unwrap();
        assert!(
            crate::ops::library::update_book(&store, "BOOK-002", Some("z"), None, None)
                .await
                .is_err()
        );
        assert!(!gone.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 앱 · 서버처럼 켜 둔 채 밖에서 지워진 문서 — 옛 행으로 되살리지 않는다.
    #[tokio::test]
    async fn write_does_not_bring_back_a_deleted_file() {
        let dir = fresh_tmp("bug389-deleted");
        let store = setup_store(&dir).await;
        let q = create_quest(&store, dev_request("old")).await.unwrap();
        let path = dir.join(".guild/quests/DEV-001.md");
        std::fs::remove_file(&path).unwrap();

        assert!(update_quest(&store, q.id, urgency_only(3)).await.is_err());
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 댓글 · 메모를 한 트랜잭션으로 옮겨도: 전부 반영되고, 못 읽는 파일 하나가 나머지를 막지 않고, 다음 열기에 다시 일하지 않는다.
    #[tokio::test]
    async fn sibling_batch_syncs_all_and_skips_only_the_unreadable_one() {
        let dir = fresh_tmp("bug389-sibling");
        let store = setup_store(&dir).await;
        // 실제 길드처럼 정의 파일을 캐시가 안다 — 모르면 새 정의로 보고 다시 색인한다(BUG-391).
        crate::file_mtime::sync_all(&store).await.unwrap();
        for t in ["one", "two", "three"] {
            create_quest(&store, dev_request(t)).await.unwrap();
        }
        let quests = dir.join(".guild/quests");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(quests.join("DEV-001.memo.md"), "memo one").unwrap();
        std::fs::write(quests.join("DEV-002.memo.md"), "memo two").unwrap();
        std::fs::write(quests.join("DEV-003.memo.md"), [0xff, 0xfe, 0x00]).unwrap();

        let (inc, full) = crate::incremental::sync_on_open(&store).await.unwrap();
        assert!(!inc.needs_full_reindex && full.is_none(), "{inc:?}");
        assert_eq!(inc.siblings_synced, 2, "{inc:?}");
        assert_eq!(inc.skipped.len(), 1, "{inc:?}");
        let memos: Vec<String> =
            sqlx::query_scalar("SELECT content FROM quest_memos ORDER BY content")
                .fetch_all(&store.index_pool)
                .await
                .unwrap();
        assert_eq!(memos, ["memo one", "memo two"]);

        std::fs::write(quests.join("DEV-003.memo.md"), "memo three").unwrap();
        let (inc, _) = crate::incremental::sync_on_open(&store).await.unwrap();
        assert_eq!(inc.siblings_synced, 1, "{inc:?}");
        let (inc, _) = crate::incremental::sync_on_open(&store).await.unwrap();
        assert_eq!(inc.siblings_synced, 0, "{inc:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
