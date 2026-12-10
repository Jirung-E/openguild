//! Tauri invoke 핸들러 — HTTP route 와 1:1 대응.
//!
//! - **read** (조회): `core::services::*` 호출.
//! - **mutation** (변경): `core::ops::*` 호출 (journal + 파일 + index.db).
//!
//! 각 핸들러는 `Result<T, String>` 반환 — `AppError` 를 `{e}` 로 변환.
//! Tauri 가 frontend 로 JSON 직렬화.

use openguild_core::models::{
    AddChecklistRequest, AddPrerequisiteRequest, CampaignChecklistItem, CampaignDetail,
    CampaignHistoryEntry, CampaignRow, CampaignSummary, ChangeParentRequest, ChangeStatusRequest,
    CreateCampaignRequest, CreateQuestRequest, LinkQuestRequest, ListQuery, QuestDependency,
    QuestDetail, QuestHistoryEntry, QuestPosition, QuestRow, QuestStatus, QuestTagDef, QuestType,
    UpdateCampaignRequest, UpdatePositionRequest, UpdateQuestRequest,
};
use openguild_core::ops::{campaigns as camp_ops, meta as meta_ops, quests as ops};
use openguild_core::services::{campaigns as camp_svc, meta as meta_svc, quests as read};
use openguild_core::{Store, drift, reindex, snapshot};
use serde::{Deserialize, Serialize};
use tauri::State;

/// `AppError` → 문자열 — invoke 에러 직렬화 보일러플레이트 제거.
fn err<E: std::fmt::Display>(e: E) -> String {
    format!("{e}")
}

/// DEV-154: Store::open 에러를 프론트가 구분할 수 있게 태깅. 더 새 schema 길드
/// (IncompatibleGuild) 는 sentinel 접두어로 — welcome 이 전용 안내 + 업데이트
/// 버튼을 띄운다. 그 외는 기존 메시지.
pub const INCOMPATIBLE_GUILD_TAG: &str = "INCOMPATIBLE_GUILD::";

/// DEV-435: 편집 충돌은 화면이 무엇이 부딪혔는지 알아야 한다(지금 본문 · 충돌 구간 · 새 번호) — 꼬리표 + JSON 으로
/// 넘긴다. 프런트의 transport 가 서버의 409 본문과 같은 모양으로 풀어 준다.
pub const EDIT_CONFLICT_TAG: &str = "EDIT_CONFLICT::";
fn edit_err(e: openguild_core::AppError) -> String {
    match e {
        openguild_core::AppError::EditConflict(c) => {
            format!(
                "{EDIT_CONFLICT_TAG}{}",
                serde_json::to_string(&*c).unwrap_or_default()
            )
        }
        other => other.to_string(),
    }
}
/// DEV-465: 플러그인이 변경 대신 다른 일을 했다 — 실패가 아니라 안내다. 프런트의 transport 가 이 꼬리표를 보고
/// 서버의 202 `{"instead"}` 와 같은 것으로 풀어 준다.
pub const PLUGIN_INSTEAD_TAG: &str = "PLUGIN_INSTEAD::";
fn app_err(e: openguild_core::AppError) -> String {
    match e {
        openguild_core::AppError::Instead(msg) => format!("{PLUGIN_INSTEAD_TAG}{msg}"),
        other => edit_err(other),
    }
}
fn open_err(e: anyhow::Error) -> String {
    if let Some(openguild_core::AppError::IncompatibleGuild(msg)) =
        e.downcast_ref::<openguild_core::AppError>()
    {
        format!("{INCOMPATIBLE_GUILD_TAG}{msg}")
    } else {
        format!("Store::open 실패: {e:#}")
    }
}

// ─────────────────── DEV-379: 플러그인 ───────────────────
//
// GUI 는 **물어볼 수 있는 유일한 컴포넌트**다. CLI 는 비대화형일 수 있고
// 서버는 요청마다 물을 수 없다. 그래서 여기서는 정의와 스크립트 원문을 보여
// 주고 허용을 받는다 — 사용자가 무엇에 동의하는지 보지 못하면 동의가 아니다.
//
// 묻는 **시점**은 길드를 열 때가 아니라 설정 화면이다. 열자마자 대화상자로
// 막으면 플러그인을 안 쓰는 사람까지 방해한다. 대신 안 돌고 있는 것이 있으면
// 목록에서 바로 보인다.
//
// DEV-380: 모양은 core 가 갖는다([`openguild_core::plugins::view`]) — 서버의
// `GET /api/plugins` 와 같은 프런트가 받아야 하므로 필드가 갈리면 안 된다.

use openguild_core::plugins::view::PluginStatus;

/// **길드를 안 연 상태에서는 아무것도 안 한다.**
///
/// Welcome / Uninit 은 in-memory placeholder Store 이고 그 `guild_root` 는
/// `$TMPDIR/openguild-welcome-placeholder` 다. 이걸 안 막으면 "이 길드를 전부
/// 허용"(지금의 자동 허용) 이 **임시 디렉터리를 영구히 신뢰 목록에 넣는다.** 리눅스에서 그 부모는
/// 누구나 쓸 수 있는 `/tmp` 라, 다른 프로세스가 거기 정의를 심으면 묻지 않고
/// 돈다. `guild_path_for_frontend` 가 같은 이유로 이미 이 경로를 가린다.
fn no_guild_open(store: &Store) -> bool {
    crate::is_welcome_placeholder(&store.paths.guild_root)
}

const NO_GUILD_ERR: &str =
    "열린 길드가 없습니다 — 동의는 이 기계에서 연 길드에만 남길 수 있습니다.";

/// scope 를 가리지 않고 전부 — GUI 전용이 아닌 것도 여기서 허용할 수 있어야
/// 한다(그 반대는 [[DEV-378]] 의 CLI 가 맡는다).
#[tauri::command]
pub async fn plugin_status(store: State<'_, Store>) -> Result<PluginStatus, String> {
    if no_guild_open(&store) {
        return Ok(PluginStatus::no_guild());
    }
    openguild_core::plugins::view::status(&store, openguild_core::plugins::Scope::Gui, true)
        .map_err(err)
}

#[tauri::command]
pub async fn plugin_allow(store: State<'_, Store>, name: String) -> Result<(), String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    let root = store.paths.guild_root.clone();
    let loaded = openguild_core::plugins::load_all(&root);
    let target = loaded
        .active
        .iter()
        .chain(loaded.needs_consent.iter())
        .find(|p| p.def.name == name)
        .ok_or_else(|| format!("그런 플러그인 없음: {name}"))?;
    openguild_core::plugins::consent::grant(&root, target).map_err(err)?;
    reinstall_plugins(&store);
    Ok(())
}

#[tauri::command]
pub async fn plugin_revoke(store: State<'_, Store>, name: String) -> Result<(), String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    let root = store.paths.guild_root.clone();
    openguild_core::plugins::consent::revoke(&root, &name).map_err(err)?;
    reinstall_plugins(&store);
    Ok(())
}

/// REQ-021: 설정값 저장. `None` 이면 지운다(기본값·환경변수로 되돌아간다).
///
/// **동의와 같은 자리에 두는 이유가 같다** — 이 값은 이 기계의 것이고, 원격
/// 길드를 보고 있을 때 여기서 고치면 **보고 있지 않은 길드**의 값을 바꾸게
/// 된다. 프런트가 `isLocalTauri()` 로 막지만, 여기서도 길드가 열렸는지 본다.
#[tauri::command]
pub async fn plugin_set_value(
    store: State<'_, Store>,
    name: String,
    key: String,
    value: Option<serde_json::Value>,
) -> Result<(), String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    let root = store.paths.guild_root.clone();
    openguild_core::plugins::values::set(&root, &name, &key, value).map_err(err)?;
    // 값이 바뀌어도 동의는 그대로다 — 다시 적재할 이유가 없다. 값은 이벤트
    // 마다 읽으므로 다음 이벤트부터 바로 반영된다.
    Ok(())
}

/// BUG-288: 전체 허용 — 지금 있는 플러그인 전부에 개별 동의를 남긴다(모드가 아니다).
#[tauri::command]
pub async fn plugin_allow_all(store: State<'_, Store>) -> Result<(), String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    let root = store.paths.guild_root.clone();
    let loaded = openguild_core::plugins::load_all(&root);
    let all: Vec<_> = loaded
        .active
        .iter()
        .chain(loaded.needs_consent.iter())
        .collect();
    openguild_core::plugins::consent::grant_all(&root, &all).map_err(err)?;
    reinstall_plugins(&store);
    Ok(())
}

/// BUG-288: 전체 해제 — 지금 있는 플러그인 전부를 철회한다.
#[tauri::command]
pub async fn plugin_revoke_all(store: State<'_, Store>) -> Result<(), String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    let root = store.paths.guild_root.clone();
    let loaded = openguild_core::plugins::load_all(&root);
    let names: Vec<&str> = loaded
        .active
        .iter()
        .chain(loaded.needs_consent.iter())
        .map(|p| p.def.name.as_str())
        .collect();
    openguild_core::plugins::consent::revoke_all(&root, &names).map_err(err)?;
    reinstall_plugins(&store);
    Ok(())
}

/// BUG-288: 자동 허용 켜기/끄기. 끄면 지금 돌던 것은 그대로 돈다.
#[tauri::command]
pub async fn plugin_set_auto_allow(store: State<'_, Store>, on: bool) -> Result<(), String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    let root = store.paths.guild_root.clone();
    if on {
        openguild_core::plugins::consent::enable_auto_allow(&root).map_err(err)?;
    } else {
        openguild_core::plugins::consent::disable_auto_allow(&root).map_err(err)?;
    }
    reinstall_plugins(&store);
    Ok(())
}

// ─────────── DEV-400: 길드 밖 플러그인(소스) — 데스크톱 화면 ───────────
//
// 규칙은 CLI 와 같다([[DEV-399]]): 소스·사용 기록은 이 기계의 `~/.openguild/` 에 남고, 복사하지
// 않고 그 자리에서 적재한다. **쓰기로 한 것도 동의 전에는 안 돈다** — 추가와 허용은 다른 일이다.
// 목록이 바뀌면 곧바로 다시 꽂는다(허용과 같은 이유 — 앱을 다시 켜야 반영되면 고장으로 보인다).

use openguild_core::plugins::sources::{self, AddOutcome, SourceStatus};

#[tauri::command]
pub async fn plugin_sources(store: State<'_, Store>) -> Result<Vec<SourceStatus>, String> {
    if no_guild_open(&store) {
        return Ok(Vec::new());
    }
    Ok(sources::status(&store.paths.guild_root))
}

/// 폴더 하나를 더한다 — 플러그인이 하나면 바로 이 길드에서 쓰고, 여럿이면 소스로만 등록한다.
#[tauri::command]
pub async fn plugin_add_folder(
    store: State<'_, Store>,
    path: String,
) -> Result<AddOutcome, String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    let out =
        sources::add_folder(&store.paths.guild_root, std::path::Path::new(&path)).map_err(err)?;
    reinstall_plugins(&store);
    Ok(out)
}

#[tauri::command]
pub async fn plugin_use(
    store: State<'_, Store>,
    source: String,
    folder: String,
) -> Result<(), String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    sources::use_plugin(&store.paths.guild_root, &source, &folder).map_err(err)?;
    reinstall_plugins(&store);
    Ok(())
}

/// 이 길드에서 안 쓴다 — 파일은 그대로. `(소스, 폴더)` 로 정확히 짚는다.
#[tauri::command]
pub async fn plugin_stop_using(
    store: State<'_, Store>,
    source: String,
    folder: String,
) -> Result<(), String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    sources::stop_using_entry(&store.paths.guild_root, &source, &folder).map_err(err)?;
    reinstall_plugins(&store);
    Ok(())
}

/// 소스 등록 해제 — 그 소스에서 쓰던 것은 **모든 길드에서** 빠진다(파일은 그대로).
#[tauri::command]
pub async fn plugin_source_remove(store: State<'_, Store>, name: String) -> Result<(), String> {
    if no_guild_open(&store) {
        return Err(NO_GUILD_ERR.into());
    }
    sources::remove_source(&name).map_err(err)?;
    reinstall_plugins(&store);
    Ok(())
}

/// DEV-394: 다시 읽기 — 디스크의 정의로 다시 꽂는다. 바뀐 정의는 동의가 풀려 멈춘다.
/// 자동 감지는 안 한다(손보는 중인 정의가 저장되는 순간 돌면 안 된다).
#[tauri::command]
pub async fn plugin_reload(store: State<'_, Store>) -> Result<PluginStatus, String> {
    if no_guild_open(&store) {
        return Ok(PluginStatus::no_guild());
    }
    reinstall_plugins(&store);
    openguild_core::plugins::view::status(&store, openguild_core::plugins::Scope::Gui, true)
        .map_err(err)
}

/// 동의가 바뀌면 **즉시** 반영한다. 적재는 길드를 열 때 한 번이지만, 방금
/// 허용해 놓고 앱을 다시 켜야 도는 것은 고장으로 보인다.
fn reinstall_plugins(store: &Store) {
    crate::install_plugins_for_gui(store);
}

// ─────────────────────── meta ───────────────────────

#[tauri::command]
pub async fn list_quest_types(store: State<'_, Store>) -> Result<Vec<QuestType>, String> {
    meta_svc::list_quest_types(&store.index_pool)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn list_quest_statuses(store: State<'_, Store>) -> Result<Vec<QuestStatus>, String> {
    meta_svc::list_quest_statuses(&store.index_pool)
        .await
        .map_err(err)
}

// ─────────────────────── quests (read) ───────────────────────

#[tauri::command]
pub async fn list_quests(
    store: State<'_, Store>,
    query: Option<ListQuery>,
) -> Result<Vec<QuestRow>, String> {
    let q = query.unwrap_or_default();
    // REQ-010: 첨부 이름 검색 지원 — ops 래퍼가 사이드카 사전 스캔을 한다.
    openguild_core::ops::quests::list_quests(&store, &q)
        .await
        .map_err(err)
}

/// REQ-040: 쿼리 결과에 칠할 말 — 서버의 `GET /api/query/highlights` 와 같다.
#[tauri::command]
pub async fn query_highlights(
    q: String,
    of: Option<String>,
) -> Result<Vec<openguild_core::query::HitTerm>, String> {
    openguild_core::query::highlights_for(of.as_deref().unwrap_or("quest"), &q)
        .map_err(|e| e.to_string())
}

/// 길드 전체 댓글을 쿼리로 — 서버의 `GET /api/comments?q=` 와 같다.
#[tauri::command]
pub async fn search_comments(
    store: State<'_, Store>,
    q: Option<String>,
) -> Result<Vec<openguild_core::services::comments::GlobalComment>, String> {
    openguild_core::services::comments::search_global(
        &store.index_pool,
        openguild_core::services::comments::GlobalCommentsFilter {
            query: q.as_deref(),
            ..Default::default()
        },
    )
    .await
    .map_err(err)
}

/// BUG-247: 강화 검색(REQ-009) 의 데스크톱 경로.
///
/// 서버는 `GET /api/search` 로 같은 일을 한다. 그쪽만 있고 여기가 없어서
/// 데스크톱 앱에서는 도서관 첨부 검색·검색 팔레트의 '넓게' 가 통째로 죽어
/// 있었다. 영역 파싱과 오타 거부는 서버 핸들러(`meta::enhanced_search`)와
/// 동일하게 맞춘다 — 두 경로가 다르게 굴면 그게 다음 버그다.
#[tauri::command]
pub async fn search_docs(
    store: State<'_, Store>,
    q: String,
    r#in: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<openguild_core::ops::search::SearchHit>, String> {
    use openguild_core::ops::search::SearchField;
    let fields: Vec<SearchField> = match r#in.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let mut out = Vec::new();
            for part in raw.split(',') {
                match SearchField::parse(part) {
                    Some(f) if !out.contains(&f) => out.push(f),
                    Some(_) => {}
                    // 오타를 조용히 무시하면 "왜 안 나오지" 로 이어진다.
                    None => {
                        return Err(format!(
                            "알 수 없는 검색 영역: '{}' (body / comment / attachment / memo)",
                            part.trim()
                        ));
                    }
                }
            }
            out
        }
        _ => SearchField::defaults(),
    };
    openguild_core::ops::search::search(&store, &q, &fields, limit)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn list_deleted_quests(store: State<'_, Store>) -> Result<Vec<QuestRow>, String> {
    read::list_deleted(&store.index_pool).await.map_err(err)
}

