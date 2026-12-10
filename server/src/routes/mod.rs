pub mod admin;
pub mod attachments;
pub mod campaigns;
pub mod changes;
pub mod comments;
pub mod events;
pub mod highlights;
pub mod library;
pub mod meta;
pub mod notices;
pub mod plugin_asks;
pub mod quests;
pub mod rules;
pub mod templates;
pub mod worklog;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{any, delete, get, patch, post, put},
};
use openguild_core::Store;
use tower_http::compression::{
    CompressionLayer,
    predicate::{DefaultPredicate, NotForContentType, Predicate},
};

/// DEV-394: 요청이 **서버와 같은 기계에서** 왔는지 판단할 두 주소.
///
/// 루프백만 보면 부족하다 — 서버를 Tailscale 주소(`--bind 100.x.y.z`)에 띄우면 같은 기계의
/// CLI 도 그 주소로 들어와 상대 주소가 `100.x.y.z` 다. 연결의 **이쪽 주소와 상대 주소가 같으면**
/// 자기 자신에게 건 연결이다(다른 기계는 그 인터페이스의 주소를 가질 수 없다).
#[derive(Clone, Copy, Debug)]
pub struct PeerAddrs {
    pub remote: std::net::SocketAddr,
    pub local: Option<std::net::SocketAddr>,
}

impl PeerAddrs {
    pub fn same_machine(&self) -> bool {
        // `[::]` 에 묶이면 IPv4 가 `::ffff:127.0.0.1` 로 온다 — 정규화해서 본다.
        let remote = self.remote.ip().to_canonical();
        remote.is_loopback() || self.local.is_some_and(|l| l.ip().to_canonical() == remote)
    }
}

impl
    axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, tokio::net::TcpListener>>
    for PeerAddrs
{
    fn connect_info(stream: axum::serve::IncomingStream<'_, tokio::net::TcpListener>) -> Self {
        PeerAddrs {
            remote: *stream.remote_addr(),
            local: stream.io().local_addr().ok(),
        }
    }
}

/// DEV-332: 응답 gzip 압축 레이어.
///
/// 우리 응답은 대부분 한글 JSON / 마크다운이고 압축을 전혀 하지 않고 있었다
/// (`content-encoding` 헤더 없음). 원격 접속(폰 등)에서 체감이 큰 부분이라
/// 붙인다. 정적 자산(_app/*.js)도 같이 이득을 본다.
///
/// **압축 제외 대상**: 이미 압축된 바이트를 다시 압축하면 CPU 만 쓰고 크기는
/// 오히려 늘 수 있다. `DefaultPredicate` 가 32바이트 미만 / gRPC / `image/*` /
/// SSE 를 걸러주므로, 여기에 첨부 다운로드에서 나오는 타입들을 더한다
/// (`/api/guild-files/{*rel}` 는 확장자를 못 알아보면 octet-stream 으로 준다 —
/// zip·동영상 첨부가 그 경로로 나간다. BUG-188 의 1.5GB 첨부를 생각하면
/// 스트림을 통째로 압축하는 일은 반드시 피해야 한다).
pub fn compression_layer() -> CompressionLayer<impl Predicate> {
    CompressionLayer::new().compress_when(compression_predicate())
}

/// 위 레이어가 쓰는 판정만 따로 — 테스트에서 content-type 별로 직접 확인한다.
pub fn compression_predicate() -> impl Predicate {
    DefaultPredicate::new()
        .and(NotForContentType::const_new("application/octet-stream"))
        .and(NotForContentType::const_new("application/zip"))
        .and(NotForContentType::const_new("video/"))
        .and(NotForContentType::const_new("audio/"))
}

/// BUG-271: 없는 `/api/*` — 404 와 무엇이 없는지.
async fn api_not_found(
    uri: axum::http::Uri,
) -> (axum::http::StatusCode, axum::Json<serde_json::Value>) {
    (
        axum::http::StatusCode::NOT_FOUND,
        axum::Json(serde_json::json!({
            "error": openguild_core::tf!("그런 API 가 없습니다: {}", "no such API: {}", uri.path())
        })),
    )
}