#[tauri::command]
pub async fn get_quest(store: State<'_, Store>, id: i64) -> Result<QuestDetail, String> {
    let mut detail = read::get(&store.index_pool, id).await.map_err(err)?;
    detail.tags = openguild_core::ops::quests::list_quest_tags(&store, &detail.quest.quest_id)
        .map_err(err)?;
    // DEV-156: 첨부 목록(sidecar)은 Store 가 필요 — 여기서 채운다.
    detail.attachments =
        openguild_core::ops::attachments::list_quest_attachments(&store, &detail.quest.quest_id);
    detail.version = openguild_core::ops::quests::file_version(&store, &detail.quest.quest_id);
    Ok(detail)
}

#[tauri::command]
pub async fn get_quest_by_slug(
    store: State<'_, Store>,
    slug: String,
) -> Result<QuestDetail, String> {
    // DEV-137 (Phase 2): 상세 진입 시 그 파일만 lazy mtime 체크 — GUI 를 켜둔
    // 채 외부 편집한 경우에도 상세 화면은 최신. 실패는 무시 (stale 표시가
    // 에러보다 낫다).
    let _ = openguild_core::incremental::refresh_quest_if_stale(&store, &slug).await;
    let mut detail = read::get_by_slug(&store.index_pool, &slug)
        .await
        .map_err(err)?;
    detail.tags = openguild_core::ops::quests::list_quest_tags(&store, &slug).map_err(err)?;
    // DEV-156: 첨부 목록(sidecar) 채우기.
    detail.attachments = openguild_core::ops::attachments::list_quest_attachments(&store, &slug);
    // DEV-435: 편집을 시작할 때의 번호.
    detail.version = openguild_core::ops::quests::file_version(&store, &slug);
    Ok(detail)
}

// ─────────────────────── DEV-156: quest/campaign 첨부 목록 ───────────────────────

/// quest 첨부 추가 (이미 저장된 .guild/attachments 경로 + 원본 파일명). 갱신 목록.
#[tauri::command]
pub async fn add_quest_attachment(
    store: State<'_, Store>,
    slug: String,
    path: String,
    name: String,
) -> Result<Vec<openguild_core::models::QuestAttachment>, String> {
    openguild_core::ops::attachments::add_quest_attachment(&store, &slug, &path, &name)
        .await
        .map_err(err)
}