pub fn create_router(store: Store) -> Router {
    Router::new()
        .route("/health", get(health))
        // meta
        .route("/api/guild-info", get(meta::get_guild_info))
        // DEV-380: 플러그인 **조회만**. 허용/철회는 일부러 없다 — 그 기계에서
        // `openguild plugin allow` 로 한다(meta::list_plugins 주석 참고).
        .route("/api/plugins", get(meta::list_plugins))
        // DEV-394: 다시 읽기 — 서버와 같은 기계에서만(핸들러가 상대 주소를 본다).
        .route("/api/plugins/reload", post(meta::reload_plugins))
        .route("/api/quest-types", get(meta::list_quest_types))
        // REQ-009: 강화된 검색 (댓글/첨부 이름/메모까지). 기본 검색과 별개 경로.
        .route("/api/search", get(meta::enhanced_search))
        .route("/api/query/highlights", get(meta::query_highlights))
        // REQ-008: 이 문서를 참조하는 문서 (cross-link backlink).
        .route("/api/backlinks/{kind}/{id}", get(meta::list_backlinks))
        .route("/api/quest-statuses", get(meta::list_quest_statuses))
        // DEV-193: admin types/statuses CRUD — Tauri invoke(admin_* commands)
        // 와 HTTP 파리티. transport.ts 의 routeToInvoke 매핑이 이 경로를 그대로 씀.
        .route(
            "/api/admin/types",
            get(meta::admin_list_types).post(meta::admin_create_type),
        )
        .route(
            "/api/admin/types/{prefix}",
            patch(meta::admin_update_type).delete(meta::admin_delete_type),
        )
        .route(
            "/api/admin/statuses",
            get(meta::admin_list_statuses).post(meta::admin_create_status),
        )
        .route(
            "/api/admin/statuses/{slug}",
            patch(meta::admin_update_status).delete(meta::admin_delete_status),
        )
        // DEV-068: tag defs — `.guild/tags/{slug}.toml` 진리원.
        .route(
            "/api/tag-defs",
            get(meta::list_tag_defs).post(meta::upsert_tag_def),
        )
        .route("/api/tag-defs/{slug}", delete(meta::delete_tag_def))
        .route("/api/tags/used", get(meta::list_tags_in_use))
        // BUG-231: CLI template list/show/new 및 quest new --template 원격 파리티.
        .route(
            "/api/templates",
            get(templates::list_templates).post(templates::save_template),
        )
        .route("/api/templates/{name}", get(templates::get_template))
        .route("/api/comments", get(comments::search_comments))
        // DEV-016 (multi-file): 길드 규칙 — `.guild/rules/{slug}.md`.
        // 단일 (legacy) endpoint 도 backward compat 으로 다른 경로에 유지.
        .route(
            "/api/rules",
            get(rules::list_rules).post(rules::create_rule),
        )
        .route(
            "/api/rules/{slug}",
            get(rules::get_rule)
                .put(rules::set_rule)
                .patch(rules::rename_rule)
                .delete(rules::delete_rule),
        )
        // DEV-243: 규칙 태그 전체 교체.
        .route(
            "/api/rules/{slug}/tags",
            put(rules::set_tags).post(rules::edit_tags),
        )
        // DEV-290: 규칙 변경 이력.
        .route("/api/rules/{slug}/history", get(rules::list_history))
        // DEV-016 legacy 단일 파일 — 기존 호출자 호환.
        .route(
            "/api/rules-single",
            get(rules::get_rules).put(rules::set_rules),
        )
        // DEV-216: 도서관 — `.guild/library/{BOOK-NNN}.md`.
        .route(
            "/api/library",
            get(library::list_books).post(library::create_book),
        )
        .route(
            "/api/library/{book_id}",
            get(library::get_book)
                .patch(library::update_book)
                .delete(library::delete_book),
        )
        // DEV-243: 도서관 문서 태그 전체 교체.
        .route(
            "/api/library/{book_id}/tags",
            patch(library::set_tags).post(library::edit_tags),
        )
        // DEV-290: 도서관 문서 변경 이력.
        .route("/api/library/{book_id}/history", get(library::list_history))
        // DEV-441: 도서관 내보내기 — 폴더 구조 그대로 zip. `{book_id}` 와 겹치지 않게 `.zip` 으로 끝난다.
        .route("/api/library/export.zip", get(library::export_zip))
        // DEV-239: 도서관 폴더(계층) — `.guild/library/folders.toml`.
        .route(
            "/api/library/folders",
            get(library::list_folders)
                .post(library::create_folder)
                // DEV-397: 옮기기·이름 바꾸기 — body: { from, to }.
                .patch(library::move_folder)
                .delete(library::delete_folder),
        )
        // DEV-167: 작업 기록 — 활동 타임라인 / 히트맵 집계 / 날짜별 노트.
        .route("/api/worklog", get(worklog::get_activities))
        .route("/api/worklog/summary", get(worklog::get_summary))
        .route("/api/worklog/notes", get(worklog::list_notes))
        .route(
            "/api/worklog/note/{date}",
            get(worklog::get_note).put(worklog::set_note),
        )
        // DEV-012 / DEV-094: Quest 댓글 (entry 단위, tracked) + 메모 (단일, gitignored).
        // GET = entries 목록, POST = 새 entry 추가.
        .route(
            "/api/quests/by/{slug}/comments",
            get(comments::list_comments).post(comments::add_comment),
        )
        .route(
            "/api/quests/by/{slug}/comments/{id}",
            patch(comments::update_comment).delete(comments::delete_comment),
        )
        // DEV-108: 이모지 반응 토글.
        .route(
            "/api/quests/by/{slug}/comments/{id}/reactions",
            post(comments::toggle_reaction),
        )
        // DEV-142: 토론 플래그 / resolve 토글.
        .route(
            "/api/quests/by/{slug}/comments/{id}/discussion",
            post(comments::toggle_discussion),
        )
        .route(
            "/api/quests/by/{slug}/comments/{id}/resolved",
            post(comments::toggle_resolved),
        )
        // DEV-234: 상단 고정(pin) 토글 — quest 전용 게이트 없음.
        .route(
            "/api/quests/by/{slug}/comments/{id}/pinned",
            post(comments::toggle_pinned),
        )
        // DEV-498: 기본 접힘.
        .route(
            "/api/quests/by/{slug}/comments/{id}/fold",
            post(comments::set_fold),
        )
        .route(
            "/api/quests/by/{slug}/memo",
            get(comments::get_memo).put(comments::set_memo),
        )
        // DEV-100: Campaign 댓글 / 메모 — 응답 형식은 quest 와 동일,
        // 경로는 기존 campaign 라우트 패턴 (`/api/campaigns/{slug}/...`) 따름.
        .route(
            "/api/campaigns/{slug}/comments",
            get(comments::camp_list_comments).post(comments::camp_add_comment),
        )
        .route(
            "/api/campaigns/{slug}/comments/{id}",
            patch(comments::camp_update_comment).delete(comments::camp_delete_comment),
        )
        .route(
            "/api/campaigns/{slug}/comments/{id}/reactions",
            post(comments::camp_toggle_reaction),
        )
        // DEV-234: 상단 고정(pin) 토글.
        .route(
            "/api/campaigns/{slug}/comments/{id}/pinned",
            post(comments::camp_toggle_pinned),
        )
        .route(
            "/api/campaigns/{slug}/comments/{id}/fold",
            post(comments::camp_set_fold),
        )
        .route(
            "/api/campaigns/{slug}/memo",
            get(comments::camp_get_memo).put(comments::camp_set_memo),
        )
        // DEV-087: 배너 이미지 bytes (브라우저 모드 표시).
        .route(
            "/api/campaigns/{slug}/image",
            get(campaigns::get_banner_image),
        )
        // BUG-255: 배너 **쓰기** — 예전엔 Tauri 커맨드(로컬 경로)뿐이라
        // 원격/브라우저에서는 설정도 제거도 못 했다. 첨부 스트리밍과 같은 방식.
        // DefaultBodyLimit::disable() — 데스크톱 경로(std::fs::copy)가 이미
        // 무제한이라 모드에 따라 되고 안 되고가 갈리지 않게 한다.
        .route(
            "/api/campaigns/{slug}/banner",
            post(campaigns::set_banner_image)
                .layer(DefaultBodyLimit::disable())
                .delete(campaigns::clear_banner_image),
        )
        // DEV-069: 본문 첨부 / 자산 — attachments/ + assets/ 한정 서빙.
        .route("/api/guild-files/{*rel}", get(admin::get_guild_file))
        // DEV-152: 첨부 업로드(remote 모드) — bytes 저장 + quest/campaign 목록 등록.
        // BUG-168: bytes 를 받는 유일한 라우트 — axum 기본 body limit(2 MiB)은
        // base64 팽창까지 감안하면 원본 1.5 MB 에서 413 이 난다. 이 라우트에만
        // 한도를 올리고 나머지는 기본값을 유지한다.
        // DEV-337: 스트리밍 업로드 — base64 왕복 없이 원문 body 를 파일로 흘려쓴다.
        // DefaultBodyLimit::disable() — 크기 상한 없음(메모리는 상수).
        .route(
            "/api/attachments/stream",
            post(attachments::save_attachment_stream).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/attachments",
            post(attachments::save_attachment).layer(DefaultBodyLimit::max(
                attachments::MAX_ATTACHMENT_BODY_BYTES,
            )),
        )
        .route(
            "/api/quests/by/{slug}/attachments",
            post(attachments::add_quest_attachment).delete(attachments::remove_quest_attachment),
        )
        .route(
            "/api/campaigns/{slug}/attachments",
            post(attachments::add_campaign_attachment)
                .delete(attachments::remove_campaign_attachment),
        )
        // DEV-237: 도서관 문서 첨부 — 이미지/동영상 외 임의 파일.
        .route(
            "/api/library/{book_id}/attachments",
            post(attachments::add_book_attachment).delete(attachments::remove_book_attachment),
        )
        // BUG-241: 첨부 일괄 다운로드 — zip 스트리밍. 폰에서 `http://<LAN IP>` 로
        // 접속하면 보안 컨텍스트가 아니라 폴더 쓰기(File System Access)를 쓸 수
        // 없고, 모바일 브라우저는 여러 파일 자동 다운로드도 막는다. 다운로드를
        // 1건으로 만드는 이 경로가 그 환경의 유일한 방법이다.
        .route(
            "/api/quests/by/{slug}/attachments.zip",
            get(attachments::quest_attachments_zip),
        )
        .route(
            "/api/campaigns/{slug}/attachments.zip",
            get(attachments::campaign_attachments_zip),
        )
        .route(
            "/api/library/{book_id}/attachments.zip",
            get(attachments::book_attachments_zip),
        )
        // quests
        .route(
            "/api/quests",
            get(quests::list_quests).post(quests::create_quest),
        )
        .route(
            "/api/quests/{id}",
            get(quests::get_quest)
                .patch(quests::update_quest)
                .delete(quests::delete_quest),
        )
        .route("/api/quests/{id}/status", patch(quests::change_status))
        .route("/api/quests/{id}/parent", patch(quests::change_parent))
        // BUG-359: 타입 변경 — 앱(로컬)은 내부 호출로 했고 서버엔 없었다.
        .route("/api/quests/{id}/type", patch(quests::change_type))
        // DEV-076: 희망 / 필수 기한 설정 / 해제.
        .route("/api/quests/{id}/due", patch(quests::set_due_dates))
        // DEV-068: 태그 전체 교체. body: { "tags": [...] }
        .route(
            "/api/quests/{id}/tags",
            patch(quests::set_tags).post(quests::edit_tags),
        )
        .route("/api/quests/{id}/restore", patch(quests::restore_quest))
        .route("/api/quests/{id}/candidates", get(quests::list_candidates))
        .route(
            "/api/quests/{id}/prerequisites",
            post(quests::add_prerequisite),
        )
        .route(
            "/api/quests/{id}/prerequisites/{prereq_id}",
            delete(quests::remove_prerequisite),
        )
        .route("/api/quests/{id}/position", put(quests::update_position))
        .route("/api/quests/{id}/history", get(quests::list_history))
        .route("/api/quests/by/{slug}", get(quests::get_quest_by_slug))
        // DEV-011: quest 가 속한 campaigns 목록 — Quest Detail UI 의 Campaigns 섹션.
        .route("/api/quests/{id}/campaigns", get(campaigns::list_for_quest))
        // BUG-284: PUT 은 여러 위치를 한 번에 — 보드가 자동 배치 노드를 고정할 때.
        .route(
            "/api/quest-positions",
            get(quests::list_positions).put(quests::update_positions),
        )
        .route("/api/quest-dependencies", get(quests::list_dependencies))
        // DEV-478: 알림함 — 이 서버에서 난 플러그인 알림 · 실패.
        .route("/api/notices", get(notices::get))
        .route("/api/notices/seen", post(notices::seen))
        .route("/api/notices/dismiss", post(notices::dismiss))
        .route("/api/notices/clear", post(notices::clear))
        .route("/api/plugin-asks", get(plugin_asks::wait))
        // DEV-489 · DEV-490: 바뀐 일 없이 이벤트 — 커스텀 이벤트 일으키기, 원격 앱 · 웹이 길드에 들어감.
        .route("/api/events/fire", post(events::fire))
        // DEV-495: 파일이 바뀐 것을 열린 화면에 밀어 준다(SSE).
        .route("/api/changes", get(changes::stream))
        .route("/api/events/entered", post(events::entered))
        .route("/api/plugin-asks/{id}", post(plugin_asks::answer))
        // DEV-443: 개인 형광펜 — 대상은 `?target=quest:DEV-001` 처럼.
        .route(
            "/api/highlights",
            get(highlights::list).post(highlights::add),
        )
        .route("/api/highlights/edit", post(highlights::edit))
        .route("/api/highlights/{id}", delete(highlights::remove))
        .route("/api/deleted-quests", get(quests::list_deleted_quests))
        // campaigns (DEV-011)
        .route(
            "/api/campaigns",
            get(campaigns::list_campaigns).post(campaigns::create_campaign),
        )
        // 목록 화면용 — 전체(진행도 포함). `/active` 보다 먼저 둘 필요는 없지만
        // 같은 접두를 쓰므로 함께 모아 둔다.
        .route(
            "/api/campaigns/summaries",
            get(campaigns::list_all_summaries),
        )
        .route(
            "/api/campaigns/summaries/active",
            get(campaigns::list_active_summaries),
        )
        .route(
            "/api/campaigns/summaries/upcoming",
            get(campaigns::list_upcoming_summaries),
        )
        .route(
            "/api/campaigns/{slug}",
            get(campaigns::get_campaign)
                .patch(campaigns::update_campaign)
                .delete(campaigns::delete_campaign),
        )
        // DEV-226: 캠페인 변경 이력 — quest history 와 대칭.
        .route(
            "/api/campaigns/{slug}/history",
            get(campaigns::list_history),
        )
        .route("/api/campaigns/{slug}/quests", post(campaigns::link_quest))
        .route(
            "/api/campaigns/{slug}/quests/{quest_slug}",
            delete(campaigns::unlink_quest),
        )
        .route(
            "/api/campaigns/{slug}/checklist",
            post(campaigns::add_checklist),
        )
        .route(
            "/api/campaigns/{slug}/checklist/{index}",
            patch(campaigns::set_checklist).delete(campaigns::remove_checklist),
        )
        // admin
        .route("/api/admin/snapshot", post(admin::create_snapshot))
        .route("/api/admin/snapshots", get(admin::list_snapshots))
        .route("/api/admin/snapshots/{ts}", delete(admin::delete_snapshot))
        .route("/api/admin/restore", post(admin::restore))
        .route("/api/admin/drift", get(admin::check_drift))
        .route("/api/admin/sidecars", get(admin::orphan_sidecars))
        .route("/api/admin/reindex", post(admin::run_reindex))
        // DEV-162: 런타임 정비 — vacuum / journal tail.
        .route("/api/admin/vacuum", post(admin::vacuum))
        .route("/api/admin/journal", get(admin::journal_tail))
        .route("/api/admin/counters", post(admin::check_counters))
        .route("/api/admin/info", get(admin::info))
        // BUG-271: 없는 API 경로는 404 + JSON — 아래로 흘려보내면 정적 자산 fallback 이 index.html 을 200 으로 줘서,
        // 클라이언트는 "성공했는데 JSON 이 깨졌다" 로 본다(오타 · 낮은 서버 버전을 못 알아챈다). 있는 경로는 이보다
        // 먼저 맞는다(정확한 경로가 와일드카드보다 앞선다).
        .route("/api", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .with_state(store)
        // DEV-401: 플러그인 훅이 보낸 요청이면 그 요청이 일으킨 변경에 "누가 일으켰나" 를 싣는다.
        .layer(axum::middleware::from_fn(plugin_origin))
}

/// DEV-401: 요청 헤더의 플러그인 목록을 이 요청이 도는 동안의 "누가 일으켰나" 로 둔다.
/// 헤더가 없으면(브라우저·사람이 친 CLI) 사람이 일으킨 것이다.
async fn plugin_origin(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use openguild_core::events::origin::{self, Origin};
    let chain = req
        .headers()
        .get(origin::HEADER)
        .and_then(|v| v.to_str().ok())
        .map(Origin::parse)
        .unwrap_or_default()
        // DEV-479: 이 요청을 보낸 창 — 서버 플러그인의 `ask()` 가 여기에 묻는다.
        .with_client(
            req.headers()
                .get(origin::CLIENT_HEADER)
                .and_then(|v| v.to_str().ok()),
        );
    if let Some(c) = chain.client() {
        openguild_core::plugins::asks::touch(c);
    }
    origin::scope(chain, next.run(req)).await
}

async fn health() -> &'static str {
    "ok"
}