/// quest 첨부 제거 (목록에서만). 갱신 목록.
#[tauri::command]
pub async fn remove_quest_attachment(
    store: State<'_, Store>,
    slug: String,
    path: String,
) -> Result<Vec<openguild_core::models::QuestAttachment>, String> {
    openguild_core::ops::attachments::remove_quest_attachment(&store, &slug, &path)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn add_campaign_attachment(
    store: State<'_, Store>,
    slug: String,
    path: String,
    name: String,
) -> Result<Vec<openguild_core::models::QuestAttachment>, String> {
    openguild_core::ops::attachments::add_campaign_attachment(&store, &slug, &path, &name)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn remove_campaign_attachment(
    store: State<'_, Store>,
    slug: String,
    path: String,
) -> Result<Vec<openguild_core::models::QuestAttachment>, String> {
    openguild_core::ops::attachments::remove_campaign_attachment(&store, &slug, &path)
        .await
        .map_err(err)
}

/// DEV-237: 도서관 문서 첨부 — 이미지/동영상 외 임의 파일.
#[tauri::command]
pub async fn add_book_attachment(
    store: State<'_, Store>,
    book_id: String,
    path: String,
    name: String,
) -> Result<Vec<openguild_core::models::QuestAttachment>, String> {
    openguild_core::ops::attachments::add_book_attachment(&store, &book_id, &path, &name)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn remove_book_attachment(
    store: State<'_, Store>,
    book_id: String,
    path: String,
) -> Result<Vec<openguild_core::models::QuestAttachment>, String> {
    openguild_core::ops::attachments::remove_book_attachment(&store, &book_id, &path)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn list_quest_candidates(
    store: State<'_, Store>,
    id: i64,
    relation: String,
) -> Result<Vec<QuestRow>, String> {
    read::list_candidates(&store.index_pool, id, &relation)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn list_quest_positions(store: State<'_, Store>) -> Result<Vec<QuestPosition>, String> {
    read::list_positions(&store.index_pool).await.map_err(err)
}

#[tauri::command]
pub async fn list_quest_dependencies(
    store: State<'_, Store>,
) -> Result<Vec<QuestDependency>, String> {
    read::list_dependencies(&store.index_pool)
        .await
        .map_err(err)
}

/// DEV-013: quest 의 변경 이력.
#[tauri::command]
pub async fn list_quest_history(
    store: State<'_, Store>,
    id: i64,
) -> Result<Vec<QuestHistoryEntry>, String> {
    read::list_history(&store.index_pool, id).await.map_err(err)
}

// ─────────────────────── quests (mutation) ───────────────────────

#[tauri::command]
pub async fn create_quest(
    store: State<'_, Store>,
    body: CreateQuestRequest,
) -> Result<QuestRow, String> {
    ops::create_quest(&store, body).await.map_err(app_err)
}

#[tauri::command]
pub async fn update_quest(
    store: State<'_, Store>,
    id: i64,
    body: UpdateQuestRequest,
) -> Result<QuestRow, String> {
    ops::update_quest(&store, id, body).await.map_err(edit_err)
}

#[tauri::command]
pub async fn change_quest_status(
    store: State<'_, Store>,
    id: i64,
    body: ChangeStatusRequest,
) -> Result<QuestRow, String> {
    ops::change_status(&store, id, body).await.map_err(app_err)
}

#[tauri::command]
pub async fn change_quest_parent(
    store: State<'_, Store>,
    id: i64,
    body: ChangeParentRequest,
) -> Result<QuestRow, String> {
    ops::change_parent(&store, id, body).await.map_err(err)
}

/// DEV-076 / BUG-031: 희망 / 필수 기한 설정 / 해제.
///
/// body JSON 키 존재 여부로 변경 의도 구분:
///   { "desired_due": "2026-06-15" }  → 설정
///   { "desired_due": null }          → 해제
///   {}                                → no-op
/// (서버 routes/quests.rs::set_due_dates 와 동일 contract.)
#[tauri::command]
pub async fn set_quest_due_dates(
    store: State<'_, Store>,
    id: i64,
    body: serde_json::Value,
) -> Result<QuestRow, String> {
    use serde_json::Value;
    fn parse_field(body: &Value, key: &str) -> Option<Option<String>> {
        let obj = body.as_object()?;
        let v = obj.get(key)?;
        Some(match v {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => return None,
        })
    }
    let desired = parse_field(&body, "desired_due");
    let required = parse_field(&body, "required_due");
    ops::set_due_dates(&store, id, desired, required)
        .await
        .map_err(err)
}

/// DEV-068: tag 전체 교체. 정규화 (trim + dedupe + 빈 제거) 는 service 위임.
#[tauri::command]
pub async fn set_quest_tags(
    store: State<'_, Store>,
    id: i64,
    tags: Vec<String>,
) -> Result<QuestRow, String> {
    ops::set_quest_tags(&store, id, tags).await.map_err(err)
}

/// BUG-287: 태그 붙이기·떼기 — 전체 교체와 달리 읽은 뒤 남이 붙인 태그를 안 지운다.
#[tauri::command]
pub async fn edit_quest_tags(
    store: State<'_, Store>,
    id: i64,
    edit: openguild_core::ops::TagEdit,
) -> Result<QuestRow, String> {
    openguild_core::ops::quests::edit_quest_tags(&store, id, edit)
        .await
        .map_err(err)
}

/// DEV-055: quest 의 type 변경 — slug 가 바뀜.
#[tauri::command]
pub async fn change_quest_type(
    store: State<'_, Store>,
    id: i64,
    body: openguild_core::models::ChangeTypeRequest,
) -> Result<QuestRow, String> {
    ops::change_quest_type(&store, id, body).await.map_err(err)
}

#[tauri::command]
pub async fn delete_quest(
    store: State<'_, Store>,
    id: i64,
    cascade: Option<Vec<i64>>,
) -> Result<(), String> {
    let cascade_ids = cascade.unwrap_or_default();
    ops::delete_quest(&store, id, &cascade_ids)
        .await
        .map_err(app_err)
}

#[tauri::command]
pub async fn restore_quest(store: State<'_, Store>, id: i64) -> Result<QuestRow, String> {
    ops::restore_quest(&store, id).await.map_err(err)
}

#[tauri::command]
pub async fn add_prerequisite(
    store: State<'_, Store>,
    id: i64,
    body: AddPrerequisiteRequest,
) -> Result<(), String> {
    ops::add_prerequisite(&store, id, body).await.map_err(err)
}

#[tauri::command]
pub async fn remove_prerequisite(
    store: State<'_, Store>,
    id: i64,
    prereq_id: i64,
) -> Result<(), String> {
    ops::remove_prerequisite(&store, id, prereq_id)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn update_quest_position(
    store: State<'_, Store>,
    id: i64,
    body: UpdatePositionRequest,
) -> Result<QuestPosition, String> {
    // update_position 은 UI 상태 — SQL 만 (services 의 read 모듈에 위치).
    // BUG-286: 파일(positions.json)이 진리원 — ops 가 파일과 DB 를 함께 쓴다.
    openguild_core::ops::positions::update_position(&store, id, body)
        .await
        .map_err(err)
}

/// BUG-284: 여러 위치를 한 트랜잭션으로 — 서버의 `PUT /api/quest-positions` 와 같다.
#[tauri::command]
pub async fn update_quest_positions(
    store: State<'_, Store>,
    items: Vec<openguild_core::models::PositionItem>,
) -> Result<serde_json::Value, String> {
    let written = openguild_core::ops::positions::update_positions(&store, &items)
        .await
        .map_err(err)?;
    Ok(serde_json::json!({ "written": written }))
}

// ─────────────────────── admin ───────────────────────

#[tauri::command]
pub async fn admin_create_snapshot(
    store: State<'_, Store>,
) -> Result<snapshot::SnapshotInfo, String> {
    snapshot::create_snapshot(&store).await.map_err(err)
}

#[tauri::command]
pub async fn admin_list_snapshots(
    store: State<'_, Store>,
) -> Result<Vec<snapshot::SnapshotInfo>, String> {
    snapshot::list_snapshots(&store.paths).map_err(err)
}

/// BUG-274: 앱의 언어를 Rust 쪽에도 — `~/.openguild/locale.json`(CLI · 서버와 같은 파일). 예전엔 화면만 바뀌어 Rust 가
/// 만든 문장(오류 · 플러그인 문제)은 계속 한국어였다. Rust 는 이 파일을 매번 읽으므로 바로 먹는다.
#[tauri::command]
pub fn set_locale(locale: String) -> Result<(), String> {
    let l = openguild_core::locale::Locale::parse(&locale)
        .ok_or_else(|| format!("unknown locale: {locale}"))?;
    if openguild_core::locale::load_saved().ok() == Some(l) {
        return Ok(());
    }
    openguild_core::locale::save(l).map_err(err)
}

/// DEV-436: 길드 밖 백업 파일(backup-archive 가 쌓아 둔 것 등)을 읽어 본다 — 복원 전에 무엇인지 보여 주려고.
#[tauri::command]
pub async fn admin_inspect_backup_file(
    store: State<'_, Store>,
    path: String,
) -> Result<snapshot::BackupFileInfo, String> {
    snapshot::inspect_backup_file(&store.paths, std::path::Path::new(&path))
        .await
        .map_err(err)
}

/// DEV-436: 길드 밖 백업 파일로 복원. 다른 길드의 것이면 `allow_other_guild` 가 있어야 한다.
#[tauri::command]
pub async fn admin_restore_backup_file(
    store: State<'_, Store>,
    path: String,
    allow_other_guild: bool,
) -> Result<snapshot::BackupFileInfo, String> {
    snapshot::restore_backup_file(&store, std::path::Path::new(&path), allow_other_guild)
        .await
        .map_err(err)
}

/// DEV-175: 특정 백업(스냅샷) 삭제.
#[tauri::command]
pub fn admin_delete_snapshot(store: State<'_, Store>, ts: String) -> Result<(), String> {
    snapshot::delete_snapshot(&store.paths, &ts).map_err(err)
}

#[derive(Debug, Deserialize)]
pub struct RestoreArgs {
    /// 특정 timestamp (`YYYYMMDD-HHMMSS`). 미지정 시 최신.
    #[serde(default)]
    pub to: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RestoreResult {
    pub restored_to: String,
}

#[tauri::command]
pub async fn admin_restore(
    store: State<'_, Store>,
    args: RestoreArgs,
) -> Result<RestoreResult, String> {
    let snapshots = snapshot::list_snapshots(&store.paths).map_err(err)?;
    let target = if let Some(ts) = args.to {
        snapshots
            .iter()
            .find(|s| s.timestamp == ts)
            .cloned()
            .ok_or_else(|| format!("snapshot {ts} 없음"))?
    } else {
        snapshots
            .last()
            .cloned()
            .ok_or_else(|| "사용 가능한 snapshot 이 없습니다".to_string())?
    };
    snapshot::restore_snapshot(&store, &target)
        .await
        .map_err(err)?;
    Ok(RestoreResult {
        restored_to: target.timestamp,
    })
}

#[tauri::command]
pub async fn admin_check_drift(store: State<'_, Store>) -> Result<drift::DriftReport, String> {
    drift::detect_drift(&store).await.map_err(err)
}

#[derive(Debug, Serialize)]
pub struct ReindexResult {
    pub types_loaded: usize,
    pub statuses_loaded: usize,
    pub quests_loaded: usize,
    pub dependencies_loaded: usize,
    pub positions_restored: usize,
    pub skipped: Vec<SkippedFile>,
}

#[derive(Debug, Serialize)]
pub struct SkippedFile {
    pub path: String,
    pub reason: String,
}

/// 비정상 quest 파일 (정의되지 않은 status / 파싱 실패) 목록. GUI 시동 알림 +
/// admin 재검사용. read-only (DB 안 건드림).
#[tauri::command]
pub async fn list_problem_files(store: State<'_, Store>) -> Result<Vec<SkippedFile>, String> {
    Ok(openguild_core::health::list_problem_quest_files(&store)
        .await
        .into_iter()
        .map(|(path, reason)| SkippedFile { path, reason })
        .collect())
}

#[tauri::command]
pub async fn admin_reindex(store: State<'_, Store>) -> Result<ReindexResult, String> {
    let report = reindex::reindex(&store).await.map_err(err)?;
    Ok(ReindexResult {
        types_loaded: report.types_loaded,
        statuses_loaded: report.statuses_loaded,
        quests_loaded: report.quests_loaded,
        dependencies_loaded: report.dependencies_loaded,
        positions_restored: report.positions_restored,
        skipped: report
            .skipped
            .into_iter()
            .map(|(path, reason)| SkippedFile { path, reason })
            .collect(),
    })
}

/// DEV-162: index.db VACUUM (런타임 정비). admin 페이지 '정리' 버튼.
#[tauri::command]
pub async fn admin_vacuum(
    store: State<'_, Store>,
) -> Result<openguild_core::maintenance::VacuumReport, String> {
    openguild_core::maintenance::vacuum(&store)
        .await
        .map_err(err)
}

/// DEV-162: journal.db(AOF) 최근 op. admin 페이지 '최근 작업' 뷰.
#[tauri::command]
pub async fn admin_journal_tail(
    store: State<'_, Store>,
    count: Option<i64>,
) -> Result<openguild_core::maintenance::JournalTail, String> {
    let tail = openguild_core::maintenance::journal_tail(&store.paths, count.unwrap_or(50))
        .await
        .map_err(err)?;
    Ok(tail.unwrap_or_default())
}

// ─────────────────────── admin meta (DEV-014) ───────────────────────

/// 사용 중 quest 수를 포함한 type DTO — UI 의 "삭제 가능?" 판단 용도.
#[derive(Debug, Serialize)]
pub struct QuestTypeWithCount {
    #[serde(flatten)]
    pub row: QuestType,
    pub quest_count: i64,
}

#[derive(Debug, Serialize)]
pub struct QuestStatusWithCount {
    #[serde(flatten)]
    pub row: QuestStatus,
    pub quest_count: i64,
}

#[tauri::command]
pub async fn admin_list_types(store: State<'_, Store>) -> Result<Vec<QuestTypeWithCount>, String> {
    let rows = meta_svc::list_quest_types(&store.index_pool)
        .await
        .map_err(err)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let quest_count = meta_ops::count_quests_by_type(&store.index_pool, row.id)
            .await
            .map_err(err)?;
        out.push(QuestTypeWithCount { row, quest_count });
    }
    Ok(out)
}

#[tauri::command]
pub async fn admin_list_statuses(
    store: State<'_, Store>,
) -> Result<Vec<QuestStatusWithCount>, String> {
    let rows = meta_svc::list_quest_statuses(&store.index_pool)
        .await
        .map_err(err)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let quest_count = meta_ops::count_quests_by_status(&store.index_pool, row.id)
            .await
            .map_err(err)?;
        out.push(QuestStatusWithCount { row, quest_count });
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
pub struct CreateTypeBody {
    pub prefix: String,
    pub color: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[tauri::command]
pub async fn admin_create_type(
    store: State<'_, Store>,
    body: CreateTypeBody,
) -> Result<QuestType, String> {
    meta_ops::create_type(&store, body.prefix, body.color, body.description)
        .await
        .map_err(err)
}

#[derive(Debug, Deserialize)]
pub struct UpdateTypeBody {
    /// BUG-018: prefix rename 통합. 변경하지 않으려면 필드 생략.
    #[serde(default)]
    pub new_prefix: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// `null` outer = 변경 없음, `null` inner (= JS `null` 명시) 는 unset.
    /// JSON 으로는 `{"description": null}` vs 필드 자체 생략 으로 구분.
    #[serde(default, with = "double_option")]
    pub description: Option<Option<String>>,
}

#[tauri::command]
pub async fn admin_update_type(
    store: State<'_, Store>,
    prefix: String,
    body: UpdateTypeBody,
) -> Result<QuestType, String> {
    meta_ops::update_type(
        &store,
        prefix,
        body.new_prefix,
        body.color,
        body.description,
    )
    .await
    .map_err(err)
}

#[tauri::command]
pub async fn admin_delete_type(store: State<'_, Store>, prefix: String) -> Result<(), String> {
    meta_ops::delete_type(&store, prefix).await.map_err(err)
}

#[derive(Debug, Deserialize)]
pub struct CreateStatusBody {
    pub name_en: String,
    pub name_ko: String,
    pub color: String,
    #[serde(default)]
    pub sort_order: Option<i64>,
}

#[tauri::command]
pub async fn admin_create_status(
    store: State<'_, Store>,
    body: CreateStatusBody,
) -> Result<QuestStatus, String> {
    meta_ops::create_status(
        &store,
        body.name_en,
        body.name_ko,
        body.color,
        body.sort_order,
    )
    .await
    .map_err(err)
}

#[derive(Debug, Deserialize)]
pub struct UpdateStatusBody {
    /// BUG-018: slug rename 통합. 변경하지 않으려면 필드 생략.
    #[serde(default)]
    pub new_slug: Option<String>,
    #[serde(default)]
    pub name_en: Option<String>,
    #[serde(default)]
    pub name_ko: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub sort_order: Option<i64>,
    // DEV-093: 캠페인 진행도용 "완료" 카운트 토글.
    #[serde(default)]
    pub counts_as_done: Option<bool>,
}

#[tauri::command]
pub async fn admin_update_status(
    store: State<'_, Store>,
    slug: String,
    body: UpdateStatusBody,
) -> Result<QuestStatus, String> {
    meta_ops::update_status(
        &store,
        slug,
        body.new_slug,
        body.name_en,
        body.name_ko,
        body.color,
        body.sort_order,
        body.counts_as_done,
    )
    .await
    .map_err(err)
}

#[tauri::command]
pub async fn admin_delete_status(store: State<'_, Store>, slug: String) -> Result<(), String> {
    meta_ops::delete_status(&store, slug).await.map_err(err)
}

// ─────────────────────── tag defs (DEV-068) ───────────────────────

#[tauri::command]
pub async fn admin_list_tag_defs(store: State<'_, Store>) -> Result<Vec<QuestTagDef>, String> {
    meta_svc::list_quest_tag_defs(&store.index_pool)
        .await
        .map_err(err)
}

#[derive(Debug, Deserialize)]
pub struct UpsertTagDefBody {
    pub slug: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub description: String,
}

#[tauri::command]
pub async fn admin_upsert_tag_def(
    store: State<'_, Store>,
    body: UpsertTagDefBody,
) -> Result<QuestTagDef, String> {
    meta_ops::upsert_tag_def(&store, body.slug, body.color, body.description)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn admin_delete_tag_def(store: State<'_, Store>, slug: String) -> Result<(), String> {
    meta_ops::delete_tag_def(&store, slug).await.map_err(err)
}

/// serde: `Option<Option<T>>` 필드 생략 vs `null` 구분 — `update_type`
/// 의 `description` 이 unset (None) 인지 변경 없음 (Option::None) 인지
/// 구분하기 위함.
mod double_option {
    use serde::{Deserialize, Deserializer};
    pub fn deserialize<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
    where
        T: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Option::<T>::deserialize(d).map(Some)
    }
}

// ─────────────────────── recents (DEV-006) ───────────────────────

use openguild_core::recents;

/// DEV-052 후속 (4회차): 존재 여부를 enrichment 해서 frontend 가 사라진
/// 길드를 회색 처리 / 제거 액션을 제공할 수 있게.
#[derive(Serialize)]
pub struct RecentDto {
    pub path: String,
    pub name: String,
    pub last_opened: String,
    /// path 가 더 이상 존재하지 않으면 `true`. 외장 드라이브 일시적 unmount
    /// 일 수도 있으므로 자동 제거는 안 함.
    pub missing: bool,
}

#[tauri::command]
pub async fn list_recents() -> Result<Vec<RecentDto>, String> {
    let raw = recents::list().map_err(|e| format!("{e:#}"))?;
    Ok(raw
        .into_iter()
        .map(|r| {
            let p = std::path::Path::new(&r.path);
            // DEV-052 후속 (5회차): path 가 살아있어도 `.guild` 마커가 없으면
            // 더 이상 유효한 길드 아님 (사용자가 .guild 폴더만 삭제했거나
            // 디렉토리 자체를 재활용한 경우). missing 으로 취급해서 자동
            // 초기화 (실수로 빈 길드 생성) 방지.
            let missing = !p.exists() || !crate::has_guild_marker(p);
            RecentDto {
                missing,
                path: r.path,
                name: r.name,
                last_opened: r.last_opened,
            }
        })
        .collect())
}

#[tauri::command]
pub async fn clear_recents() -> Result<(), String> {
    recents::clear().map_err(|e| format!("{e:#}"))
}

/// DEV-052 후속 (4회차): 단일 항목 제거 — "사라진 길드" 목록 정리용.
#[tauri::command]
pub async fn remove_recent(path: String) -> Result<(), String> {
    recents::remove(&path).map_err(|e| format!("{e:#}"))
}

// ─────────────────────── launch (DEV-052) ───────────────────────

#[derive(Serialize)]
pub struct LaunchInfoDto {
    pub mode: &'static str, // "guild" | "welcome" | "uninit"
    pub uninit_path: Option<String>,
}

/// DEV-053: dialog 로 선택한 디렉토리가 유효한 길드인지 (마커 존재 여부) 검사.
///
/// 반환:
/// - `exists`: path 가 존재 (디렉토리 / 파일).
/// - `is_dir`: 디렉토리 여부 (`*.guild` 파일을 골랐을 수도 있음 — 부모 디렉토리).
/// - `has_marker`: `.guild/` 폴더 또는 `*.guild` 파일이 있는지.
/// - `resolved_path`: `*.guild` 파일이면 부모 디렉토리, 디렉토리면 그대로
///   (절대경로 + Windows `\\?\` 제거).
///
/// frontend 가 이 응답을 보고:
/// - `has_marker == true` → `open_guild_in_current_window(resolved_path)`.
/// - `has_marker == false` → uninit prompt 활성화 (`uninitPath = resolved_path`).
#[derive(Serialize)]
pub struct GuildPathInspect {
    pub exists: bool,
    pub is_dir: bool,
    pub has_marker: bool,
    pub resolved_path: String,
}

#[tauri::command]
pub fn inspect_guild_path(path: String) -> GuildPathInspect {
    let p = std::path::Path::new(&path);
    let exists = p.exists();
    if !exists {
        return GuildPathInspect {
            exists: false,
            is_dir: false,
            has_marker: false,
            resolved_path: path,
        };
    }
    // `.guild` 파일이면 parent 를 길드 root 로.
    let resolved = if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("guild") {
        p.parent()
            .map(|x| x.to_path_buf())
            .unwrap_or_else(|| p.to_path_buf())
    } else {
        p.to_path_buf()
    };
    // 절대화 + Windows `\\?\` 제거.
    let abs = openguild_core::recents::normalize_abs(&resolved);
    let abs_path = std::path::Path::new(&abs);
    GuildPathInspect {
        exists: true,
        is_dir: abs_path.is_dir(),
        has_marker: abs_path.is_dir() && crate::has_guild_marker(abs_path),
        resolved_path: abs,
    }
}

/// DEV-052: frontend 가 첫 진입 URL 결정용 — { mode, uninit_path }.
#[tauri::command]
pub fn launch_mode(state: State<'_, crate::LaunchInfo>) -> LaunchInfoDto {
    LaunchInfoDto {
        mode: state.mode,
        uninit_path: state.uninit_path.as_ref().map(|p| p.display().to_string()),
    }
}

/// DEV-444: 시동 인자로 받은 문서번호를 **한 번** 꺼낸다 — 두 번째부터는 `None`.
#[tauri::command]
pub fn take_launch_doc(state: State<'_, crate::LaunchDoc>) -> Option<String> {
    state.0.lock().ok().and_then(|mut d| d.take())
}

/// BUG-019: 현재 활성 길드 경로 (절대 경로). frontend 의 localStorage
/// namespace 분리 / 길드별 UI 상태 키 prefix 에 사용.
///
/// BUG(admin 보고): Welcome / Uninit 모드에서는 in-memory Store 의 **가짜**
/// 경로(`welcome_placeholder_path`)가 그대로 나갔다. 원래는 "frontend 가
/// `launch_mode.mode === "guild"` 일 때만 쓰라" 는 주석 계약이었는데,
/// `guildIdentity.ts` 의 `currentGuildId()` 가 그걸 안 지켰다 — 그래서 Welcome
/// 화면에서 만들어진 히스토리 항목이 placeholder 를 "현재 길드" 로 표식하고,
/// 뒤로가기로 그 항목에 도달하면 그 경로를 길드로 열려다 거부돼(BUG-236 가드)
/// "히스토리의 길드를 열지 못했습니다" 토스트가 떴다.
///
/// [[BUG-136]] 이 `current_guild_name` 에서 똑같은 계약 위반을 겪고 백엔드에서
/// 강제하는 쪽으로 바꿨다. 여기도 같게 만든다 — 계약을 주석으로 두면 언젠가
/// 누가 또 어긴다.
///
/// 판정은 **launch_mode 가 아니라 경로 자체**로 한다. launch_mode 는 길드를
/// 한 번 열면 Welcome 으로 돌아와도 "guild" 로 남아 stale 이다
/// (`routes/+page.svelte` 주석 참고). 반면 `guild_root` 가 placeholder 인 것은
/// "이 프로세스에서 아직 진짜 길드를 연 적이 없다" 와 정확히 같다.
#[tauri::command]
pub fn current_guild_path(store: State<'_, Store>) -> String {
    guild_path_for_frontend(&store.paths.guild_root)
}

/// 위 커맨드의 판정만 떼어낸 것 — `State` 없이 테스트할 수 있게.
pub fn guild_path_for_frontend(root: &std::path::Path) -> String {
    if crate::is_welcome_placeholder(root) {
        return String::new();
    }
    root.display().to_string()
}

/// DEV-141: 현재 길드 이름 — `{name}.guild` 마커의 stem 또는 디렉토리명
/// (recents 의 표시명과 동일 규칙). Nav 에서 어느 길드에 들어와 있는지 표시용.
///
/// BUG-136: 이전엔 "frontend 가 launch_mode 를 확인하고 쓰라"는 주석 계약만
/// 있었는데 Nav 가 확인 안 해서 Welcome 상태에서 placeholder 디렉토리명
/// ("openguild-welcome-placeholder")이 그대로 노출됐다 — 백엔드에서 강제:
/// guild 모드가 아니면 빈 문자열(Nav 는 빈 이름이면 배지 숨김).
#[tauri::command]
pub fn current_guild_name(store: State<'_, Store>, launch: State<'_, crate::LaunchInfo>) -> String {
    if launch.mode != "guild" {
        return String::new();
    }
    openguild_core::recents::guess_name(&store.paths.guild_root)
}

// ─── DEV-249: 커스텀 테마 프리셋 파일 (~/.openguild/themes.json) ───
// localStorage(WebView2 LevelDB — 사람이 열람/백업 불가) 대신 파일 저장.
// 내용의 파싱/검증은 frontend(customThemes.ts)가 담당 — 여기는 raw IO 만.

#[tauri::command]
pub fn load_custom_themes() -> Result<Option<String>, String> {
    let path = openguild_core::user_dirs::openguild_home()
        .map_err(err)?
        .join("themes.json");
    if !path.is_file() {
        return Ok(None);
    }
    std::fs::read_to_string(&path)
        .map(Some)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_custom_themes(content: String) -> Result<(), String> {
    let path = openguild_core::user_dirs::openguild_home()
        .map_err(err)?
        .join("themes.json");
    openguild_core::repo::fs::write_atomic(&path, &content).map_err(err)
}

/// BUG-041: DB schema 가 현재 binary 가 모르는 migration 까지 적용된 상태인지.
///
/// 응답:
/// - `is_ahead`: true 면 frontend 가 "업데이트 필요" 알림 표시.
/// - `ahead_versions`: DB 의 `_sqlx_migrations` 중 binary 가 모르는 version 목록.
/// - `binary_version`: 이 binary 의 CARGO_PKG_VERSION — 사용자가 "내 GUI 가
///   몇 버전" 인지 한 눈에 확인용.
/// - `latest_known_migration`: 이 binary 가 알고 있는 가장 큰 migration version
///   (= 빌드 시 `core/migrations` 의 max). DB 가 이보다 앞서 있으면 banner.
///
/// frontend 의 banner 가 이 값으로 사용자 행동 가이드 표시. Welcome/Uninit 모드
/// (in-memory) 는 항상 `is_ahead: false`.
#[derive(serde::Serialize)]
pub struct DbSchemaStatus {
    pub is_ahead: bool,
    pub ahead_versions: Vec<i64>,
    pub binary_version: String,
    pub latest_known_migration: Option<i64>,
}

/// BUG-170: 이 바이너리가 디버그 빌드인지 — 프런트의 디버그 훅
/// (`window.__ogNotify`) 노출 조건.
///
/// 프런트의 `import.meta.env.DEV` 는 **번들 모드**(vite dev server)라
/// Rust 프로파일과 무관하다. `cargo tauri build --debug` 처럼 디버그
/// 빌드로 패키징해도 프런트엔드는 production 번들이라 DEV=false 가 되어
/// 훅이 사라졌다(사용자 보고). 빌드 프로파일은 Rust 만 알고 있으므로
/// 여기서 알려준다 — 릴리스 빌드면 false 라 훅이 노출되지 않는다.
#[tauri::command]
pub fn is_debug_build() -> bool {
    cfg!(debug_assertions)
}

#[tauri::command]
pub fn get_db_schema_status(store: State<'_, Store>) -> DbSchemaStatus {
    let ahead = store.db_ahead_versions.clone();
    // binary 가 알고 있는 max migration — core 가 expose.
    let latest_known = openguild_core::db::latest_known_migration_version();
    DbSchemaStatus {
        is_ahead: !ahead.is_empty(),
        ahead_versions: ahead,
        binary_version: env!("CARGO_PKG_VERSION").to_string(),
        latest_known_migration: latest_known,
    }
}

/// DEV-052 후속: 길드 마커 없는 디렉토리에서 사용자가 "초기화" 승인 시
/// 호출. .guild 시드 생성 + Store::open + recents 등록 + Store / LaunchInfo
/// 를 swap. `unmanage` 의 deprecation 이유는 open_guild_in_current_window 주석 참고.
#[tauri::command]
#[allow(deprecated)]
pub fn init_and_open_guild(
    app: tauri::AppHandle,
    path: String,
    name: Option<String>,
) -> Result<(), String> {
    use tauri::Manager;

    let p = std::path::Path::new(&path);
    if !p.exists() {
        return Err(format!("path 가 존재하지 않습니다: {path}"));
    }

    // 1. .guild 디렉토리 시드. seed_guild_dir 는 idempotent 이라 안전.
    openguild_core::repo::seed_guild_dir(p).map_err(|e| format!("seed_guild_dir 실패: {e:#}"))?;

    // 2. <name>.guild 마커 파일 생성 (없으면). 이름은 인자 또는 디렉토리명.
    let guild_name = name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            p.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("guild")
                .to_string()
        });
    let marker = p.join(format!("{guild_name}.guild"));
    if !marker.exists() {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        // DEV-064: 마커 포맷은 core 공용 헬퍼 — schema_version 포함.
        let toml = openguild_core::guild_file::marker_content(&guild_name, &today);
        std::fs::write(&marker, toml).map_err(|e| format!("marker 파일 생성 실패: {e}"))?;
    }

    // 3. Store 열고 swap.
    let store = tauri::async_runtime::block_on(openguild_core::Store::open(p)).map_err(open_err)?;
    // BUG-049/DEV-121 fix: 초기화/연 길드도 시동 sync (open_guild_in_current_window 와 동일).
    if let Err(e) =
        tauri::async_runtime::block_on(openguild_core::incremental::sync_on_open(&store))
    {
        eprintln!("[openguild-gui] warn: sync_on_open 실패 — {e:#}");
    }
    if let Err(e) = openguild_core::recents::add(p) {
        eprintln!("[openguild-gui] warn: recents 갱신 실패 — {e:#}");
    }
    // DEV-379: 길드를 바꿨으면 플러그인도 그 길드 것으로 갈아 끼운다 —
    // 이전 길드의 플러그인이 새 길드의 이벤트를 받으면 안 된다.
    crate::install_plugins_for_gui(&store);
    // DEV-458: 옛 길드의 플러그인을 뗀다 — 실행기가 버려져야 그 길드의 시간마다 도는 줄과 전달 스레드가 멈춘다.
    // 실행기가 Store 사본을 들고 있어서, 떼지 않으면 Store 를 내려놓아도 둘이 서로를 붙잡고 계속 돈다.
    if let Some(old) = app.unmanage::<openguild_core::Store>() {
        old.events.clear_sink();
    }
    app.manage(store);
    // DEV-087 fix2: 새/초기화한 길드 디렉토리를 asset protocol scope 에 추가
    // (open_guild_in_current_window 와 동일 이유 — 배너/첨부 asset:// 차단 방지).
    // BUG-223: guild_root 가 아니라 guild_root/.guild 를 허용해야 함(숨김
    // 디렉터리는 와일드카드 매칭에서 제외되므로 리터럴로 넣어야 함).
    if let Err(e) = app
        .asset_protocol_scope()
        .allow_directory(p.join(".guild"), true)
    {
        eprintln!("[openguild-gui] warn: asset scope allow 실패 — {e:#}");
    }
    app.unmanage::<crate::LaunchInfo>();
    app.manage(crate::LaunchInfo {
        mode: "guild",
        uninit_path: None,
    });

    Ok(())
}

/// DEV-052 후속 (2회차): Welcome 의 recent 클릭 → 현재 프로세스의 Store 를
/// 새 path 로 교체 (Tauri 의 `unmanage` → `manage` 패턴). 새 창 spawn 안 함.
///
/// 동작:
/// 1. 새 path 의 Store 생성 (sqlx pool 등 미리 확보).
/// 2. recents 자동 등록.
/// 3. `unmanage::<Store>()` 로 기존 store 해제 (사용 중인 reference 는 Arc
///    refcount 로 자연 종료).
/// 4. `manage(new_store)` 로 새 store 등록.
/// 5. `LaunchInfo.mode` 도 "guild" 로 갱신.
///
/// frontend 는 응답 받은 직후 `goto('/')` 로 보드 진입.
///
/// BUG-245: `touch_recents = Some(false)` 면 최근 목록의 시각을 갱신하지 않는다.
/// 뒤로/앞으로 이동으로 **다른 길드의 히스토리 항목**에 도달하면 layout 의
/// history guard(DEV-355)가 그 길드를 다시 연다. 그때도 갱신하면 사용자가 직접
/// "연" 적 없는 길드가 최근 목록 맨 위로 올라오고 방금 쓰던 길드가 아래로
/// 밀린다(admin 보고: "뒤로가기 할 때 이상하게 정렬"). 그 경로만 false 로 부른다.
///
/// `unmanage` 는 Tauri 2 에서 deprecated (dangling ref 우려) 지만 본 앱은
/// 단일 사용자 + swap 이 사용자 명시 액션이라 다른 command 와 동시 실행이
/// 사실상 없음. 차후 Mutex<Store> 리팩터 시 제거.
#[tauri::command]
#[allow(deprecated)]
pub fn open_guild_in_current_window(
    app: tauri::AppHandle,
    path: String,
    // BUG-245: 최근 목록의 시각을 갱신할지(기본 true). 히스토리 복원은 false.
    touch_recents: Option<bool>,
) -> Result<(), String> {
    use tauri::Manager;

    let p = std::path::Path::new(&path);
    if !p.exists() {
        return Err(format!("path 가 존재하지 않습니다: {path}"));
    }
    // BUG-236 후속: **마커 유무와 무관하게** placeholder 는 절대 열지 않는다.
    //
    // 1차 수정은 `open_in_memory` 가 `.guild/` 마커를 만들지 않게 해서, 아래
    // `has_guild_marker` 검사가 걸러주기를 기대했다. 그런데 수정 **이전** 빌드가
    // 이미 만들어 둔 마커가 디스크에 남아 있으면 그 검사를 통과해 버린다 —
    // 실제로 사용자 환경에서 8/21 자 잔재 때문에 계속 재등록됐다.
    // 경로 자체로 막으면 잔재가 있든 없든 안전하다.
    if crate::is_welcome_placeholder(p) {
        return Err(
            "내부 placeholder 경로는 길드로 열 수 없습니다 (welcome 화면 전용).".to_string(),
        );
    }
    // DEV-052 후속 (5회차): `.guild` 마커가 없으면 Store::open 이 빈 길드를
    // 새로 만들어버림 → 사용자 실수로 보일 수 있음. 명시적 에러로 막고,
    // "이 위치 초기화" 흐름 (init_and_open_guild) 을 거치게 유도.
    if !crate::has_guild_marker(p) {
        return Err(format!(
            "'{path}' 에 길드 마커 (.guild/ 폴더 또는 *.guild 파일) 가 없습니다. \
             목록에서 제거하거나 새 위치를 지정하세요."
        ));
    }

    // 1. 새 Store 미리 열기 (실패 시 swap 안 함).
    let new_store =
        tauri::async_runtime::block_on(openguild_core::Store::open(p)).map_err(open_err)?;

    // BUG-049/DEV-121 fix: Welcome 에서 연 길드도 시동 sync 적용. 기존엔
    // sync_on_open 이 앱 부팅 시 '초기 길드' 에만 돌아, Welcome → 길드 열기
    // 흐름에서는 외부 편집이 동기화 안 돼 admin drift 가 남았다 (asset scope 와
    // 동일한 swap 누락 패턴). swap 전 새 store 에 sync.
    if let Err(e) =
        tauri::async_runtime::block_on(openguild_core::incremental::sync_on_open(&new_store))
    {
        eprintln!("[openguild-gui] warn: sync_on_open 실패 — {e:#}");
    }

    // 2. recents 등록 (실패해도 swap 진행). BUG-245: 히스토리 복원은 제외.
    if touch_recents.unwrap_or(true)
        && let Err(e) = openguild_core::recents::add(p)
    {
        eprintln!("[openguild-gui] warn: recents 갱신 실패 — {e:#}");
    }

    // DEV-379: 길드를 바꿨으면 플러그인도 그 길드 것으로 갈아 끼운다 —
    // 이전 길드의 플러그인이 새 길드의 이벤트를 받으면 안 된다. (asset scope
    // 와 같은 swap 누락 패턴이므로 여기 함께 둔다.)
    crate::install_plugins_for_gui(&new_store);

    // 3-4. 기존 store 해제 + 새 store 등록. DEV-458: 옛 길드의 플러그인도 뗀다(위 init 과 같은 까닭).
    if let Some(old) = app.unmanage::<openguild_core::Store>() {
        old.events.clear_sink();
    }
    app.manage(new_store);

    // DEV-087 fix2: 새 길드의 디렉토리를 asset protocol scope 에 추가.
    // startup 의 asset scope 는 초기 길드만 allow 하므로, Welcome 에서 다른
    // 길드를 열면 그 길드의 `.guild/assets|attachments` 가 scope 밖이 되어
    // 배너/첨부의 asset:// URL 이 차단됐다 (이미지 안 뜸). swap 마다 재적용.
    // BUG-223: guild_root 가 아니라 guild_root/.guild 를 허용해야 함(숨김
    // 디렉터리는 와일드카드 매칭에서 제외되므로 리터럴로 넣어야 함).
    if let Err(e) = app
        .asset_protocol_scope()
        .allow_directory(p.join(".guild"), true)
    {
        eprintln!("[openguild-gui] warn: asset scope allow 실패 — {e:#}");
    }

    // 5. launch mode → guild. unmanage/manage 동일 패턴.
    app.unmanage::<crate::LaunchInfo>();
    app.manage(crate::LaunchInfo {
        mode: "guild",
        uninit_path: None,
    });

    Ok(())
}

// ─────────────────────── Campaign (DEV-011) ───────────────────────

#[tauri::command]
pub async fn list_campaigns(
    store: State<'_, Store>,
    status: Option<String>,
    // DEV-451: 쿼리 문법(캠페인 키) — 서버 `?q=` 와 같다.
    q: Option<String>,
) -> Result<Vec<CampaignRow>, String> {
    if let Some(s) = status.as_deref()
        && s != "active"
        && s != "done"
    {
        return Err(format!(
            "invalid status '{s}' (expected 'active' or 'done')"
        ));
    }
    camp_svc::list_matching(&store.index_pool, status.as_deref(), q.as_deref())
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn create_campaign(
    store: State<'_, Store>,
    body: CreateCampaignRequest,
) -> Result<CampaignRow, String> {
    camp_ops::create_campaign(&store, body).await.map_err(err)
}

#[tauri::command]
pub async fn get_campaign(store: State<'_, Store>, slug: String) -> Result<CampaignDetail, String> {
    // DEV-178: quest 와 대칭 — 상세 진입 시 캠페인 본문 파일만 lazy mtime 체크해
    // GUI 를 켜둔 채 외부 편집한 경우에도 최신. 실패는 무시 (stale > 에러).
    let _ = openguild_core::incremental::refresh_campaign_if_stale(&store, &slug).await;
    let mut detail = camp_ops::fetch_detail(&store, &slug).await.map_err(err)?;
    // DEV-156: 첨부 목록(sidecar) 채우기.
    detail.attachments = openguild_core::ops::attachments::list_campaign_attachments(&store, &slug);
    Ok(detail)
}

#[tauri::command]
pub async fn update_campaign(
    store: State<'_, Store>,
    slug: String,
    body: UpdateCampaignRequest,
) -> Result<CampaignRow, String> {
    let row = camp_svc::fetch_by_slug(&store.index_pool, &slug)
        .await
        .map_err(err)?;
    camp_ops::update_campaign(&store, row.id, body)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn delete_campaign(store: State<'_, Store>, slug: String) -> Result<(), String> {
    let row = camp_svc::fetch_by_slug(&store.index_pool, &slug)
        .await
        .map_err(err)?;
    camp_ops::delete_campaign(&store, row.id).await.map_err(err)
}

/// DEV-226: 캠페인 변경 이력 — quest history 와 대칭.
#[tauri::command]
pub async fn campaign_history(
    store: State<'_, Store>,
    slug: String,
) -> Result<Vec<CampaignHistoryEntry>, String> {
    let row = camp_svc::fetch_by_slug(&store.index_pool, &slug)
        .await
        .map_err(err)?;
    camp_svc::list_history(&store.index_pool, row.id)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn campaign_link_quest(
    store: State<'_, Store>,
    slug: String,
    body: LinkQuestRequest,
) -> Result<(), String> {
    let row = camp_svc::fetch_by_slug(&store.index_pool, &slug)
        .await
        .map_err(err)?;
    camp_ops::link_quest_by_slug(&store, row.id, &body.quest_slug)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn campaign_unlink_quest(
    store: State<'_, Store>,
    slug: String,
    quest_slug: String,
) -> Result<(), String> {
    let row = camp_svc::fetch_by_slug(&store.index_pool, &slug)
        .await
        .map_err(err)?;
    camp_ops::unlink_quest_by_slug(&store, row.id, &quest_slug)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn campaign_checklist_add(
    store: State<'_, Store>,
    slug: String,
    body: AddChecklistRequest,
) -> Result<CampaignChecklistItem, String> {
    let row = camp_svc::fetch_by_slug(&store.index_pool, &slug)
        .await
        .map_err(err)?;
    camp_ops::add_checklist_line(&store, row.id, &body.text)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn campaign_checklist_set(
    store: State<'_, Store>,
    slug: String,
    index: usize,
    checked: bool,
) -> Result<(), String> {
    let row = camp_svc::fetch_by_slug(&store.index_pool, &slug)
        .await
        .map_err(err)?;
    camp_ops::set_checklist_checked_by_index(&store, row.id, index, checked)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn campaign_checklist_rm(
    store: State<'_, Store>,
    slug: String,
    index: usize,
) -> Result<(), String> {
    let row = camp_svc::fetch_by_slug(&store.index_pool, &slug)
        .await
        .map_err(err)?;
    camp_ops::remove_checklist_by_index(&store, row.id, index)
        .await
        .map_err(err)
}

/// 캠페인 목록 화면용 — 전체 캠페인 summary(진행도 포함).
#[tauri::command]
pub async fn list_campaign_all_summaries(
    store: State<'_, Store>,
) -> Result<Vec<CampaignSummary>, String> {
    camp_svc::list_all_summaries(&store.index_pool)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn list_campaign_active_summaries(
    store: State<'_, Store>,
) -> Result<Vec<CampaignSummary>, String> {
    camp_svc::list_active_summaries(&store.index_pool)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn list_campaign_upcoming_summaries(
    store: State<'_, Store>,
    days: Option<i64>,
) -> Result<Vec<CampaignSummary>, String> {
    let today = openguild_core::time::today_local_iso_date();
    let d = days.unwrap_or(7);
    camp_svc::list_upcoming_summaries(&store.index_pool, &today, d)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn list_campaigns_for_quest(
    store: State<'_, Store>,
    quest_id: i64,
) -> Result<Vec<CampaignRow>, String> {
    camp_svc::list_for_quest(&store.index_pool, quest_id)
        .await
        .map_err(err)
}

// ─────────────────────── DEV-012/016: content 응답 공용 shape ───────────────────────

/// `.guild/rules.md` / `.guild/quests/{slug}.{comments,memo}.md` 의 GET 응답.
/// 파일 부재 시 `content: null`.
#[derive(serde::Serialize)]
pub struct ContentResponse {
    pub content: Option<String>,
}

// DEV-016 호환 alias.
pub type RulesResponse = ContentResponse;

#[tauri::command]
pub fn get_rules(store: State<'_, Store>) -> Result<RulesResponse, String> {
    let content = openguild_core::ops::rules::get_rules(&store).map_err(err)?;
    Ok(RulesResponse { content })
}

#[tauri::command]
pub async fn set_rules(store: State<'_, Store>, content: String) -> Result<RulesResponse, String> {
    openguild_core::ops::rules::set_rules(&store, content.clone())
        .await
        .map_err(err)?;
    Ok(RulesResponse {
        content: Some(content),
    })
}

// ─── DEV-016 (multi-file): 다중 길드 규칙 ───

use openguild_core::repo::rules::RuleEntry;

#[derive(serde::Serialize)]
pub struct RulesListResponse {
    pub entries: Vec<RuleEntry>,
}

#[derive(serde::Serialize)]
pub struct RuleResponse {
    pub slug: String,
    pub content: Option<String>,
    /// DEV-243: 자유 태그.
    #[serde(default)]
    pub tags: Vec<String>,
    /// DEV-182: 생성 / 마지막 본문 저장 시각. 파일 부재 시 빈 문자열.
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[tauri::command]
pub fn list_rules(store: State<'_, Store>) -> Result<RulesListResponse, String> {
    let entries = openguild_core::ops::rules::list_rules(&store).map_err(err)?;
    Ok(RulesListResponse { entries })
}

/// DEV-290: 규칙 변경 이력(최신→과거).
#[tauri::command]
pub fn rule_history(
    store: State<'_, Store>,
    slug: String,
) -> Result<Vec<openguild_core::repo::history::HistoryEntry>, String> {
    openguild_core::ops::rules::history(&store, &slug).map_err(err)
}

#[tauri::command]
pub fn get_rule(store: State<'_, Store>, slug: String) -> Result<RuleResponse, String> {
    let entry = openguild_core::ops::rules::get_rule_entry(&store, &slug).map_err(err)?;
    Ok(match entry {
        Some(e) => RuleResponse {
            slug: e.slug,
            content: Some(e.content),
            tags: e.tags,
            created_at: e.created_at,
            updated_at: e.updated_at,
        },
        None => RuleResponse {
            slug,
            content: None,
            tags: vec![],
            created_at: String::new(),
            updated_at: String::new(),
        },
    })
}

#[tauri::command]
pub async fn set_rule(
    store: State<'_, Store>,
    slug: String,
    content: String,
    base_content: Option<String>,
) -> Result<RuleResponse, String> {
    // DEV-435: 편집을 시작할 때 본 본문 — 그사이 바뀐 것과 합치거나 같은 줄이면 충돌.
    let base = openguild_core::ops::EditBase {
        text: base_content,
        version: None,
    };
    openguild_core::ops::rules::set_rule_with(&store, &slug, content.clone(), base)
        .await
        .map_err(edit_err)?;
    // BUG-134 패턴: 본문 저장은 tags 를 보존하지만, 응답엔 실제 현재 tags/시각을 재조회.
    // 본문도 파일에서 — 그사이 바뀐 본문과 합쳤으면 보낸 것과 다르다(화면은 이것을 다음 편집의 출발점으로 쓴다).
    let entry = openguild_core::ops::rules::get_rule_entry(&store, &slug).map_err(err)?;
    Ok(RuleResponse {
        slug,
        content: Some(entry.as_ref().map_or(content, |e| e.content.clone())),
        tags: entry.as_ref().map(|e| e.tags.clone()).unwrap_or_default(),
        created_at: entry
            .as_ref()
            .map(|e| e.created_at.clone())
            .unwrap_or_default(),
        updated_at: entry.map(|e| e.updated_at).unwrap_or_default(),
    })
}

#[tauri::command]
pub async fn create_rule(
    store: State<'_, Store>,
    slug: String,
    content: Option<String>,
) -> Result<RuleResponse, String> {
    let c = content.unwrap_or_default();
    openguild_core::ops::rules::create_rule(&store, &slug, c.clone())
        .await
        .map_err(err)?;
    let entry = openguild_core::ops::rules::get_rule_entry(&store, &slug).map_err(err)?;
    Ok(RuleResponse {
        slug,
        content: Some(c),
        tags: vec![],
        created_at: entry
            .as_ref()
            .map(|e| e.created_at.clone())
            .unwrap_or_default(),
        updated_at: entry.map(|e| e.updated_at).unwrap_or_default(),
    })
}

#[tauri::command]
pub async fn delete_rule(store: State<'_, Store>, slug: String) -> Result<(), String> {
    openguild_core::ops::rules::delete_rule(&store, &slug)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn rename_rule(
    store: State<'_, Store>,
    slug: String,
    new_slug: String,
) -> Result<RuleResponse, String> {
    openguild_core::ops::rules::rename_rule(&store, &slug, &new_slug)
        .await
        .map_err(err)?;
    let entry = openguild_core::ops::rules::get_rule_entry(&store, &new_slug).map_err(err)?;
    Ok(match entry {
        Some(e) => RuleResponse {
            slug: e.slug,
            content: Some(e.content),
            tags: e.tags,
            created_at: e.created_at,
            updated_at: e.updated_at,
        },
        None => RuleResponse {
            slug: new_slug,
            content: None,
            tags: vec![],
            created_at: String::new(),
            updated_at: String::new(),
        },
    })
}

/// DEV-243: 규칙 태그 전체 교체.
#[tauri::command]
pub async fn set_rule_tags(
    store: State<'_, Store>,
    slug: String,
    tags: Vec<String>,
) -> Result<RuleResponse, String> {
    let entry = openguild_core::ops::rules::set_rule_tags(&store, &slug, tags)
        .await
        .map_err(err)?;
    Ok(RuleResponse {
        slug: entry.slug,
        content: Some(entry.content),
        tags: entry.tags,
        created_at: entry.created_at,
        updated_at: entry.updated_at,
    })
}

/// BUG-287: 규칙 태그 붙이기·떼기.
#[tauri::command]
pub async fn edit_rule_tags(
    store: State<'_, Store>,
    slug: String,
    edit: openguild_core::ops::TagEdit,
) -> Result<RuleResponse, String> {
    let entry = openguild_core::ops::rules::edit_rule_tags(&store, &slug, edit)
        .await
        .map_err(err)?;
    Ok(RuleResponse {
        slug: entry.slug,
        content: Some(entry.content),
        tags: entry.tags,
        created_at: entry.created_at,
        updated_at: entry.updated_at,
    })
}

// ─────────────────────── DEV-217: 도서관 (Library) ───────────────────────
// server routes/library.rs 의 BookResponse 와 동일 형태 — transport.ts 가
// HTTP/invoke 를 투명하게 스위칭할 수 있게 (DEV-193 파리티 원칙).

#[derive(serde::Serialize)]
pub struct BookResponse {
    pub book_id: String,
    pub number: i64,
    pub title: String,
    pub body: String,
    /// DEV-239: 소속 폴더 경로 ("" = 최상위).
    pub path: String,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    /// DEV-237: 첨부 목록 — get_book 에서만 채움(list_books 는 빈 배열).
    pub attachments: Vec<openguild_core::models::QuestAttachment>,
    /// DEV-243: 자유 태그.
    #[serde(default)]
    pub tags: Vec<String>,
}

impl From<openguild_core::ops::library::LibraryDocRow> for BookResponse {
    fn from(r: openguild_core::ops::library::LibraryDocRow) -> Self {
        Self {
            book_id: r.book_id(),
            number: r.number,
            title: r.title,
            body: r.body,
            path: r.path,
            created_at: r.created_at,
            updated_at: r.updated_at,
            deleted_at: r.deleted_at,
            attachments: Vec::new(),
            tags: r.tags,
        }
    }
}

#[derive(serde::Serialize)]
pub struct FolderResponse {
    pub path: String,
    pub created_at: String,
    pub updated_at: String,
}

impl From<openguild_core::ops::library::LibraryFolderRow> for FolderResponse {
    fn from(r: openguild_core::ops::library::LibraryFolderRow) -> Self {
        Self {
            path: r.path,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

#[tauri::command]
pub async fn list_books(
    store: State<'_, Store>,
    // DEV-451: 쿼리 문법(도서관 키) — 서버 `?q=` 와 같다.
    q: Option<String>,
) -> Result<Vec<BookResponse>, String> {
    let rows = openguild_core::ops::library::list_books_query(&store, None, &[], q.as_deref())
        .await
        .map_err(err)?;
    Ok(rows.into_iter().map(BookResponse::from).collect())
}

/// DEV-290: 도서관 문서 변경 이력(최신→과거).
#[tauri::command]
pub fn library_history(
    store: State<'_, Store>,
    book_id: String,
) -> Result<Vec<openguild_core::repo::history::HistoryEntry>, String> {
    openguild_core::ops::library::history(&store, &book_id).map_err(err)
}

#[tauri::command]
pub async fn get_book(store: State<'_, Store>, book_id: String) -> Result<BookResponse, String> {
    let mut resp: BookResponse = openguild_core::ops::library::get_book(&store, &book_id)
        .await
        .map_err(err)?
        .map(BookResponse::from)
        .ok_or_else(|| format!("도서관 문서 '{book_id}' 없음"))?;
    resp.attachments = openguild_core::ops::attachments::list_book_attachments(&store, &book_id);
    Ok(resp)
}

#[tauri::command]
pub async fn create_book(
    store: State<'_, Store>,
    title: String,
    body: Option<String>,
    path: Option<String>,
) -> Result<BookResponse, String> {
    let row = openguild_core::ops::library::create_book(
        &store,
        &title,
        body.as_deref().unwrap_or(""),
        path.as_deref().unwrap_or(""),
    )
    .await
    .map_err(err)?;
    Ok(row.into())
}

#[tauri::command]
pub async fn update_book(
    store: State<'_, Store>,
    book_id: String,
    title: Option<String>,
    body: Option<String>,
    path: Option<String>,
    base_body: Option<String>,
) -> Result<BookResponse, String> {
    // DEV-435: 편집을 시작할 때 본 본문 — 그사이 바뀐 것과 합치거나 같은 줄이면 충돌.
    let row = openguild_core::ops::library::update_book_with(
        &store,
        &book_id,
        title.as_deref(),
        body.as_deref(),
        path.as_deref(),
        openguild_core::ops::EditBase {
            text: base_body,
            version: None,
        },
    )
    .await
    .map_err(edit_err)?;
    // BUG-124(admin 보고): server/routes/library.rs 의 update_book 과 동일한
    // 원인 — attachments 를 빈 배열로 둬서(get_book 만 채우는 게 원칙이었는데
    // update 도 그렇게 취급) 저장할 때마다 클라이언트가 book 객체 전체를
    // 이 응답으로 교체하며 기존 첨부파일 목록이 화면에서 사라졌다.
    let mut resp: BookResponse = row.into();
    resp.attachments = openguild_core::ops::attachments::list_book_attachments(&store, &book_id);
    Ok(resp)
}

#[tauri::command]
pub async fn delete_book(store: State<'_, Store>, book_id: String) -> Result<(), String> {
    openguild_core::ops::library::delete_book(&store, &book_id)
        .await
        .map_err(err)
}

/// DEV-243: 도서관 문서 태그 전체 교체.
#[tauri::command]
pub async fn set_book_tags(
    store: State<'_, Store>,
    book_id: String,
    tags: Vec<String>,
) -> Result<BookResponse, String> {
    let row = openguild_core::ops::library::set_book_tags(&store, &book_id, tags)
        .await
        .map_err(err)?;
    let mut resp: BookResponse = row.into();
    resp.attachments = openguild_core::ops::attachments::list_book_attachments(&store, &book_id);
    Ok(resp)
}

/// BUG-287: 도서관 문서 태그 붙이기·떼기.
#[tauri::command]
pub async fn edit_book_tags(
    store: State<'_, Store>,
    book_id: String,
    edit: openguild_core::ops::TagEdit,
) -> Result<BookResponse, String> {
    let row = openguild_core::ops::library::edit_book_tags(&store, &book_id, edit)
        .await
        .map_err(err)?;
    let mut resp: BookResponse = row.into();
    resp.attachments = openguild_core::ops::attachments::list_book_attachments(&store, &book_id);
    Ok(resp)
}

// ─────────────────────── DEV-239: 도서관 폴더 ───────────────────────

#[tauri::command]
pub async fn list_library_folders(store: State<'_, Store>) -> Result<Vec<FolderResponse>, String> {
    let rows = openguild_core::ops::library::list_folders(&store)
        .await
        .map_err(err)?;
    Ok(rows.into_iter().map(FolderResponse::from).collect())
}

#[tauri::command]
pub async fn create_library_folder(
    store: State<'_, Store>,
    path: String,
) -> Result<FolderResponse, String> {
    openguild_core::ops::library::create_folder(&store, &path)
        .await
        .map(FolderResponse::from)
        .map_err(err)
}

/// DEV-397: 폴더 옮기기·이름 바꾸기 — `to` 는 새 전체 경로.
#[tauri::command]
pub async fn move_library_folder(
    store: State<'_, Store>,
    from: String,
    to: String,
) -> Result<Vec<FolderResponse>, String> {
    openguild_core::ops::library::move_folder(&store, &from, &to)
        .await
        .map(|rows| rows.into_iter().map(FolderResponse::from).collect())
        .map_err(err)
}

#[tauri::command]
pub async fn delete_library_folder(store: State<'_, Store>, path: String) -> Result<(), String> {
    // BUG-300: 이미 없던 폴더도 성공이다 — 화면에서 사라지는 결과는 같다.
    openguild_core::ops::library::delete_folder(&store, &path)
        .await
        .map(|_| ())
        .map_err(err)
}

// ─────────────────────── DEV-167: 작업 기록 (Worklog) ───────────────────────
// server routes/worklog.rs 와 1:1 (transport.ts 스위칭용).

#[tauri::command]
pub async fn worklog_activities(
    store: State<'_, Store>,
    from: String,
    to: String,
) -> Result<openguild_core::ops::worklog::WorklogReport, String> {
    openguild_core::ops::worklog::activities(&store, &from, &to)
        .await
        .map_err(err)
}

#[derive(serde::Serialize)]
pub struct DailyCount {
    pub date: String,
    pub count: i64,
}

#[tauri::command]
pub async fn worklog_summary(
    store: State<'_, Store>,
    from: String,
    to: String,
) -> Result<Vec<DailyCount>, String> {
    let rows = openguild_core::ops::worklog::daily_summary(&store, &from, &to)
        .await
        .map_err(err)?;
    Ok(rows
        .into_iter()
        .map(|(date, count)| DailyCount { date, count })
        .collect())
}

#[derive(serde::Serialize)]
pub struct WorklogNoteResponse {
    pub date: String,
    pub content: Option<String>,
}

#[tauri::command]
pub fn worklog_note_get(
    store: State<'_, Store>,
    date: String,
) -> Result<WorklogNoteResponse, String> {
    let content = openguild_core::ops::worklog::get_note(&store, &date).map_err(err)?;
    Ok(WorklogNoteResponse { date, content })
}

#[tauri::command]
pub async fn worklog_note_set(
    store: State<'_, Store>,
    date: String,
    content: String,
) -> Result<WorklogNoteResponse, String> {
    openguild_core::ops::worklog::set_note(&store, &date, content)
        .await
        .map_err(err)?;
    let content = openguild_core::ops::worklog::get_note(&store, &date).map_err(err)?;
    Ok(WorklogNoteResponse { date, content })
}

#[tauri::command]
pub fn worklog_notes(
    store: State<'_, Store>,
    from: String,
    to: String,
) -> Result<Vec<WorklogNoteResponse>, String> {
    let notes = openguild_core::ops::worklog::list_notes(&store, &from, &to).map_err(err)?;
    Ok(notes
        .into_iter()
        .map(|(date, content)| WorklogNoteResponse {
            date,
            content: Some(content),
        })
        .collect())
}

// ─────────────────────── DEV-478: 알림함 ───────────────────────
// 서버의 `/api/notices` 와 짝 — 저장은 core(`notices`).

#[tauri::command]
pub async fn get_notices(
    store: State<'_, Store>,
) -> Result<openguild_core::notices::Inbox, String> {
    openguild_core::notices::inbox(&store.paths).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn mark_notices_seen(store: State<'_, Store>, at: String) -> Result<(), String> {
    openguild_core::notices::mark_seen(&store.paths, &at).map_err(|e| format!("{e:#}"))
}

/// DEV-495: 지금 길드의 파일 변화를 `guild-changed` 앱 이벤트로 보내기 시작한다(모든 창이 받는다).
/// 창이 뜰 때마다 부른다 — 같은 길드면 이미 도는 것을 그대로 두고, 길드가 바뀌었으면 갈아 끼운다.
#[tauri::command]
pub fn watch_guild_changes(app: tauri::AppHandle, store: State<'_, Store>) {
    use std::sync::Mutex;
    use tauri::Emitter;
    static RUNNING: Mutex<Option<(std::path::PathBuf, tauri::async_runtime::JoinHandle<()>)>> =
        Mutex::new(None);
    let root = store.paths.guild_root.clone();
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if running.as_ref().is_some_and(|(r, _)| *r == root) {
        return;
    }
    if let Some((_, old)) = running.take() {
        old.abort();
    }
    let w = openguild_core::watch::shared(&root);
    let mut rx = w.subscribe();
    let task = tauri::async_runtime::spawn(async move {
        // 감시는 이 일이 쥐고 있다 — 길드가 바뀌어 멈추면 같이 놓는다.
        let _w = w;
        loop {
            match rx.recv().await {
                Ok(c) => {
                    let _ = app.emit("guild-changed", &c);
                }
                // 밀려서 놓쳤다 — 화면이 전부 다시 읽게 한다.
                Err(openguild_core::watch::RecvError::Lagged(_)) => {
                    let _ = app.emit("guild-changed", serde_json::json!({ "what": "resync" }));
                }
                Err(openguild_core::watch::RecvError::Closed) => break,
            }
        }
    });
    *running = Some((root, task));
}

/// 화면이 플러그인 알림을 듣기 시작했다 — 그 전에 난 것을 받아 간다(시동 직후의 `every` 줄 등).
#[tauri::command]
pub fn plugin_notices_ready() -> Vec<serde_json::Value> {
    crate::take_early_notices()
}

/// DEV-479: 플러그인 확인 창 — 서버의 `GET /api/plugin-asks` 와 짝. 바뀔 때까지(최대 25초) 기다린다.
#[tauri::command]
pub async fn wait_plugin_asks(
    known: Vec<u64>,
) -> Result<Vec<openguild_core::plugins::asks::Question>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        openguild_core::plugins::asks::wait_for(crate::LOCAL_ASK_CLIENT, &known)
    })
    .await
    .map_err(|e| e.to_string())
}

/// DEV-489: 화면이 길드에 들어갔다 — 서버의 `POST /api/events/entered` 와 짝. `scope: gui` 플러그인이 받는다.
/// 기다리지 않는다(들어가는 화면을 붙들지 않게) — 받은 줄의 알림은 평소처럼 알림 카드로 뜬다.
#[tauri::command]
pub async fn fire_guild_entered(store: State<'_, Store>, via: String) -> Result<(), String> {
    let store = store.inner().clone();
    let origin = openguild_core::events::origin::current();
    tauri::async_runtime::spawn_blocking(move || {
        openguild_core::events::fire::fire_entered(&store, &via, origin);
    })
    .await
    .map_err(|e| e.to_string())
}

/// DEV-479: 서버의 `POST /api/plugin-asks/{id}` 와 짝. 이미 끝난 질문이면 오류.
#[tauri::command]
pub async fn answer_plugin_ask(id: u64, yes: bool) -> Result<(), String> {
    if openguild_core::plugins::asks::answer(crate::LOCAL_ASK_CLIENT, id, yes) {
        Ok(())
    } else {
        Err(format!(
            "질문 {id} 이 없습니다 — 이미 답했거나 시간이 지났습니다"
        ))
    }
}

#[tauri::command]
pub async fn clear_notices(store: State<'_, Store>) -> Result<usize, String> {
    openguild_core::notices::clear(&store.paths).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn dismiss_notice(
    store: State<'_, Store>,
    at: String,
    text: String,
) -> Result<usize, String> {
    openguild_core::notices::dismiss(&store.paths, &at, &text).map_err(|e| format!("{e:#}"))
}

// ─────────────────────── DEV-443: 개인 형광펜 ───────────────────────
// 서버의 `/api/highlights` 와 짝 — 따지는 일과 저장은 core(`ops::highlights`).

#[tauri::command]
pub async fn list_highlights(
    store: State<'_, Store>,
    target: String,
) -> Result<Vec<openguild_core::repo::highlights::Highlight>, String> {
    openguild_core::ops::highlights::list_highlights(&store, &target)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn add_highlight(
    store: State<'_, Store>,
    target: String,
    body: openguild_core::ops::highlights::NewHighlight,
) -> Result<openguild_core::repo::highlights::Highlight, String> {
    openguild_core::ops::highlights::add_highlight(&store, &target, body)
        .await
        .map_err(err)
}

/// BUG-412 · DEV-499: 서버의 `POST /api/highlights/edit` 와 짝.
#[tauri::command]
pub async fn edit_highlights(
    store: State<'_, Store>,
    target: String,
    body: openguild_core::ops::highlights::EditHighlights,
) -> Result<Vec<openguild_core::repo::highlights::Highlight>, String> {
    openguild_core::ops::highlights::edit_highlights(&store, &target, body)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn remove_highlight(
    store: State<'_, Store>,
    target: String,
    id: String,
) -> Result<serde_json::Value, String> {
    let removed = openguild_core::ops::highlights::remove_highlight(&store, &target, &id)
        .await
        .map_err(err)?;
    Ok(serde_json::json!({ "removed": removed }))
}

// ─────────────────────── DEV-012 / DEV-094: 댓글 / 메모 ───────────────────────

// 메모는 단일 텍스트 그대로 (DEV-012).
#[tauri::command]
pub fn get_memo(store: State<'_, Store>, slug: String) -> Result<ContentResponse, String> {
    let content = openguild_core::ops::comments::get_memo(&store, &slug).map_err(err)?;
    Ok(ContentResponse { content })
}

#[tauri::command]
pub async fn set_memo(
    store: State<'_, Store>,
    slug: String,
    content: String,
) -> Result<ContentResponse, String> {
    openguild_core::ops::comments::set_memo(&store, &slug, content.clone())
        .await
        .map_err(err)?;
    Ok(ContentResponse {
        content: Some(content),
    })
}

// DEV-094: 댓글은 entry 단위. 응답은 항상 `{ entries: [...] }` 또는 단일 entry.
use openguild_core::repo::comments::CommentEntry;

#[derive(serde::Serialize)]
pub struct CommentsListResponse {
    pub entries: Vec<CommentEntry>,
}

#[tauri::command]
pub fn list_comments(
    store: State<'_, Store>,
    slug: String,
) -> Result<CommentsListResponse, String> {
    let entries =
        openguild_core::ops::comments::list_comment_entries(&store, &slug).map_err(err)?;
    Ok(CommentsListResponse { entries })
}

#[tauri::command]
pub async fn add_comment(
    store: State<'_, Store>,
    slug: String,
    author: Option<String>,
    body: String,
    parent_id: Option<u64>,
) -> Result<CommentEntry, String> {
    openguild_core::ops::comments::add_comment_entry(
        &store,
        &slug,
        author.unwrap_or_default(),
        body,
        parent_id,
        // DEV-366: GUI 는 생성 후 토론 토글을 따로 부르는 흐름 그대로 — 여기서는
        // 항상 평댓글로 만든다. (로컬 IPC 라 원격 같은 부분 실패 위험은 없다.)
        false,
    )
    .await
    .map_err(app_err)
}

#[tauri::command]
pub async fn update_comment(
    store: State<'_, Store>,
    slug: String,
    id: u64,
    body: String,
    base_body: Option<String>,
) -> Result<CommentEntry, String> {
    openguild_core::ops::comments::update_comment_entry_with(&store, &slug, id, body, base_body)
        .await
        .map_err(edit_err)
}

/// DEV-497: `replies` = 그 밑의 답글까지 모두 지운다.
#[tauri::command]
pub async fn delete_comment(
    store: State<'_, Store>,
    slug: String,
    id: u64,
    replies: Option<bool>,
) -> Result<(), String> {
    if replies.unwrap_or(false) {
        openguild_core::ops::comments::delete_comment_thread(&store, &slug, id)
            .await
            .map(|_| ())
            .map_err(err)
    } else {
        openguild_core::ops::comments::delete_comment_entry(&store, &slug, id)
            .await
            .map_err(err)
    }
}

/// DEV-108: 이모지 반응 토글.
#[tauri::command]
pub async fn toggle_comment_reaction(
    store: State<'_, Store>,
    slug: String,
    id: u64,
    emoji: String,
    author: String,
) -> Result<CommentEntry, String> {
    openguild_core::ops::comments::toggle_comment_reaction(&store, &slug, id, &emoji, &author)
        .await
        .map_err(err)
}

/// DEV-142: 토론(discussion) 플래그 토글. discussion 댓글이 미해결이면 quest
/// 완료 전환이 차단된다.
#[tauri::command]
pub async fn toggle_comment_discussion(
    store: State<'_, Store>,
    slug: String,
    id: u64,
) -> Result<CommentEntry, String> {
    openguild_core::ops::comments::toggle_comment_discussion(&store, &slug, id)
        .await
        .map_err(err)
}

/// DEV-142: discussion 댓글의 resolved 토글.
#[tauri::command]
pub async fn toggle_comment_resolved(
    store: State<'_, Store>,
    slug: String,
    id: u64,
) -> Result<CommentEntry, String> {
    openguild_core::ops::comments::toggle_comment_resolved(&store, &slug, id)
        .await
        .map_err(err)
}

/// DEV-234: 상단 고정(pin) 토글 — quest 전용 게이트 없음.
#[tauri::command]
pub async fn toggle_comment_pinned(
    store: State<'_, Store>,
    slug: String,
    id: u64,
) -> Result<CommentEntry, String> {
    openguild_core::ops::comments::toggle_comment_pinned(&store, &slug, id)
        .await
        .map_err(err)
}

// ─── DEV-100: Campaign 댓글 / 메모 — quest 패턴 미러 ───

#[tauri::command]
pub fn list_campaign_comments(
    store: State<'_, Store>,
    slug: String,
) -> Result<CommentsListResponse, String> {
    let entries =
        openguild_core::ops::campaign_comments::list_entries(&store, &slug).map_err(err)?;
    Ok(CommentsListResponse { entries })
}

#[tauri::command]
pub async fn add_campaign_comment(
    store: State<'_, Store>,
    slug: String,
    author: Option<String>,
    body: String,
    parent_id: Option<u64>,
) -> Result<CommentEntry, String> {
    openguild_core::ops::campaign_comments::add_entry(
        &store,
        &slug,
        author.unwrap_or_default(),
        body,
        parent_id,
    )
    .await
    .map_err(app_err)
}

#[tauri::command]
pub async fn update_campaign_comment(
    store: State<'_, Store>,
    slug: String,
    id: u64,
    body: String,
    base_body: Option<String>,
) -> Result<CommentEntry, String> {
    openguild_core::ops::campaign_comments::update_entry_with(&store, &slug, id, body, base_body)
        .await
        .map_err(edit_err)
}

#[tauri::command]
pub async fn delete_campaign_comment(
    store: State<'_, Store>,
    slug: String,
    id: u64,
    replies: Option<bool>,
) -> Result<(), String> {
    if replies.unwrap_or(false) {
        openguild_core::ops::campaign_comments::delete_thread(&store, &slug, id)
            .await
            .map(|_| ())
            .map_err(err)
    } else {
        openguild_core::ops::campaign_comments::delete_entry(&store, &slug, id)
            .await
            .map_err(err)
    }
}

#[tauri::command]
pub async fn toggle_campaign_comment_reaction(
    store: State<'_, Store>,
    slug: String,
    id: u64,
    emoji: String,
    author: String,
) -> Result<CommentEntry, String> {
    openguild_core::ops::campaign_comments::toggle_reaction(&store, &slug, id, &emoji, &author)
        .await
        .map_err(err)
}

/// DEV-234: 캠페인 댓글 상단 고정(pin) 토글.
#[tauri::command]
pub async fn toggle_campaign_comment_pinned(
    store: State<'_, Store>,
    slug: String,
    id: u64,
) -> Result<CommentEntry, String> {
    openguild_core::ops::campaign_comments::toggle_pinned(&store, &slug, id)
        .await
        .map_err(err)
}

#[tauri::command]
pub fn get_campaign_memo(store: State<'_, Store>, slug: String) -> Result<ContentResponse, String> {
    let content = openguild_core::ops::campaign_comments::get_memo(&store, &slug).map_err(err)?;
    Ok(ContentResponse { content })
}

// ─── DEV-060: 퀘스트 템플릿 ───

/// 템플릿 DTO — repo::TemplateFile 은 Serialize 미구현이라 평탄화해서 반환.
#[derive(serde::Serialize)]
pub struct TemplateDto {
    pub name: String,
    pub title: Option<String>,
    /// type prefix (예 "BUG").
    pub r#type: Option<String>,
    pub urgency: Option<i64>,
    pub tags: Vec<String>,
    pub body: String,
}

#[tauri::command]
pub fn list_templates(store: State<'_, Store>) -> Result<Vec<TemplateDto>, String> {
    let templates =
        openguild_core::repo::list_templates(&store.paths).map_err(|e| format!("{e:#}"))?;
    Ok(templates
        .into_iter()
        .map(|t| TemplateDto {
            name: t.name,
            title: t.frontmatter.title,
            r#type: t.frontmatter.type_prefix,
            urgency: t.frontmatter.urgency,
            tags: t.frontmatter.tags,
            body: t.body,
        })
        .collect())
}

/// DEV-158: 현재 입력을 템플릿으로 저장 — `.guild/templates/{name}.md`.
/// `force=false` 인데 같은 이름이 있으면 에러 (프론트에서 덮어쓰기 확인 후 재호출).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn save_template(
    store: State<'_, Store>,
    name: String,
    title: Option<String>,
    r#type: Option<String>,
    urgency: Option<i64>,
    tags: Vec<String>,
    body: String,
    force: bool,
) -> Result<String, String> {
    let tpl = openguild_core::repo::TemplateFile {
        name,
        frontmatter: openguild_core::repo::TemplateFrontmatter {
            title,
            type_prefix: r#type,
            urgency,
            tags,
        },
        body,
    };
    let path = openguild_core::repo::save_template(&store.paths, &tpl, force)
        .map_err(|e| format!("{e:#}"))?;
    Ok(path.display().to_string())
}

// ─── DEV-087: 캠페인 배너 이미지 ───

/// source 파일을 `.guild/assets/` 로 복사 + frontmatter / DB 갱신.
/// 갱신된 campaign row 반환 (image_path 포함).
#[tauri::command]
pub async fn set_campaign_banner(
    store: State<'_, Store>,
    slug: String,
    source_path: String,
) -> Result<openguild_core::models::CampaignRow, String> {
    openguild_core::ops::campaigns::set_banner_image(
        &store,
        &slug,
        std::path::Path::new(&source_path),
    )
    .await
    .map_err(err)
}

/// DEV-069: 본문 첨부 저장 — 클립보드 paste / 드래그&드랍 파일을 base64 로
/// 받아 `.guild/attachments/` 에 write + blob 백업. 반환: 본문 참조용
/// 상대 경로 (`attachments/...`).
#[tauri::command]
pub async fn save_attachment(
    store: State<'_, Store>,
    data_base64: String,
    ext: String,
    // DEV-324: 원본 파일명(있으면) — 저장 파일명에 남긴다.
    name: Option<String>,
) -> Result<String, String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64.as_bytes())
        .map_err(|e| format!("base64 decode 실패: {e}"))?;
    openguild_core::ops::attachments::save_attachment(&store, &bytes, &ext, name.as_deref())
        .await
        .map_err(err)
}

/// BUG-168: 로컬 파일 **경로**로 첨부 저장 — bytes 를 IPC 로 보내지 않는다.
///
/// `save_attachment` 는 파일을 base64 문자열로 감싸 IPC 로 넘기므로, 대용량에서
/// 파일 크기의 5~6배 메모리가 JS/Rust 양쪽에 동시에 잡히고 실패한다(BUG-168).
/// 파일 선택 다이얼로그 경로는 이미 실제 경로를 알고 있으므로, 경로만 넘기고
/// 읽기·복사는 여기서 한다 — IPC payload 가 파일 크기와 무관하게 상수다.
///
/// 반환: 본문 참조용 `.guild` 상대 경로 (`attachments/...`) — `save_attachment`
/// 와 동일해 호출부가 두 경로를 같은 방식으로 다룰 수 있다.
/// DEV-321: 업로드 진행 이벤트 payload. `upload_id` 는 프론트가 만든 값 —
/// 여러 파일을 연달아 올릴 때 어느 업로드의 진행인지 구분한다.
#[derive(Clone, Serialize)]
pub struct AttachmentProgress {
    pub upload_id: String,
    pub copied: u64,
    pub total: u64,
}

/// DEV-323: 진행 중인 업로드의 취소 플래그 — `upload_id` → 취소 요청 여부.
///
/// 복사 루프가 4MiB 청크마다 이 값을 보고 중단한다. 취소된 항목은 core 가
/// 조각 파일을 지우고 `AppError::Cancelled` 를 돌려준다.
static UPLOAD_CANCELS: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>,
    >,
> = std::sync::LazyLock::new(Default::default);

/// DEV-323: 업로드 취소 요청. 아직 시작 안 했거나 이미 끝난 id 는 조용히 무시된다
/// (사용자가 끝나는 순간에 눌러도 에러가 뜨지 않게).
#[tauri::command]
pub fn cancel_attachment_upload(upload_id: String) {
    if let Some(flag) = UPLOAD_CANCELS
        .lock()
        .ok()
        .and_then(|m| m.get(&upload_id).cloned())
    {
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// DEV-321 진행 이벤트 이름. 프론트의 `listen()` 과 문자열이 일치해야 한다.
pub const ATTACHMENT_PROGRESS_EVENT: &str = "attachment://progress";

#[tauri::command]
pub async fn save_attachment_from_path(
    app: tauri::AppHandle,
    store: State<'_, Store>,
    path: String,
    upload_id: Option<String>,
) -> Result<String, String> {
    let src = std::path::PathBuf::from(&path);
    if !src.is_file() {
        return Err(format!("파일 없음: {path}"));
    }
    // 확장자는 원본 파일명에서 — core 의 sanitize_ext 가 정규화한다.
    let ext = src
        .extension()
        .map(|e| e.to_string_lossy().to_string())
        .unwrap_or_default();
    // BUG-188: 파일을 통째로 읽지 않는다 — 1.5GB 파일이면 그만큼 메모리를 잡았다.
    // core 가 버퍼 단위로 옮기므로 사용량이 파일 크기와 무관하다.
    //
    // DEV-321: 복사하며 진행을 이벤트로 흘린다. 청크마다 그대로 보내면 초당
    // 수백 건이 되므로 **100ms 또는 1% 단위**로만 내보낸다(마지막 값은 항상).
    let Some(upload_id) = upload_id else {
        return openguild_core::ops::attachments::save_attachment_from_file(&store, &src, &ext)
            .await
            .map_err(err);
    };
    use tauri::Emitter;
    let mut last_emit = std::time::Instant::now();
    let mut last_pct = -1i64;
    let emit = |copied: u64, total: u64| {
        let _ = app.emit(
            ATTACHMENT_PROGRESS_EVENT,
            AttachmentProgress {
                upload_id: upload_id.clone(),
                copied,
                total,
            },
        );
    };
    // DEV-323: 이 업로드의 취소 플래그를 등록하고, 끝나면 반드시 걷는다.
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Ok(mut m) = UPLOAD_CANCELS.lock() {
        m.insert(upload_id.clone(), cancel.clone());
    }
    let result = openguild_core::ops::attachments::save_attachment_from_file_cancellable(
        &store,
        &src,
        &ext,
        |copied, total| {
            // total=0(빈 파일)은 core 가 미리 걸러내지만, 여기서 나눗셈이
            // 터지면 업로드 전체가 죽으므로 방어적으로 100%로 본다.
            let pct = (copied * 100).checked_div(total).unwrap_or(100) as i64;
            let done = copied >= total;
            if done || pct != last_pct || last_emit.elapsed().as_millis() >= 100 {
                last_pct = pct;
                last_emit = std::time::Instant::now();
                emit(copied, total);
            }
        },
        || cancel.load(std::sync::atomic::Ordering::Relaxed),
    )
    .await;
    if let Ok(mut m) = UPLOAD_CANCELS.lock() {
        m.remove(&upload_id);
    }
    result.map_err(err)
}

/// DEV-171/BUG-081: `.guild` 상대 경로를 절대 경로로 해석 (traversal 가드 + 존재 확인).
///
/// REQ-002: 가드가 `rel.contains("..")` 뿐이었다. `Path::join` 은 인자가
/// 절대경로면 base 를 버리므로 `/etc/passwd` 가 `..` 없이 `.guild/` 밖을
/// 가리켰고, 그 값이 `open_guild_file`(OS 기본앱으로 열기) / `copy_guild_file`
/// 로 그대로 흘렀다. 첨부 사이드카는 git 공유 대상이라 악의적 커밋으로 심을 수
/// 있어 실제 도달 가능한 경로였다. 이제 server 서빙과 **같은** allowlist 검증기
/// (`ops::attachments::validate_guild_rel`)를 쓴다.
fn resolve_guild_rel(store: &Store, rel: &str) -> Result<std::path::PathBuf, String> {
    let rel = openguild_core::ops::attachments::validate_guild_rel(rel).map_err(err)?;
    let path = store.paths.dot_guild().join(&rel);
    if !path.exists() {
        return Err(format!("파일 없음: {rel}"));
    }
    Ok(path)
}

/// REQ-008: 이 문서를 참조하는 문서 (cross-link backlink). HTTP
/// `GET /api/backlinks/{kind}/{id}` 와 파리티.
#[tauri::command]
pub async fn list_backlinks(
    store: State<'_, Store>,
    kind: String,
    id: String,
) -> Result<Vec<openguild_core::ops::backlinks::Backlink>, String> {
    if !matches!(kind.as_str(), "quest" | "campaign" | "rule" | "book") {
        return Err(format!("알 수 없는 문서 종류: '{kind}'"));
    }
    openguild_core::ops::backlinks::list_backlinks(&store.index_pool, &kind, &id)
        .await
        .map_err(err)
}

/// BUG-081: 첨부 파일을 OS 기본 앱으로 열기 (로컬 미리보기/열기).
#[tauri::command]
pub fn open_guild_file(
    app: tauri::AppHandle,
    store: State<'_, Store>,
    rel: String,
) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let path = resolve_guild_rel(&store, &rel)?;
    app.opener()
        .open_path(path.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| format!("열기 실패: {e}"))
}

/// BUG-081: 첨부 파일을 dest 로 복사 (개별/전체 다운로드 = 다른 위치로 저장).
#[tauri::command]
pub fn copy_guild_file(store: State<'_, Store>, rel: String, dest: String) -> Result<(), String> {
    let src = resolve_guild_rel(&store, &rel)?;
    std::fs::copy(&src, &dest).map_err(|e| format!("복사 실패: {e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn clear_campaign_banner(
    store: State<'_, Store>,
    slug: String,
) -> Result<openguild_core::models::CampaignRow, String> {
    openguild_core::ops::campaigns::clear_banner_image(&store, &slug)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn set_campaign_memo(
    store: State<'_, Store>,
    slug: String,
    content: String,
) -> Result<ContentResponse, String> {
    openguild_core::ops::campaign_comments::set_memo(&store, &slug, content.clone())
        .await
        .map_err(err)?;
    Ok(ContentResponse {
        content: Some(content),
    })
}

/// DEV-265 (Windows): 최대화 버튼의 클라이언트 좌표(물리 픽셀)를 등록 —
/// `WM_NCHITTEST` 가 그 영역을 HTMAXBUTTON 으로 인식해 진짜 OS Snap
/// Layout 호버가 뜨도록 한다. Linux/macOS 는 no-op 스텁(command 이름은
/// 모든 플랫폼에 존재해야 invoke_handler! 가 동일하게 컴파일된다).
#[cfg(target_os = "windows")]
#[tauri::command]
pub fn set_maximize_hit_rect(
    window: tauri::Window,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<(), String> {
    let hwnd = window.hwnd().map_err(err)?;
    crate::titlebar_win::set_maximize_hit_rect(hwnd.0 as isize, x, y, width, height);
    Ok(())
}

#[cfg(not(target_os = "windows"))]
#[tauri::command]
pub fn set_maximize_hit_rect(
    _window: tauri::Window,
    _x: i32,
    _y: i32,
    _width: i32,
    _height: i32,
) -> Result<(), String> {
    Ok(())
}

/// DEV-265 (Linux): 실제 GTK 아이콘 테마/버튼 순서/간격 조회. 다른
/// 플랫폼에선 모든 필드가 None/기본값인 스텁을 반환(프론트는 리눅스일
/// 때만 이 command 를 호출하므로 실질적으로 안 쓰이지만, invoke_handler!
/// 목록은 플랫폼 무관하게 동일해야 함).
#[tauri::command]
pub fn get_native_titlebar_style(
    app: tauri::AppHandle,
) -> Result<crate::titlebar_linux::NativeTitlebarStyle, String> {
    crate::titlebar_linux::get_native_titlebar_style_blocking(&app)
}

// ── REQ-028: 도서관 문서를 파일 시스템으로 ───────────────────

/// 고른 것을 `dest` 아래에 폴더 구조 그대로 펼친다.
///
/// 도서관의 폴더는 진짜 디렉터리가 아니라 문서가 적어 둔 값이라, 밖으로 가져가려면 그 구조를
/// **그때 만들어야** 한다([[REQ-028]]).
#[tauri::command]
pub async fn library_export(
    store: State<'_, Store>,
    dest: String,
    folder: Option<String>,
    id: Option<String>,
    // BUG-314: 고른 것들 — 복사와 같은 열쇠(`folder:<경로>` 또는 문서 번호).
    picks: Option<Vec<String>>,
) -> Result<Vec<openguild_core::ops::library_export::Exported>, String> {
    use openguild_core::ops::library_export::{Pick, export};
    let dest = std::path::Path::new(&dest);
    if let Some(keys) = picks.as_ref().filter(|k| !k.is_empty()) {
        let mut out = Vec::new();
        for key in keys {
            let pick = match key.strip_prefix("folder:") {
                Some(f) => Pick::Folder(f.to_string()),
                None => Pick::Doc(key.clone()),
            };
            out.extend(export(&store, &pick, dest).await.map_err(err)?);
        }
        return Ok(out);
    }
    let pick = match (id, folder) {
        (Some(i), _) => Pick::Doc(i),
        (None, Some(f)) => Pick::Folder(f),
        (None, None) => Pick::Folder(String::new()),
    };
    export(&store, &pick, dest).await.map_err(err)
}

/// 고른 것을 **클립보드에 파일로** 올린다 — 탐색기에서 바로 붙여넣게.
///
/// 클립보드에 올릴 수 있는 것은 **파일**이지 도서관 문서가 아니다. 그래서 먼저 임시 폴더에
/// 구조를 펼친 뒤 그 경로를 올린다. 임시 폴더는 앱의 데이터 폴더 아래에 남는다 — 붙여넣기는
/// 사용자가 나중에 할 수도 있어서, 복사 직후 지우면 빈 것이 붙는다.
#[tauri::command]
pub async fn library_copy_to_clipboard(
    store: State<'_, Store>,
    folder: Option<String>,
    id: Option<String>,
    // BUG-314: 고른 것들. 화면이 쓰는 그대로의 열쇠 — 폴더는 `folder:<경로>`, 문서는
    // 문서 번호. 이것이 오면 위의 `folder`/`id` 는 안 본다.
    picks: Option<Vec<String>>,
) -> Result<usize, String> {
    use openguild_core::ops::library_export::{Pick, export};
    // BUG-307 과 같은 이유로 시계에만 기대지 않는다 — 한 번 쓰고 버리는 번호를 뒤에 붙인다.
    // 두 번 잇달아 복사했을 때 같은 폴더에 섞이면 엉뚱한 것이 붙는다.
    static STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stage = openguild_core::user_dirs::openguild_home()
        .map_err(|e| format!("{e}"))?
        .join("clipboard")
        .join(format!(
            "library-{}-{seq}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        ));
    // BUG-314: 고른 것이 여럿이면 하나씩 같은 임시 폴더에 펼친 뒤, 그 폴더의 맨 윗것들을
    // 통째로 올린다. 클립보드에 여럿 올리는 길은 아래 `copy_files_to_clipboard` 에 이미 있다.
    if let Some(keys) = picks.as_ref().filter(|k| !k.is_empty()) {
        std::fs::create_dir_all(&stage)
            .map_err(|e| format!("임시 폴더를 만들지 못했습니다: {e}"))?;
        let mut n = 0usize;
        for key in keys {
            let pick = match key.strip_prefix("folder:") {
                Some(f) => Pick::Folder(f.to_string()),
                None => Pick::Doc(key.clone()),
            };
            n += export(&store, &pick, &stage).await.map_err(err)?.len();
        }
        if n == 0 {
            return Err("내보낼 문서가 없습니다".into());
        }
        // 무엇이 맨 위에 생겼는지는 펼친 결과가 아니라 **폴더를 보고** 정한다 — 문서 하나와
        // 폴더 하나가 같은 이름으로 겹쳐도 한 번만 올라간다.
        let mut tops: Vec<std::path::PathBuf> = std::fs::read_dir(&stage)
            .map_err(|e| format!("임시 폴더를 읽지 못했습니다: {e}"))?
            .flatten()
            .map(|e| e.path())
            .collect();
        tops.sort();
        copy_files_to_clipboard(&tops)?;
        return Ok(n);
    }
    let pick = match (id, folder) {
        (Some(i), _) => Pick::Doc(i),
        (None, Some(f)) if !f.is_empty() => Pick::Folder(f),
        _ => Pick::Folder(String::new()),
    };
    // 고른 것이 없을 때는 **하나**만 올린다 — 하나면 폴더째 붙고 그 아래가 통째로 따라간다.
    // (여럿을 올리는 길은 위 `picks` 쪽이 쓴다. REQ-028 이후로는 macOS 도 여럿이 파일로 붙는다.)
    // 그래서 도서관 전체는 길드 이름의 폴더로 한 번 감싼다.
    let wrap = match &pick {
        Pick::Folder(f) if f.is_empty() => {
            Some(openguild_core::recents::guess_name(&store.paths.guild_root))
        }
        _ => None,
    };
    let into = match &wrap {
        Some(name) => stage.join(name),
        None => stage.clone(),
    };
    std::fs::create_dir_all(&into).map_err(|e| format!("임시 폴더를 만들지 못했습니다: {e}"))?;
    let out = export(&store, &pick, &into).await.map_err(err)?;
    if out.is_empty() {
        return Err("내보낼 문서가 없습니다".into());
    }
    // REQ-028: 올릴 것은 **펼쳐진 맨 윗것 전부**다. 예전엔 첫 문서 경로의 첫 조각 하나만 올려서, 첨부가
    // 있는 문서는 옆의 `<제목>.attachments/` 가 빠졌다.
    let tops: Vec<std::path::PathBuf> = match &wrap {
        Some(_) => vec![into],
        None => {
            let mut v: Vec<std::path::PathBuf> = std::fs::read_dir(&into)
                .map_err(|e| format!("임시 폴더를 읽지 못했습니다: {e}"))?
                .flatten()
                .map(|e| e.path())
                .collect();
            v.sort();
            v
        }
    };
    copy_files_to_clipboard(&tops)?;
    Ok(out.len())
}

/// 운영체제 클립보드에 파일(또는 폴더)을 올린다.
///
/// 웹 클립보드 API 로는 **파일을 못 올린다**(글자·그림뿐이다). 그래서 OS 도구를 부른다 —
/// 새 의존성을 들이는 대신, 각 OS 에 이미 있는 것을 쓴다.
fn copy_files_to_clipboard(paths: &[std::path::PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("복사할 것이 없습니다".into());
    }
    #[cfg(target_os = "macos")]
    {
        // REQ-028: 앱이 직접 NSPasteboard 에 **파일마다 항목 하나**로 쓴다 — Finder 의 ⌘C 가 만드는 것과 같다.
        //
        // 거쳐 온 길(전부 실측):
        // - AppleScript `set the clipboard to {POSIX file …}` — `{…}` 는 목록이라 클립보드에 AppleScript
        //   list 가 올라가고 Finder 가 붙여넣지 못했다. 파일이 하나여도 그랬다(admin: "아무것도 복사되지
        //   않은 것처럼").
        // - osascript 로 JavaScript 를 띄워 NSPasteboard 에 쓰기 — 여러 개를 올리면 **가끔 하나만** 남았다
        //   (파일마다 항목 / 경로 목록 한 항목, 둘 다 수십 번 중 몇 번). 쓰는 프로그램이 곧바로 끝나는
        //   것이 걸린다. 앱은 살아 있으므로 여기서 쓰면 그 문제가 없다.
        use objc2::runtime::ProtocolObject;
        use objc2_app_kit::{NSPasteboard, NSPasteboardWriting};
        use objc2_foundation::{NSArray, NSString, NSURL};
        let urls: Vec<objc2::rc::Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
            .iter()
            .map(|p| {
                let url = NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()));
                ProtocolObject::from_retained(url)
            })
            .collect();
        let list = NSArray::from_retained_slice(&urls);
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        if pb.writeObjects(&list) {
            Ok(())
        } else {
            Err("클립보드에 파일을 올리지 못했습니다".into())
        }
    }
    #[cfg(target_os = "windows")]
    {
        let list: Vec<String> = paths
            .iter()
            .map(|p| format!("'{}'", p.display().to_string().replace('\'', "''")))
            .collect();
        let script = format!("Set-Clipboard -LiteralPath {}", list.join(","));
        run_tool(
            "powershell",
            &["-NoProfile", "-NonInteractive", "-Command", &script],
        )
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // 파일 매니저들이 읽는 모양 — 첫 줄이 `copy`, 그 아래가 file:// 주소.
        let mut body = String::from("copy\n");
        for p in paths {
            body.push_str(&format!("file://{}\n", p.display()));
        }
        for (cmd, args) in [
            ("wl-copy", vec!["--type", "x-special/gnome-copied-files"]),
            (
                "xclip",
                vec![
                    "-selection",
                    "clipboard",
                    "-t",
                    "x-special/gnome-copied-files",
                ],
            ),
        ] {
            if pipe_tool(cmd, &args, &body).is_ok() {
                return Ok(());
            }
        }
        Err("이 환경에서는 파일 복사를 지원하지 않습니다 — `내보내기` 를 쓰세요 (wl-copy 또는 xclip 필요)".into())
    }
}

#[cfg(target_os = "windows")]
fn run_tool(cmd: &str, args: &[&str]) -> Result<(), String> {
    let mut command = std::process::Command::new(cmd);
    command.args(args);
    // BUG-356: 콘솔 없는 데스크톱 앱이 콘솔 프로그램(powershell)을 띄우면 **새 콘솔 창이 뜬다** —
    // 도서관에서 복사할 때마다 검은 창이 번쩍였다. 플러그인 쪽은 BUG-294 가 같은 방법으로 막았다.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = command
        .output()
        .map_err(|e| format!("{cmd} 를 띄우지 못했습니다: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "{cmd} 실패: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn pipe_tool(cmd: &str, args: &[&str], body: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{cmd}: {e}"))?;
    child
        .stdin
        .as_mut()
        .ok_or("stdin 없음")?
        .write_all(body.as_bytes())
        .map_err(|e| format!("{cmd}: {e}"))?;
    let st = child.wait().map_err(|e| format!("{cmd}: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("{cmd} 실패"))
    }
}

/// REQ-028: 맥에서 클립보드에 **파일로** 올라가는가 — Finder 가 붙여넣을 수 있는 모양인가.
///
/// 실제 클립보드를 덮어쓰므로 평소 시험에서는 뺀다. 고칠 때 한 번 돌린다:
/// `cargo test -p openguild-gui --lib clipboard_holds_files -- --ignored`
#[cfg(all(test, target_os = "macos"))]
mod clipboard_tests {
    #[test]
    #[ignore = "실제 클립보드를 덮어쓴다"]
    fn clipboard_holds_files_finder_can_paste() {
        let d = std::env::temp_dir().join(format!("og-clip-{}", std::process::id()));
        std::fs::create_dir_all(d.join("폴더 \"따옴표\"")).unwrap();
        std::fs::write(d.join("문서.md"), "x").unwrap();
        let picks = vec![d.join("문서.md"), d.join("폴더 \"따옴표\"")];
        super::copy_files_to_clipboard(&picks).unwrap();

        // Finder 가 붙여넣을 때 하는 것처럼 파일 주소들을 읽는다 — 둘 다 나와야 한다.
        let out = std::process::Command::new("osascript")
            .args([
                "-l",
                "JavaScript",
                "-e",
                "ObjC.import('AppKit'); \
                 const r = $.NSPasteboard.generalPasteboard.readObjectsForClassesOptions($([$.NSURL]), $()); \
                 const o = []; for (let i = 0; i < r.count; i++) o.push(ObjC.unwrap(r.objectAtIndex(i).path)); \
                 o.join('\\n')",
            ])
            .output()
            .unwrap();
        let got = String::from_utf8_lossy(&out.stdout);
        let got: Vec<&str> = got.trim().lines().collect();
        assert_eq!(got.len(), 2, "파일 주소가 둘이어야 한다: {got:?}");
        // 이름 글자로 비교하지 않는다 — 맥은 한글 이름을 자모를 푼 형태(NFD)로 돌려준다. 같은 파일인지 본다.
        use std::os::unix::fs::MetadataExt;
        let ino = |p: &std::path::Path| std::fs::metadata(p).map(|m| (m.dev(), m.ino())).unwrap();
        for (g, want) in got.iter().zip(&picks) {
            assert_eq!(
                ino(std::path::Path::new(g)),
                ino(want),
                "{g} 는 {} 가 아니다",
                want.display()
            );
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
