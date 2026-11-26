//! Quest 도메인 서비스. SQL · 검증 · 사이클 체크.
//!
//! 모든 함수는 `&SqlitePool` 과 plain Rust 인자를 받고 `AppResult<T>` 반환.
//! HTTP 형식과 무관. server route 와 cli local 모드가 동일하게 호출.

use sqlx::SqlitePool;
use std::collections::HashSet;

use crate::error::{AppError, AppResult};
use crate::models::{
    AddPrerequisiteRequest, ChangeParentRequest, ChangeStatusRequest, CreateQuestRequest,
    ListQuery, PositionItem, QuestDependency, QuestDetail, QuestHistoryEntry, QuestPosition,
    QuestRow, UpdatePositionRequest, UpdateQuestRequest,
};

/// type / status 를 JOIN 한 공통 SELECT.
///
/// BUG-034: `earliest_campaign_due` — 이 퀘스트가 연결된 active 캠페인 중
/// 가장 가까운 ended_at. 프론트엔드는 `min(required_due, earliest_campaign_due)`
/// 를 "유효 기한" 으로 표시. 캠페인 끝나기 전에 퀘스트도 끝나야 한다는 의미.
pub const QUEST_SELECT: &str = r#"
    SELECT
        q.id,
        qt.prefix || '-' || printf('%03d', q.number) AS quest_id,
        q.quest_type_id,
        qt.prefix  AS type_prefix,
        qt.color   AS type_color,
        q.number,
        q.title,
        q.description,
        q.status_id,
        qs.slug    AS status_slug,
        qs.name_en AS status_name_en,
        qs.name_ko AS status_name_ko,
        qs.color   AS status_color,
        q.urgency,
        q.parent_quest_id,
        q.created_at,
        q.updated_at,
        q.desired_due,
        q.required_due,
        (
            SELECT MIN(c.ended_at)
            FROM campaign_quests cq
            JOIN campaigns c ON c.id = cq.campaign_id
            WHERE cq.quest_id = q.id
              AND c.status = 'active'
              AND c.ended_at IS NOT NULL
              AND c.ended_at != ''
        ) AS earliest_campaign_due,
        (
            SELECT COUNT(*) FROM quest_comments WHERE quest_id = q.id
        ) AS comment_count,
        (
            SELECT COUNT(*) FROM quest_comments
            WHERE quest_id = q.id AND discussion = 1 AND resolved = 0
        ) AS discussion_unresolved,
        (
            SELECT COUNT(*) FROM quest_comments
            WHERE quest_id = q.id AND discussion = 1 AND resolved = 1
        ) AS discussion_resolved,
        (
            SELECT MAX(ts) FROM quest_comments
            WHERE quest_id = q.id AND COALESCE(ts, '') != ''
        ) AS last_comment_at
    FROM quests q
    JOIN quest_types   qt ON q.quest_type_id = qt.id
    JOIN quest_statuses qs ON q.status_id    = qs.id
"#;

// ─────────────────────── 조회 ───────────────────────

/// 필터 / 정렬 / 제한 옵션. 미지정 시 기존 동작 (전체 alive, id DESC).
///
/// **fuzzy match** (`quest_statuses` 에 slug 컬럼 없음):
/// - type: `qt.prefix` 와 대소문자 무시 비교.
/// - status: `qs.name_en` 을 lower + space/dash → underscore 정규화 후 비교.
///
/// 다중 값: 콤마 구분 (`"DEV,BUG"`). 빈 문자열은 필터 미지정으로 취급.
/// 정렬 / 방향은 화이트리스트 매핑 — SQL injection 방어.
/// 기존 시그니처 유지 — 첨부 이름 검색 없이(REQ-010 이전과 동일).
pub async fn list(pool: &SqlitePool, query: &ListQuery) -> AppResult<Vec<QuestRow>> {
    list_with_attachment_matches(pool, query, &[]).await
}

/// REQ-010: 첨부 **이름** 매치를 함께 받는 목록 조회.
///
/// 첨부는 index.db 캐시가 없고 사이드카 JSON 뿐이라 SQL 로 직접 걸 수 없다
/// (`attachment_blobs` 는 BUG-188 로 폐기). 그래서 호출측(`ops::quests`)이
/// 사이드카를 먼저 훑어 **토큰별로 매치되는 quest slug 목록**을 만들어 넘기고,
/// 여기서는 그걸 `IN (...)` 으로 OR 에 얹기만 한다.
///
/// `attach_matches[i]` = `search` 의 i 번째 토큰에 매치되는 slug 들.
/// 비어 있으면(기본) 예전과 완전히 같은 SQL 이 나간다.
pub async fn list_with_attachment_matches(
    pool: &SqlitePool,
    query: &ListQuery,
    attach_matches: &[Vec<String>],
) -> AppResult<Vec<QuestRow>> {
    let mut sql = format!("{QUEST_SELECT} WHERE q.deleted_at IS NULL");

    // ── 다중 값 필터: 콤마 split, 빈 entry 제거 ──
    let types = split_csv(&query.r#type);
    let statuses = split_csv(&query.status);

    if !types.is_empty() {
        let placeholders = vec!["UPPER(?)"; types.len()].join(", ");
        sql.push_str(&format!(" AND UPPER(qt.prefix) IN ({placeholders})"));
    }
    if !statuses.is_empty() {
        let one = "REPLACE(REPLACE(LOWER(?), ' ', '_'), '-', '_')";
        let placeholders = vec![one; statuses.len()].join(", ");
        sql.push_str(&format!(
            " AND REPLACE(REPLACE(LOWER(qs.name_en), ' ', '_'), '-', '_') IN ({placeholders})"
        ));
    }

    // urgency — single / CSV / "a-b" 범위 (모두 1..=4).
    let urgency_values: Vec<i64> = parse_urgency(&query.urgency)?;
    if !urgency_values.is_empty() {
        let placeholders = vec!["?"; urgency_values.len()].join(", ");
        sql.push_str(&format!(" AND q.urgency IN ({placeholders})"));
    }

    // 시간 범위 — SQLite 의 `datetime()` 으로 양쪽을 UTC space-form
    // ("YYYY-MM-DD HH:MM:SS") 으로 변환 후 lex 비교.
    //
    // 이유 (DEV-028 후속): DEV-041 부터 stored ts 는 mixed format —
    //   legacy: "2026-05-21T15:26:39Z" (length 20)
    //   new:    "2026-05-22T00:43:40+09:00" (length 25)
    // lex 비교는 ASCII 차로 깨짐 ('+' < 'Z').
    //
    // `datetime(timestring)` 은 입력에 `Z` / `+HH:MM` 가 있으면 UTC 변환,
    // 없으면 UTC 로 간주. 출력은 항상 "YYYY-MM-DD HH:MM:SS" 동일 형식 → 안전.
    //
    // user 입력 ("2026-05-22T00:00:00") 은 normalize_filter_ts 가 사용자의
    // 로컬 TZ 부착 → SQLite 가 UTC 로 잘못 해석하는 것 방지.
    if trimmed_opt(&query.created_after).is_some() {
        sql.push_str(" AND datetime(q.created_at) >= datetime(?)");
    }
    if trimmed_opt(&query.created_before).is_some() {
        sql.push_str(" AND datetime(q.created_at) <= datetime(?)");
    }
    if trimmed_opt(&query.updated_after).is_some() {
        sql.push_str(" AND datetime(q.updated_at) >= datetime(?)");
    }
    if trimmed_opt(&query.updated_before).is_some() {
        sql.push_str(" AND datetime(q.updated_at) <= datetime(?)");
    }
    // DEV-448: 마지막 댓글 시각 — 댓글은 `updated_at` 을 안 바꾼다(사이드카). 시각 비교는 위와 같이
    // `datetime()` 으로 UTC 로 맞춘다(댓글마다 적힌 시간대가 다를 수 있다).
    const LAST_COMMENT_UTC: &str = "(SELECT MAX(datetime(c.ts)) FROM quest_comments c WHERE c.quest_id = q.id AND COALESCE(c.ts, '') != '')";
    if trimmed_opt(&query.commented_after).is_some() {
        sql.push_str(&format!(" AND {LAST_COMMENT_UTC} >= datetime(?)"));
    }
    if trimmed_opt(&query.commented_before).is_some() {
        sql.push_str(&format!(" AND {LAST_COMMENT_UTC} <= datetime(?)"));
    }

    // REQ-027 후속: 태그 — **모두 가진 것만**(AND). 화면의 태그 줄과 같은 규칙이어야
    // CLI 와 앱이 같은 목록을 낸다.
    let tags = split_csv(&query.tag);
    for _ in &tags {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM quest_tags t WHERE t.quest_id = q.id AND t.tag = ?)",
        );
    }

    // 관계 필터 — 상호배타 검증.
    if query.has_prereq && query.no_prereq {
        return Err(AppError::BadRequest(
            "--has-prereq and --no-prereq are mutually exclusive".into(),
        ));
    }
    if query.has_child && query.no_child {
        return Err(AppError::BadRequest(
            "--has-child and --no-child are mutually exclusive".into(),
        ));
    }
    if query.has_prereq {
        sql.push_str(" AND EXISTS (SELECT 1 FROM quest_dependencies d WHERE d.quest_id = q.id)");
    }
    if query.no_prereq {
        sql.push_str(
            " AND NOT EXISTS (SELECT 1 FROM quest_dependencies d WHERE d.quest_id = q.id)",
        );
    }
    if query.has_child {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM quests s WHERE s.parent_quest_id = q.id AND s.deleted_at IS NULL)",
        );
    }
    if query.no_child {
        sql.push_str(
            " AND NOT EXISTS (SELECT 1 FROM quests s WHERE s.parent_quest_id = q.id AND s.deleted_at IS NULL)",
        );
    }

    // search — 공백 split AND. 각 토큰이 title 또는 description 중 하나엔 LIKE 매치.
    let search_tokens: Vec<String> = trimmed_opt(&query.search)
        .map(|s| {
            s.split_whitespace()
                .filter(|t| !t.is_empty())
                .map(|t| t.to_string())
                .collect()
        })
        .unwrap_or_default();
    // DEV-040: slug (quest_id 형식 "DEV-037") 도 검색 대상. title_only 와 무관 —
    // slug 는 메타 정보이지 본문이 아니므로 항상 매칭. "037" 같은 부분 입력도 매치.
    const SLUG_EXPR: &str = "LOWER(qt.prefix || '-' || printf('%03d', q.number)) LIKE LOWER(?)";
    // REQ-010: 검색 대상을 넓히는 옵션. 목록은 페이지네이션/정렬이 걸려 있어
    // ops::search 처럼 "전부 메모리에 올려 필터" 할 수 없다 — EXISTS 서브쿼리로
    // SQL 안에서 건다. 토큰마다 OR 로 덧붙으므로 AND 시맨틱은 그대로다.
    // BUG-404: 제목 · 본문 · 댓글은 띄어쓰기를 무시한다(칸에서 띄어쓰기를 지우고 맞춘다 — `crate::loose`).
    let loose_like = |col: &str| {
        format!(
            "{} LIKE LOWER(?)",
            crate::loose::sql(&format!("LOWER({col})"))
        )
    };
    let comment_expr = format!(
        "EXISTS (SELECT 1 FROM quest_comments qc WHERE qc.quest_id = q.id AND {})",
        loose_like("qc.body")
    );
    for (i, _) in search_tokens.iter().enumerate() {
        let mut alts: Vec<String> = Vec::new();
        alts.push(loose_like("q.title"));
        if !query.title_only {
            alts.push(loose_like("COALESCE(q.description, '')"));
        }
        alts.push(SLUG_EXPR.to_string());
        if query.search_comments {
            alts.push(comment_expr.clone());
        }
        // 첨부 이름 매치는 slug 목록으로 들어온다. 빈 목록이면 절을 아예 만들지
        // 않는다 — `IN ()` 은 SQLite 에서 문법 오류다.
        if let Some(slugs) = attach_matches.get(i)
            && !slugs.is_empty()
        {
            let ph = vec!["?"; slugs.len()].join(",");
            alts.push(format!(
                "(qt.prefix || '-' || printf('%03d', q.number)) IN ({ph})"
            ));
        }
        sql.push_str(&format!(" AND ({})", alts.join(" OR ")));
    }

    // child_of / no_parent 상호배타
    if query.child_of.is_some() && query.no_parent {
        return Err(AppError::BadRequest(
            "--child-of and --no-parent are mutually exclusive".into(),
        ));
    }
    if query.no_parent {
        sql.push_str(" AND q.parent_quest_id IS NULL");
    }
    let parent_id: Option<i64> = if let Some(slug) = trimmed_opt(&query.child_of) {
        // slug → id 조회 (그 quest 가 parent 인 자식들 검색).
        let (prefix, num_str) = slug
            .split_once('-')
            .ok_or_else(|| AppError::BadRequest(format!("invalid --child-of slug: {slug}")))?;
        let number: i64 = num_str
            .parse()
            .map_err(|_| AppError::BadRequest(format!("invalid --child-of slug: {slug}")))?;
        let id: Option<i64> = sqlx::query_scalar(
            "SELECT q.id FROM quests q JOIN quest_types qt ON q.quest_type_id = qt.id
             WHERE UPPER(qt.prefix) = UPPER(?) AND q.number = ? AND q.deleted_at IS NULL",
        )
        .bind(prefix)
        .bind(number)
        .fetch_optional(pool)
        .await?;
        let id = id.ok_or_else(|| AppError::NotFound(format!("quest {slug} not found")))?;
        sql.push_str(" AND q.parent_quest_id = ?");
        Some(id)
    } else {
        None
    };

    // DEV-446: 쿼리 문법 — 맨 뒤에 붙이고 값도 맨 뒤에 끼운다.
    let (query_sql, query_binds) = match trimmed_opt(&query.q) {
        Some(text) => {
            let parsed = crate::query::parse(text)?;
            let statuses: Vec<String> = sqlx::query_scalar(
                "SELECT name_en FROM quest_statuses
                 UNION SELECT slug FROM quest_statuses WHERE slug IS NOT NULL
                 UNION SELECT name_ko FROM quest_statuses",
            )
            .fetch_all(pool)
            .await?;
            let types: Vec<String> = sqlx::query_scalar("SELECT prefix FROM quest_types")
                .fetch_all(pool)
                .await?;
            parsed.check_names(&statuses, &types)?;
            parsed.to_sql()?
        }
        None => (String::new(), Vec::new()),
    };
    sql.push_str(&query_sql);

    // ── 정렬: 화이트리스트, 다중 키 지원, 방향 전체 토글 ──
    let sort_keys = split_csv(&query.sort);
    let resolved_keys: Vec<(&'static str, bool)> = if sort_keys.is_empty() {
        vec![("id", false)] // default
    } else {
        sort_keys
            .iter()
            .map(|k| match k.to_lowercase().as_str() {
                "urgency" => Ok(("urgency", true)),
                "status" => Ok(("status", true)),
                "updated" => Ok(("updated", false)),
                "created" => Ok(("created", false)),
                "id" => Ok(("id", false)),
                other => Err(AppError::BadRequest(format!(
                    "unsupported sort key '{other}' — expected one of id/urgency/status/updated/created"
                ))),
            })
            .collect::<AppResult<Vec<_>>>()?
    };

    let order_parts: Vec<String> = resolved_keys
        .iter()
        .map(|(key, asc_default)| {
            let asc = if query.reverse {
                !asc_default
            } else {
                *asc_default
            };
            let dir = if asc { "ASC" } else { "DESC" };
            let col = match *key {
                "urgency" => "q.urgency",
                "status" => "qs.sort_order",
                "updated" => "q.updated_at",
                "created" => "q.created_at",
                _ => "q.id",
            };
            format!("{col} {dir}")
        })
        .collect();
    // 마지막 tiebreaker 로 q.id (안정 정렬). 이미 sort key 에 id 있으면 중복 안 함.
    let has_id = resolved_keys.iter().any(|(k, _)| *k == "id");
    let order = if has_id {
        order_parts.join(", ")
    } else {
        format!("{}, q.id DESC", order_parts.join(", "))
    };
    sql.push_str(&format!(" ORDER BY {order}"));

    if let Some(limit) = query.limit {
        if limit < 0 {
            return Err(AppError::BadRequest("limit must be non-negative".into()));
        }
        sql.push_str(&format!(" LIMIT {limit}"));
    }
    if let Some(offset) = query.offset {
        if offset < 0 {
            return Err(AppError::BadRequest("offset must be non-negative".into()));
        }
        if query.limit.is_none() {
            // SQLite 의 LIMIT 없는 OFFSET 지원 위해 큰 LIMIT 부여.
            sql.push_str(" LIMIT -1");
        }
        sql.push_str(&format!(" OFFSET {offset}"));
    }

    let mut q = sqlx::query_as::<_, QuestRow>(&sql);
    for t in &types {
        q = q.bind(t);
    }
    for s in &statuses {
        q = q.bind(s);
    }
    for u in &urgency_values {
        q = q.bind(*u);
    }
    // 시간 범위 — bind 순서는 SQL 의 ? 순서와 동일.
    // normalize_filter_ts: TZ 마커 없으면 사용자의 로컬 TZ 부착 (DEV-028 후속).
    if let Some(v) = trimmed_opt(&query.created_after) {
        q = q.bind(crate::time::normalize_filter_ts(v));
    }
    if let Some(v) = trimmed_opt(&query.created_before) {
        q = q.bind(crate::time::normalize_filter_ts(v));
    }
    if let Some(v) = trimmed_opt(&query.updated_after) {
        q = q.bind(crate::time::normalize_filter_ts(v));
    }
    if let Some(v) = trimmed_opt(&query.updated_before) {
        q = q.bind(crate::time::normalize_filter_ts(v));
    }
    if let Some(v) = trimmed_opt(&query.commented_after) {
        q = q.bind(crate::time::normalize_filter_ts(v));
    }
    if let Some(v) = trimmed_opt(&query.commented_before) {
        q = q.bind(crate::time::normalize_filter_ts(v));
    }
    // REQ-027: 태그 조건은 SQL 에서 날짜 **뒤에** 붙였다 — 순서가 어긋나면 엉뚱한 값이 바인딩된다.
    for t in &tags {
        q = q.bind(t);
    }
    // search tokens — 각 토큰마다 bind.
    // title_only=true → 2번 (title + slug), false → 3번 (title + description + slug).
    // 바인드 순서는 위에서 조립한 `alts` 순서와 **정확히** 같아야 한다.
    for (i, token) in search_tokens.iter().enumerate() {
        let pat = format!("%{token}%");
        q = q.bind(pat.clone()); // title
        if !query.title_only {
            q = q.bind(pat.clone()); // description
        }
        q = q.bind(pat.clone()); // slug
        if query.search_comments {
            q = q.bind(pat.clone()); // comment body
        }
        if let Some(slugs) = attach_matches.get(i) {
            for sgl in slugs {
                q = q.bind(sgl.clone()); // 첨부 이름이 맞은 quest slug
            }
        }
    }
    // BUG-369: 부모 조건은 SQL 에서 검색 **뒤에** 붙는다 — 값도 검색 뒤에 끼운다.
    if let Some(pid) = parent_id {
        q = q.bind(pid);
    }
    for b in query_binds {
        q = match b {
            crate::query::Bind::Text(s) => q.bind(s),
            crate::query::Bind::Int(n) => q.bind(n),
        };
    }
    let mut quests = q.fetch_all(pool).await?;
    // DEV-068: tags 채움 — 한 query 로 quest_tags 전체 fetch 후 매핑.
    if !quests.is_empty() {
        let ids: Vec<i64> = quests.iter().map(|q| q.id).collect();
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql_tags = format!(
            "SELECT quest_id, tag FROM quest_tags WHERE quest_id IN ({placeholders}) ORDER BY tag"
        );
        let mut q_tags = sqlx::query_as::<_, (i64, String)>(&sql_tags);
        for id in &ids {
            q_tags = q_tags.bind(id);
        }
        let rows = q_tags.fetch_all(pool).await?;
        let mut map: std::collections::HashMap<i64, Vec<String>> = std::collections::HashMap::new();
        for (qid, tag) in rows {
            map.entry(qid).or_default().push(tag);
        }
        for q in &mut quests {
            if let Some(tags) = map.remove(&q.id) {
                q.tags = tags;
            }
        }
    }
    // BUG-210: slim — 본문을 응답에서 뺀다. SELECT 에서 빼지 않고 여기서
    // 지우는 이유는 검색(`search`)이 description 을 봐야 하고, SQL 분기를
    // 늘리면 필터 조합마다 경로가 갈라지기 때문. 로컬 SQLite 읽기는 싸고
    // 실제 비용은 네트워크/직렬화 쪽이다.
    if query.slim {
        for q in &mut quests {
            q.description = None;
        }
    }
    Ok(quests)
}

/// urgency string 파싱 — single / CSV / "a-b" 범위. 모두 1..=4 검증.
fn parse_urgency(s: &Option<String>) -> AppResult<Vec<i64>> {
    let Some(raw) = trimmed_opt(s) else {
        return Ok(Vec::new());
    };
    let mut result: Vec<i64> = Vec::new();
    if let Some((lo_s, hi_s)) = raw.split_once('-') {
        // "a-b" 범위 — 양쪽 끝 inclusive.
        let lo: i64 = lo_s
            .trim()
            .parse()
            .map_err(|_| AppError::BadRequest(format!("invalid urgency range start: {lo_s}")))?;
        let hi: i64 = hi_s
            .trim()
            .parse()
            .map_err(|_| AppError::BadRequest(format!("invalid urgency range end: {hi_s}")))?;
        if !(1..=4).contains(&lo) || !(1..=4).contains(&hi) {
            return Err(AppError::BadRequest(format!(
                "urgency range out of bounds: {raw} (must be 1..=4)"
            )));
        }
        if lo > hi {
            return Err(AppError::BadRequest(format!(
                "urgency range start > end: {raw}"
            )));
        }
        for u in lo..=hi {
            result.push(u);
        }
    } else {
        // CSV 또는 단일.
        for part in raw.split(',') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            let u: i64 = p
                .parse()
                .map_err(|_| AppError::BadRequest(format!("invalid urgency: {p}")))?;
            if !(1..=4).contains(&u) {
                return Err(AppError::BadRequest(format!(
                    "urgency must be 1..=4, got {u}"
                )));
            }
            result.push(u);
        }
    }
    // 중복 제거.
    result.sort_unstable();
    result.dedup();
    Ok(result)
}

/// 콤마 구분 string → Vec — 빈 entry / whitespace-only 제거.
/// 빈 문자열 (`?type=`) 또는 None 둘 다 빈 Vec 반환 (= 필터 미지정).
fn split_csv(s: &Option<String>) -> Vec<String> {
    let Some(raw) = s else { return Vec::new() };
    raw.split(',')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| p.to_string())
        .collect()
}

/// Option<String> 의 trim 후 빈 문자열 → None.
fn trimmed_opt(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

pub async fn list_deleted(pool: &SqlitePool) -> AppResult<Vec<QuestRow>> {
    let sql = format!("{QUEST_SELECT} WHERE q.deleted_at IS NOT NULL ORDER BY q.deleted_at DESC");
    let quests = sqlx::query_as::<_, QuestRow>(&sql).fetch_all(pool).await?;
    Ok(quests)
}

pub async fn get(pool: &SqlitePool, id: i64) -> AppResult<QuestDetail> {
    let quest = fetch_by_id(pool, id).await?;
    let parent = fetch_parent(pool, &quest).await?;
    let (children, prerequisites, position) = fetch_relations(pool, id).await?;
    // DEV-070: 후속 (이 quest 를 선행으로 갖는 quest 들).
    let successors = fetch_successors(pool, id).await?;
    // DEV-068: tag 들 — quest_tags 캐시 (file frontmatter sync 됨).
    let tags = fetch_quest_tags(pool, id).await?;
    Ok(QuestDetail {
        quest,
        parent,
        children,
        prerequisites,
        successors,
        tags,
        // DEV-156: 첨부 목록은 sidecar 파일 진리원이라 Store 가 필요 — 여기선 빈
        // 채로 두고, Store 를 가진 호출 계층(GUI 커맨드 등)에서 채운다.
        attachments: Vec::new(),
        position,
        version: 0,
    })
}

/// DEV-068: 본 quest 의 tag 목록. quest_tags 캐시 read.
pub async fn fetch_quest_tags(pool: &SqlitePool, id: i64) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar::<_, String>(
        "SELECT tag FROM quest_tags WHERE quest_id = ? ORDER BY tag",
    )
    .bind(id)
    .fetch_all(pool)
    .await?)
}

/// DEV-047: 부모 quest 한 row 조회 (있으면). parent_quest_id 가 None / 부모
/// soft-deleted 면 None.
async fn fetch_parent(pool: &SqlitePool, q: &QuestRow) -> AppResult<Option<QuestRow>> {
    let Some(pid) = q.parent_quest_id else {
        return Ok(None);
    };
    let sql = format!("{QUEST_SELECT} WHERE q.id = ? AND q.deleted_at IS NULL");
    Ok(sqlx::query_as::<_, QuestRow>(&sql)
        .bind(pid)
        .fetch_optional(pool)
        .await?)
}

pub async fn get_by_slug(pool: &SqlitePool, slug: &str) -> AppResult<QuestDetail> {
    let (prefix, num_str) = slug
        .split_once('-')
        .ok_or_else(|| AppError::BadRequest(format!("invalid quest id: {slug}")))?;

    let number: i64 = num_str
        .parse()
        .map_err(|_| AppError::BadRequest(format!("invalid quest number: {num_str}")))?;

    let sql =
        format!("{QUEST_SELECT} WHERE q.deleted_at IS NULL AND qt.prefix = ? AND q.number = ?");
    let quest = sqlx::query_as::<_, QuestRow>(&sql)
        .bind(prefix.to_uppercase())
        .bind(number)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("quest {slug} not found")))?;

    let id = quest.id;
    let parent = fetch_parent(pool, &quest).await?;
    let (children, prerequisites, position) = fetch_relations(pool, id).await?;
    let successors = fetch_successors(pool, id).await?;
    let tags = fetch_quest_tags(pool, id).await?;

    Ok(QuestDetail {
        quest,
        parent,
        children,
        prerequisites,
        successors,
        tags,
        // DEV-156: 첨부 목록은 sidecar 파일 진리원이라 Store 가 필요 — 여기선 빈
        // 채로 두고, Store 를 가진 호출 계층(GUI 커맨드 등)에서 채운다.
        attachments: Vec::new(),
        position,
        version: 0,
    })
}

/// DEV-070: 본 quest 를 선행으로 가지는 alive quest 들.
/// `quest_dependencies (quest_id, prerequisite_id)` 에서 prerequisite_id = id
/// 인 row 의 quest_id 들. 사이클은 BFS 검증으로 막혀 있어 self / 조상 안 들어옴.
pub async fn fetch_successors(pool: &SqlitePool, id: i64) -> AppResult<Vec<QuestRow>> {
    let sql = format!(
        "{QUEST_SELECT}
         JOIN quest_dependencies dep ON q.id = dep.quest_id
         WHERE q.deleted_at IS NULL AND dep.prerequisite_id = ? ORDER BY q.id"
    );
    Ok(sqlx::query_as::<_, QuestRow>(&sql)
        .bind(id)
        .fetch_all(pool)
        .await?)
}

pub async fn list_positions(pool: &SqlitePool) -> AppResult<Vec<QuestPosition>> {
    // soft-deleted quest 의 position 은 응답에서 제외 — frontend 가 stale 노드를 그리지 않도록
    // DEV-049: quest_slug 도 함께 SELECT.
    let positions = sqlx::query_as::<_, QuestPosition>(
        "SELECT p.quest_id, p.quest_slug, p.x, p.y
         FROM quest_positions p
         JOIN quests q ON q.id = p.quest_id
         WHERE q.deleted_at IS NULL",
    )
    .fetch_all(pool)
    .await?;
    Ok(positions)
}

/// DEV-013: quest 의 변경 이력 (최신 → 과거 순).
pub async fn list_history(pool: &SqlitePool, quest_id: i64) -> AppResult<Vec<QuestHistoryEntry>> {
    // DEV-049: quest_slug 도 SELECT — stable identifier 노출.
    let rows = sqlx::query_as::<_, QuestHistoryEntry>(
        "SELECT id, quest_id, quest_slug, ts, op, old_value, new_value, actor
         FROM quest_history WHERE quest_id = ? ORDER BY ts DESC, id DESC",
    )
    .bind(quest_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn list_dependencies(pool: &SqlitePool) -> AppResult<Vec<QuestDependency>> {
    // 양 끝 quest 가 모두 alive 인 dependency 만
    let deps = sqlx::query_as::<_, QuestDependency>(
        "SELECT d.quest_id, d.prerequisite_id
         FROM quest_dependencies d
         JOIN quests q1 ON q1.id = d.quest_id
         JOIN quests q2 ON q2.id = d.prerequisite_id
         WHERE q1.deleted_at IS NULL AND q2.deleted_at IS NULL",
    )
    .fetch_all(pool)
    .await?;
    Ok(deps)
}

// ─────────────────────── 변경 ───────────────────────

pub async fn create(pool: &SqlitePool, body: CreateQuestRequest) -> AppResult<QuestRow> {
    create_after(pool, body, 0).await
}

/// BUG-389: `file_floor` = 파일에서 본 그 타입의 마지막 번호. 번호는 이것보다 뒤에서 준다 — 캐시가 뒤처져도
/// (git pull · `index.db` 없음) 있는 파일의 번호를 다시 주면 그 파일을 덮어쓴다.
pub async fn create_after(
    pool: &SqlitePool,
    body: CreateQuestRequest,
    file_floor: i64,
) -> AppResult<QuestRow> {
    // parent_quest_id 지정 시 부모가 alive 한지 검증
    if let Some(pid) = body.parent_quest_id {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM quests WHERE id = ? AND deleted_at IS NULL)",
        )
        .bind(pid)
        .fetch_one(pool)
        .await?;
        if !exists {
            return Err(AppError::BadRequest(format!(
                "parent quest {pid} not found"
            )));
        }
    }

    let mut tx = crate::db::begin_write(pool).await?;

    // DEV-048: API 가 status_slug 전용 → 내부에서 id 로 resolve.
    let status_id: i64 = sqlx::query_scalar("SELECT id FROM quest_statuses WHERE slug = ?")
        .bind(&body.status_slug)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            AppError::BadRequest(format!("unknown status slug: '{}'", body.status_slug))
        })?;

    // 외부 편집 / git pull 로 .guild/quests 에 새 .md 가 직접 들어와도 counter
    // 가 안 올라가는 경우 (BUG: UNIQUE 충돌) self-heal — counter 가 실제 max(number)
    // 보다 뒤떨어졌으면 그 max 로 끌어올린 뒤 +1. `.guild/types/<P>.toml` 의
    // last_number 파일 sync 는 별도 (admin reindex / check-counters 로).
    sqlx::query(
        "UPDATE quest_counters
            SET last_number = MAX(
                last_number,
                ?,
                COALESCE((SELECT MAX(number) FROM quests WHERE quest_type_id = ?), 0)
            )
          WHERE quest_type_id = ?",
    )
    .bind(file_floor)
    .bind(body.quest_type_id)
    .bind(body.quest_type_id)
    .execute(&mut *tx)
    .await?;

    let number = sqlx::query_scalar::<_, i64>(
        "UPDATE quest_counters SET last_number = last_number + 1
         WHERE quest_type_id = ? RETURNING last_number",
    )
    .bind(body.quest_type_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::BadRequest("invalid quest_type_id".to_string()))?;

    // DEV-041: 로컬 시각 + TZ offset 으로 명시 bind.
    let now = crate::time::now_local_iso8601();
    let id = sqlx::query_scalar::<_, i64>(
        "INSERT INTO quests (quest_type_id, number, title, description, status_id, urgency, parent_quest_id, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(body.quest_type_id)
    .bind(number)
    .bind(&body.title)
    .bind(&body.description)
    .bind(status_id)
    .bind(body.urgency.unwrap_or(3))
    .bind(body.parent_quest_id)
    .bind(&now)
    .bind(&now)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    fetch_by_id(pool, id).await
}

pub async fn update(pool: &SqlitePool, id: i64, body: UpdateQuestRequest) -> AppResult<QuestRow> {
    fetch_by_id(pool, id).await?;

    let now = crate::time::now_local_iso8601();
    if let Some(title) = &body.title {
        sqlx::query("UPDATE quests SET title = ?, updated_at = ? WHERE id = ?")
            .bind(title)
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
    }
    if body.description.is_some() {
        sqlx::query("UPDATE quests SET description = ?, updated_at = ? WHERE id = ?")
            .bind(&body.description)
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
    }
    if let Some(urgency) = body.urgency {
        sqlx::query("UPDATE quests SET urgency = ?, updated_at = ? WHERE id = ?")
            .bind(urgency)
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
    }

    fetch_by_id(pool, id).await
}

// ─────────────────── DEV-076: 기한 변경 ───────────────────

/// 희망 / 필수 기한 변경.
///
/// 각 필드는 `Some(Some("YYYY-MM-DD"))` = 설정, `Some(None)` = 해제,
/// `None` = 변경 없음. 빈 문자열은 None 으로 정규화.
///
/// 날짜 형식 (YYYY-MM-DD) 은 가벼운 길이/숫자 검증만 — strict 파싱 X.
/// 잘못된 형식은 GUI / CLI 가 사전 차단.
pub async fn set_due_dates(
    pool: &SqlitePool,
    id: i64,
    desired_due: Option<Option<String>>,
    required_due: Option<Option<String>>,
) -> AppResult<QuestRow> {
    fetch_by_id(pool, id).await?;
    fn normalize(o: Option<String>) -> Option<String> {
        o.and_then(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        })
    }
    fn validate(o: &Option<String>, field: &str) -> AppResult<()> {
        let Some(s) = o else {
            return Ok(());
        };
        // YYYY-MM-DD: 10자, 4-2-2 숫자/대시.
        if s.len() != 10 || s.as_bytes()[4] != b'-' || s.as_bytes()[7] != b'-' {
            return Err(AppError::BadRequest(crate::tf!(
                "{field}: 'YYYY-MM-DD' 형식이어야 합니다 (got: {s:?})",
                "{field}: must be 'YYYY-MM-DD' (got: {s:?})"
            )));
        }
        for (i, b) in s.as_bytes().iter().enumerate() {
            if i == 4 || i == 7 {
                continue;
            }
            if !b.is_ascii_digit() {
                return Err(AppError::BadRequest(crate::tf!(
                    "{field}: 'YYYY-MM-DD' 형식이어야 합니다 (got: {s:?})",
                    "{field}: must be 'YYYY-MM-DD' (got: {s:?})"
                )));
            }
        }
        Ok(())
    }

    let now = crate::time::now_local_iso8601();
    if let Some(desired) = desired_due {
        let v = normalize(desired);
        validate(&v, "desired_due")?;
        sqlx::query("UPDATE quests SET desired_due = ?, updated_at = ? WHERE id = ?")
            .bind(v.as_deref())
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
    }
    if let Some(required) = required_due {
        let v = normalize(required);
        validate(&v, "required_due")?;
        sqlx::query("UPDATE quests SET required_due = ?, updated_at = ? WHERE id = ?")
            .bind(v.as_deref())
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
    }
    fetch_by_id(pool, id).await
}

pub async fn change_parent(
    pool: &SqlitePool,
    id: i64,
    body: ChangeParentRequest,
) -> AppResult<QuestRow> {
    fetch_by_id(pool, id).await?;

    if let Some(new_pid) = body.parent_quest_id {
        if new_pid == id {
            return Err(AppError::BadRequest(
                "a quest cannot be its own parent".to_string(),
            ));
        }
        // 새 부모가 자기 자신의 자손이면 사이클
        if is_descendant_of(pool, new_pid, id).await? {
            return Err(AppError::BadRequest(
                "would create a parent cycle".to_string(),
            ));
        }
        // 상호 배제: 이 퀘스트가 새 부모의 직접 선행이면 sub 으로 들어갈 수 없음.
        let already_prereq: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM quest_dependencies
                            WHERE quest_id = ? AND prerequisite_id = ?)",
        )
        .bind(new_pid)
        .bind(id)
        .fetch_one(pool)
        .await?;
        if already_prereq {
            return Err(AppError::BadRequest(
                "this quest is already a prerequisite of the target — cannot also be its sub-quest"
                    .to_string(),
            ));
        }
    }

    let now = crate::time::now_local_iso8601();
    sqlx::query("UPDATE quests SET parent_quest_id = ?, updated_at = ? WHERE id = ?")
        .bind(body.parent_quest_id)
        .bind(&now)
        .bind(id)
        .execute(pool)
        .await?;

    fetch_by_id(pool, id).await
}

/// DEV-055: quest 의 type 변경 — slug 바뀜. 호출자 (ops::change_quest_type)
/// 가 파일 rename + history INSERT + related quest 파일 갱신을 책임.
///
/// 반환: (변경된 quest row, old_slug, new_slug). 같은 type 이면 old/new 동일.
pub async fn change_type(
    pool: &SqlitePool,
    id: i64,
    new_type_prefix: &str,
) -> AppResult<(QuestRow, String, String)> {
    change_type_after(pool, id, new_type_prefix, 0).await
}

/// BUG-389: `file_floor` 는 [`create_after`] 와 같다 — 새 타입에서 파일에 있는 번호를 다시 주지 않는다.
pub async fn change_type_after(
    pool: &SqlitePool,
    id: i64,
    new_type_prefix: &str,
    file_floor: i64,
) -> AppResult<(QuestRow, String, String)> {
    let old = fetch_by_id(pool, id).await?;
    let old_slug = old.quest_id.clone();

    // 같은 type 이면 NoOp.
    if old.type_prefix.eq_ignore_ascii_case(new_type_prefix) {
        return Ok((old, old_slug.clone(), old_slug));
    }

    let new_type_id: i64 =
        sqlx::query_scalar("SELECT id FROM quest_types WHERE UPPER(prefix) = UPPER(?)")
            .bind(new_type_prefix)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| {
                AppError::BadRequest(format!("unknown type prefix: '{new_type_prefix}'"))
            })?;

    let mut tx = crate::db::begin_write(pool).await?;

    // counter self-heal (BUG-counter-self-heal 와 동일 패턴) — 외부 편집으로
    // counter 가 실제 max 보다 뒤떨어졌어도 안전.
    sqlx::query(
        "UPDATE quest_counters
            SET last_number = MAX(
                last_number,
                ?,
                COALESCE((SELECT MAX(number) FROM quests WHERE quest_type_id = ?), 0)
            )
          WHERE quest_type_id = ?",
    )
    .bind(file_floor)
    .bind(new_type_id)
    .bind(new_type_id)
    .execute(&mut *tx)
    .await?;

    // 새 number 부여 — target type counter +1.
    let new_number: i64 = sqlx::query_scalar(
        "UPDATE quest_counters SET last_number = last_number + 1
         WHERE quest_type_id = ? RETURNING last_number",
    )
    .bind(new_type_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        AppError::Internal(anyhow::anyhow!(
            "target type 의 counter row 없음: {new_type_prefix}"
        ))
    })?;

    let now = crate::time::now_local_iso8601();
    sqlx::query("UPDATE quests SET quest_type_id = ?, number = ?, updated_at = ? WHERE id = ?")
        .bind(new_type_id)
        .bind(new_number)
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await?;

    // DEV-049: quest_history / quest_positions 의 quest_slug cascade.
    // 새 slug 는 type 의 prefix + zero-padded number — sql 안에서 직접 compose.
    sqlx::query(
        "UPDATE quest_history
            SET quest_slug = (
                SELECT qt.prefix || '-' || printf('%03d', q.number)
                  FROM quests q JOIN quest_types qt ON qt.id = q.quest_type_id
                 WHERE q.id = ?
            )
          WHERE quest_id = ?",
    )
    .bind(id)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE quest_positions
            SET quest_slug = (
                SELECT qt.prefix || '-' || printf('%03d', q.number)
                  FROM quests q JOIN quest_types qt ON qt.id = q.quest_type_id
                 WHERE q.id = ?
            )
          WHERE quest_id = ?",
    )
    .bind(id)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    let updated = fetch_by_id(pool, id).await?;
    let new_slug = updated.quest_id.clone();
    Ok((updated, old_slug, new_slug))
}

pub async fn change_status(
    pool: &SqlitePool,
    id: i64,
    body: ChangeStatusRequest,
) -> AppResult<QuestRow> {
    // DEV-048: slug → id resolve.
    let status_id: i64 = sqlx::query_scalar("SELECT id FROM quest_statuses WHERE slug = ?")
        .bind(&body.status_slug)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            AppError::BadRequest(format!("unknown status slug: '{}'", body.status_slug))
        })?;

    let now = crate::time::now_local_iso8601();
    // REQ-003: `deleted_at IS NULL` 이 빠져 있었다. soft-deleted 행도 실존하므로
    // UPDATE 가 1행을 고쳐 `rows == 0` 검사를 통과하고, 그 뒤 `fetch_by_id`
    // (이쪽은 필터가 있다)가 NotFound 를 냈다 — **삭제된 퀘스트의 status 와
    // updated_at 이 실제로 바뀐 뒤 호출자에겐 "없음" 이라고 답하는** 상태였다.
    // 형제 메서드(update / set_due_dates / change_parent)는 전부 먼저
    // fetch_by_id 를 하므로 이 함수만 예외였다.
    let rows = sqlx::query(
        "UPDATE quests SET status_id = ?, updated_at = ? WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(status_id)
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?
    .rows_affected();

    if rows == 0 {
        return Err(AppError::NotFound(format!("quest {id} not found")));
    }

    fetch_by_id(pool, id).await
}

/// 본 퀘스트 soft delete. `cascade_ids` 가 있으면 해당 직계 자식도 같이 soft delete,
/// 그 외 alive 직계 자식은 parent_quest_id = NULL 로 분리.
pub async fn delete(pool: &SqlitePool, id: i64, cascade_ids: &[i64]) -> AppResult<()> {
    if cascade_ids.len() > 100 {
        return Err(AppError::BadRequest(
            "too many cascade ids (max 100)".to_string(),
        ));
    }

    let mut tx = crate::db::begin_write(pool).await?;

    // cascade 로 명시된 ID 들이 실제 alive 직계 자식인지 검증
    for cid in cascade_ids {
        let is_child: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM quests WHERE id = ? AND parent_quest_id = ? AND deleted_at IS NULL)",
        )
        .bind(cid)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if !is_child {
            return Err(AppError::BadRequest(format!(
                "quest {cid} is not a direct child of {id}"
            )));
        }
    }

    let now = crate::time::now_local_iso8601();

    // cascade 안 한 alive 직계 자식들 → parent_quest_id = NULL (분리)
    let cascade_filter = if cascade_ids.is_empty() {
        String::new()
    } else {
        format!(
            " AND id NOT IN ({})",
            cascade_ids
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",")
        )
    };
    sqlx::query(&format!(
        "UPDATE quests SET parent_quest_id = NULL, updated_at = ?
         WHERE parent_quest_id = ? AND deleted_at IS NULL{cascade_filter}"
    ))
    .bind(&now)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    // 명시된 자식들 soft delete
    for cid in cascade_ids {
        sqlx::query(
            "UPDATE quests SET deleted_at = ?, updated_at = ?
             WHERE id = ? AND deleted_at IS NULL",
        )
        .bind(&now)
        .bind(&now)
        .bind(cid)
        .execute(&mut *tx)
        .await?;
    }

    // 본 퀘스트 soft delete
    let rows = sqlx::query(
        "UPDATE quests SET deleted_at = ?, updated_at = ?
         WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(&now)
    .bind(&now)
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    if rows == 0 {
        return Err(AppError::NotFound(format!("quest {id} not found")));
    }

    tx.commit().await?;
    Ok(())
}

pub async fn restore(pool: &SqlitePool, id: i64) -> AppResult<QuestRow> {
    let now = crate::time::now_local_iso8601();
    let rows = sqlx::query(
        "UPDATE quests SET deleted_at = NULL, updated_at = ?
         WHERE id = ? AND deleted_at IS NOT NULL",
    )
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?
    .rows_affected();

    if rows == 0 {
        return Err(AppError::NotFound(format!(
            "quest {id} is not deleted (or does not exist)"
        )));
    }
    fetch_by_id(pool, id).await
}

pub async fn add_prerequisite(
    pool: &SqlitePool,
    id: i64,
    body: AddPrerequisiteRequest,
) -> AppResult<()> {
    if id == body.prerequisite_id {
        return Err(AppError::BadRequest(
            "a quest cannot be its own prerequisite".to_string(),
        ));
    }
    // 둘 다 존재 검증
    let target = fetch_by_id(pool, id).await?;
    let prereq = fetch_by_id(pool, body.prerequisite_id).await?;

    // 상호 배제: 후보가 이미 이 퀘스트의 직접 자식이면 prereq 로 추가 불가
    if prereq.parent_quest_id == Some(id) {
        return Err(AppError::BadRequest(
            "target is already a sub-quest — cannot also be a prerequisite".to_string(),
        ));
    }
    // 직계 부모는 prereq 로 추가 불가 — 부모-자식 관계는 의존(선행) 관계와 별개.
    if target.parent_quest_id == Some(prereq.id) {
        return Err(AppError::BadRequest(
            "parent quest cannot be added as a prerequisite".to_string(),
        ));
    }

    // 사이클 방지: prereq의 선행 체인에 id가 있으면 사이클
    if has_prerequisite_path(pool, body.prerequisite_id, id).await? {
        return Err(AppError::BadRequest(
            "would create a dependency cycle".to_string(),
        ));
    }

    sqlx::query(
        "INSERT OR IGNORE INTO quest_dependencies (quest_id, prerequisite_id) VALUES (?, ?)",
    )
    .bind(id)
    .bind(body.prerequisite_id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn remove_prerequisite(pool: &SqlitePool, id: i64, prereq_id: i64) -> AppResult<()> {
    sqlx::query("DELETE FROM quest_dependencies WHERE quest_id = ? AND prerequisite_id = ?")
        .bind(id)
        .bind(prereq_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn list_candidates(
    pool: &SqlitePool,
    id: i64,
    relation: &str,
) -> AppResult<Vec<QuestRow>> {
    let target = fetch_by_id(pool, id).await?;
    // DEV-277: 예전엔 `q.id DESC`(= 생성 역순)였다. "연관 퀘스트를 고르는"
    // 맥락에서는 방금 만든 것보다 **최근에 손댄 것**을 먼저 보여주는 편이
    // 맞다(사용자 결정) — 오래된 퀘스트를 연결하려고 긴 목록을 뒤지는 일이
    // 줄어든다. 검색어를 치면 어차피 필터되므로 이 정렬은 "검색 전 첫 화면"
    // 의 유용성을 좌우한다. id 는 안정 정렬용 tiebreaker.
    let all = sqlx::query_as::<_, QuestRow>(&format!(
        "{QUEST_SELECT} WHERE q.deleted_at IS NULL ORDER BY q.updated_at DESC, q.id DESC"
    ))
    .fetch_all(pool)
    .await?;

    let direct_prereqs: HashSet<i64> =
        sqlx::query_scalar("SELECT prerequisite_id FROM quest_dependencies WHERE quest_id = ?")
            .bind(id)
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect();

    let direct_subs: HashSet<i64> = sqlx::query_scalar(
        "SELECT id FROM quests WHERE parent_quest_id = ? AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    let mut result = Vec::new();
    match relation {
        "parent" => {
            for c in all {
                if c.id == id {
                    continue;
                }
                if is_descendant_of(pool, c.id, id).await? {
                    continue;
                }
                result.push(c);
            }
        }
        "sub" => {
            for c in all {
                if c.id == id {
                    continue;
                }
                if c.parent_quest_id.is_some() {
                    continue;
                }
                if direct_prereqs.contains(&c.id) {
                    continue;
                }
                if is_descendant_of(pool, id, c.id).await? {
                    continue;
                }
                result.push(c);
            }
        }
        "prereq" => {
            for c in all {
                if c.id == id {
                    continue;
                }
                if direct_subs.contains(&c.id) {
                    continue;
                }
                if target.parent_quest_id == Some(c.id) {
                    continue;
                }
                if has_prerequisite_path(pool, c.id, id).await? {
                    continue;
                }
                result.push(c);
            }
        }
        // DEV-124: successors — `id` 가 candidate 의 prereq 로 추가될 수 있는
        // quest 들. prereq 의 mirror — has_prerequisite_path(id, c.id) 가 false.
        // 또한 candidate 가 id 의 직계 sub / parent 면 그 관계가 본질이지
        // prereq 관계가 아니라 제외 (prereq 와 같은 정책).
        "succ" => {
            // direct successors — `id` 를 prereq 로 이미 가진 quest 들.
            let direct_succs: HashSet<i64> = sqlx::query_scalar(
                "SELECT quest_id FROM quest_dependencies WHERE prerequisite_id = ?",
            )
            .bind(id)
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect();
            for c in all {
                if c.id == id {
                    continue;
                }
                if direct_succs.contains(&c.id) {
                    continue;
                }
                if direct_subs.contains(&c.id) {
                    continue;
                }
                if c.parent_quest_id == Some(id) {
                    continue;
                }
                // cycle 차단 — id 가 이미 c.id 의 prereq path 위에 있으면 의미 X.
                if has_prerequisite_path(pool, id, c.id).await? {
                    continue;
                }
                result.push(c);
            }
        }
        other => {
            return Err(AppError::BadRequest(format!(
                "invalid relation: {other} (expected parent|sub|prereq|succ)"
            )));
        }
    }

    Ok(result)
}

pub async fn update_position(
    pool: &SqlitePool,
    id: i64,
    body: UpdatePositionRequest,
) -> AppResult<QuestPosition> {
    // DEV-049: quest_slug 도 함께 INSERT — quests.id 재할당 시에도 정상 매핑.
    let slug: String = sqlx::query_scalar(
        "SELECT qt.prefix || '-' || printf('%03d', q.number)
         FROM quests q JOIN quest_types qt ON q.quest_type_id = qt.id
         WHERE q.id = ?",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;

    sqlx::query(
        "INSERT INTO quest_positions (quest_id, quest_slug, x, y) VALUES (?, ?, ?, ?)
         ON CONFLICT(quest_id) DO UPDATE SET x = excluded.x, y = excluded.y, quest_slug = excluded.quest_slug",
    )
    .bind(id)
    .bind(&slug)
    .bind(body.x)
    .bind(body.y)
    .execute(pool)
    .await?;

    Ok(QuestPosition {
        quest_id: id,
        quest_slug: Some(slug),
        x: body.x,
        y: body.y,
    })
}

/// BUG-284: 여러 퀘스트의 위치를 **한 트랜잭션**으로.
///
/// # 왜 필요한가
///
/// 보드는 위치가 저장 안 된 노드를 적재 때마다 규칙으로 **다시 계산**한다. 그
/// 계산은 "누가 자동 배치 대상인가" 에 달려 있어서, 노드 하나를 끌어 옮기면(그
/// 노드가 저장되면) 나머지가 한 칸씩 당겨지거나 아래로 밀렸다. 이건 규칙을 어떻게
/// 짜도 피할 수 없다 — 순서로 계산되는 자리에서 하나를 빼면 뒤가 움직인다. 막는
/// 방법은 나머지를 **고정**하는 것뿐이고, 그러려면 한꺼번에 저장해야 한다.
///
/// 지금 저장은 건별 `PUT` 뿐이라, 수백 노드를 건별로 쏘면 [[BUG-281]] 에서 지적받은
/// 것과 같은 낭비가 된다. 그래서 한 요청 · 한 트랜잭션으로 받는다.
///
/// 한 트랜잭션인 이유: 중간에 실패해서 **일부만** 저장되면, 저장된 것이 기준점이
/// 되어 나머지를 미는 바로 그 상태가 된다.
///
/// 없는 퀘스트 id 는 건너뛴다 — 보드가 들고 있던 목록과 그 사이 지워진 퀘스트가
/// 어긋날 수 있고, 그것 때문에 나머지 전부를 실패시킬 이유는 없다.
pub async fn update_positions(pool: &SqlitePool, items: &[PositionItem]) -> AppResult<usize> {
    if items.is_empty() {
        return Ok(0);
    }
    let mut tx = crate::db::begin_write(pool).await?;
    let mut written = 0usize;
    for it in items {
        let slug: Option<String> = sqlx::query_scalar(
            "SELECT qt.prefix || '-' || printf('%03d', q.number)
             FROM quests q JOIN quest_types qt ON q.quest_type_id = qt.id
             WHERE q.id = ?",
        )
        .bind(it.quest_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(slug) = slug else { continue };
        sqlx::query(
            "INSERT INTO quest_positions (quest_id, quest_slug, x, y) VALUES (?, ?, ?, ?)
             ON CONFLICT(quest_id) DO UPDATE SET x = excluded.x, y = excluded.y, quest_slug = excluded.quest_slug",
        )
        .bind(it.quest_id)
        .bind(&slug)
        .bind(it.x)
        .bind(it.y)
        .execute(&mut *tx)
        .await?;
        written += 1;
    }
    tx.commit().await?;
    Ok(written)
}

// ─────────────────────── 내부 헬퍼 ───────────────────────

/// id 로 alive 한 퀘스트 1건 조회. 없으면 NotFound.
pub async fn fetch_by_id(pool: &SqlitePool, id: i64) -> AppResult<QuestRow> {
    let sql = format!("{QUEST_SELECT} WHERE q.deleted_at IS NULL AND q.id = ?");
    let mut row = sqlx::query_as::<_, QuestRow>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("quest {id} not found")))?;
    // DEV-381: `tags` 는 `#[sqlx(skip)]` 이라 여기서 안 채우면 **비어서 나간다.**
    // 그동안 `list()` 만 채웠고, mutation 은 전부 이 함수를 거쳐 돌아오므로
    // 플러그인 이벤트의 `tags` 가 항상 `[]` 였다 — `quest.tags_changed` 조차
    // 태그를 안 실었다. 인덱스 있는 한 줄 조회라 비용은 무시할 만하다.
    row.tags = fetch_quest_tags(pool, id).await?;
    Ok(row)
}

async fn fetch_relations(
    pool: &SqlitePool,
    id: i64,
) -> AppResult<(Vec<QuestRow>, Vec<QuestRow>, Option<QuestPosition>)> {
    let sub_sql = format!(
        "{QUEST_SELECT} WHERE q.deleted_at IS NULL AND q.parent_quest_id = ? ORDER BY q.id"
    );
    let children = sqlx::query_as::<_, QuestRow>(&sub_sql)
        .bind(id)
        .fetch_all(pool)
        .await?;

    let prereq_sql = format!(
        "{QUEST_SELECT}
         JOIN quest_dependencies dep ON q.id = dep.prerequisite_id
         WHERE q.deleted_at IS NULL AND dep.quest_id = ? ORDER BY q.id"
    );
    let prerequisites = sqlx::query_as::<_, QuestRow>(&prereq_sql)
        .bind(id)
        .fetch_all(pool)
        .await?;

    let position = sqlx::query_as::<_, QuestPosition>(
        "SELECT quest_id, quest_slug, x, y FROM quest_positions WHERE quest_id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;

    Ok((children, prerequisites, position))
}

/// `quest_id` 가 `ancestor_id` 의 자손인지 (parent_quest_id 체인 BFS).
/// `quest_id == ancestor_id` 이면 true.
async fn is_descendant_of(pool: &SqlitePool, quest_id: i64, ancestor_id: i64) -> AppResult<bool> {
    let mut current = Some(quest_id);
    let mut visited: HashSet<i64> = HashSet::new();
    while let Some(cid) = current {
        if !visited.insert(cid) {
            // 데이터 오염 사이클. 더 이상 진행 불가.
            break;
        }
        if cid == ancestor_id {
            return Ok(true);
        }
        let parent: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT parent_quest_id FROM quests WHERE id = ? AND deleted_at IS NULL",
        )
        .bind(cid)
        .fetch_optional(pool)
        .await?;
        current = parent.flatten();
    }
    Ok(false)
}

/// `quest_id` 의 선행 체인(transitively) 에 `target_id` 가 포함되는지 BFS.
async fn has_prerequisite_path(
    pool: &SqlitePool,
    quest_id: i64,
    target_id: i64,
) -> AppResult<bool> {
    let mut to_visit = vec![quest_id];
    let mut visited: HashSet<i64> = HashSet::new();
    while let Some(cid) = to_visit.pop() {
        if !visited.insert(cid) {
            continue;
        }
        if cid == target_id {
            return Ok(true);
        }
        let prereqs: Vec<i64> =
            sqlx::query_scalar("SELECT prerequisite_id FROM quest_dependencies WHERE quest_id = ?")
                .bind(cid)
                .fetch_all(pool)
                .await?;
        to_visit.extend(prereqs);
    }
    Ok(false)
}

// ─────────────────────── tests ───────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::CreateQuestRequest;
    use crate::store::Store;

    fn fresh_tmp(label: &str) -> std::path::PathBuf {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p =
            std::env::temp_dir().join(format!("og-svc-quests-{label}-{ns}-{}", crate::test_seq()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    async fn fresh_store(label: &str) -> (std::path::PathBuf, Store) {
        let dir = fresh_tmp(label);
        crate::repo::seed_guild_dir(&dir).unwrap();
        let store = Store::open(&dir).await.unwrap();
        crate::reindex::reindex(&store).await.unwrap();
        (dir, store)
    }

    async fn make_quest(store: &Store) -> i64 {
        let q = create(
            &store.index_pool,
            CreateQuestRequest {
                quest_type_id: 1, // DEV (seed)
                title: "t".into(),
                description: None,
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        )
        .await
        .unwrap();
        q.id
    }

    /// REQ-027 후속(admin "cli는?"): 목록에 **태그 필터**. 여러 개면 모두 가진 것만(AND) —
    /// 화면의 태그 줄과 같은 규칙이라야 CLI 와 앱이 같은 목록을 낸다.
    ///
    /// 바인딩 순서도 여기서 지킨다: SQL 에서 태그 조건은 날짜 뒤에 붙는다. 순서가 어긋나면
    /// 날짜 자리에 태그가 들어가 **조용히 엉뚱한 결과**가 나온다.
    #[tokio::test]
    async fn list_filters_by_tag_and_requires_all_of_them() {
        let (dir, store) = fresh_store("tag-filter").await;
        let a = make_quest(&store).await;
        let b = make_quest(&store).await;
        crate::ops::quests::set_quest_tags(&store, a, vec!["api".into(), "backend".into()])
            .await
            .unwrap();
        crate::ops::quests::set_quest_tags(&store, b, vec!["backend".into()])
            .await
            .unwrap();

        let ids = |q: &ListQuery| {
            let pool = store.index_pool.clone();
            let q = q.clone();
            async move {
                let mut v: Vec<i64> = list(&pool, &q)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|r| r.id)
                    .collect();
                v.sort();
                v
            }
        };

        let one = ListQuery {
            tag: Some("backend".into()),
            ..Default::default()
        };
        let mut both_ids = vec![a, b];
        both_ids.sort();
        assert_eq!(ids(&one).await, both_ids);

        // 둘 다 가진 것만.
        let both = ListQuery {
            tag: Some("api,backend".into()),
            ..Default::default()
        };
        assert_eq!(ids(&both).await, vec![a]);

        // 없는 태그는 빈 목록.
        let none = ListQuery {
            tag: Some("없는태그".into()),
            ..Default::default()
        };
        assert!(ids(&none).await.is_empty());

        // 날짜와 함께 써도 어긋나지 않는다(바인딩 순서).
        let with_date = ListQuery {
            tag: Some("backend".into()),
            created_after: Some("2000-01-01".into()),
            ..Default::default()
        };
        assert_eq!(ids(&with_date).await.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-369: 부모 조건과 검색을 같이 쓰면 늘 빈 목록이었다 — SQL 은 검색 뒤에 부모 조건을 붙이는데
    /// 값은 부모 id 를 먼저 끼워, 부모 id 가 제목 LIKE 에 들어갔다.
    #[tokio::test]
    async fn child_of_and_search_together_bind_in_sql_order() {
        let (dir, store) = fresh_store("child-search").await;
        let parent = make_quest(&store).await;
        let slug: String = sqlx::query_scalar(
            "SELECT qt.prefix || '-' || printf('%03d', q.number) FROM quests q
             JOIN quest_types qt ON q.quest_type_id = qt.id WHERE q.id = ?",
        )
        .bind(parent)
        .fetch_one(&store.index_pool)
        .await
        .unwrap();
        let child = |title: &'static str| {
            let pool = store.index_pool.clone();
            async move {
                create(
                    &pool,
                    CreateQuestRequest {
                        quest_type_id: 1,
                        title: title.into(),
                        description: None,
                        status_slug: "open".into(),
                        urgency: Some(3),
                        parent_quest_id: Some(parent),
                    },
                )
                .await
                .unwrap()
                .id
            }
        };
        let hit = child("로그인 화면").await;
        let _miss = child("다른 일").await;
        crate::ops::quests::set_quest_tags(&store, hit, vec!["ui".into()])
            .await
            .unwrap();

        let ids = |q: ListQuery| {
            let pool = store.index_pool.clone();
            async move {
                list(&pool, &q)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|r| r.id)
                    .collect::<Vec<_>>()
            }
        };
        let both = ListQuery {
            child_of: Some(slug.clone()),
            search: Some("로그인".into()),
            ..Default::default()
        };
        assert_eq!(ids(both).await, vec![hit]);
        let with_tag = ListQuery {
            child_of: Some(slug),
            search: Some("로그인".into()),
            tag: Some("ui".into()),
            ..Default::default()
        };
        assert_eq!(ids(with_tag).await, vec![hit]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-446: 쿼리 문법이 목록을 거른다 — 키마다, 빼기, 다른 필터와 함께.
    #[tokio::test]
    async fn query_filters_the_list() {
        let (dir, store) = fresh_store("query").await;
        let pool = store.index_pool.clone();
        let a = make_quest(&store).await; // 부모 · 캠페인 · 태그 ui · 지난 기한
        let b = make_quest(&store).await; // a 의 자식 · urgency 1
        let c = make_quest(&store).await; // 끝남 · 지난 기한
        sqlx::query("UPDATE quests SET parent_quest_id = ?, urgency = 1, title = '로그인 화면' WHERE id = ?")
            .bind(a)
            .bind(b)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE quests SET required_due = '2000-01-01' WHERE id IN (?, ?)")
            .bind(a)
            .bind(c)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE quests SET status_id = (SELECT id FROM quest_statuses WHERE slug = 'done') WHERE id = ?")
            .bind(c)
            .execute(&pool)
            .await
            .unwrap();
        // 진행 중 캠페인의 끝 날이 지났으면 b 도 기한이 지난 것이다(유효 기한).
        sqlx::query(
            "INSERT INTO campaigns (id, campaign_slug, title, status, ended_at, created_at, updated_at)
             VALUES (7, 'C-007', 'c', 'active', '2000-02-01', '2026-01-01', '2026-01-01')",
        )
        .execute(&pool)
        .await
        .unwrap();
        for q in [a, b] {
            sqlx::query("INSERT INTO campaign_quests (campaign_id, quest_id) VALUES (7, ?)")
                .bind(q)
                .execute(&pool)
                .await
                .unwrap();
        }
        crate::ops::quests::set_quest_tags(&store, a, vec!["ui".into()])
            .await
            .unwrap();
        let slug_a: String = sqlx::query_scalar(
            "SELECT qt.prefix || '-' || printf('%03d', q.number) FROM quests q
             JOIN quest_types qt ON q.quest_type_id = qt.id WHERE q.id = ?",
        )
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();

        let ids = |text: String, extra: ListQuery| {
            let pool = pool.clone();
            async move {
                let q = ListQuery {
                    q: Some(text),
                    ..extra
                };
                let mut v: Vec<i64> = list(&pool, &q)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|r| r.id)
                    .collect();
                v.sort();
                v
            }
        };
        let d = ListQuery::default;
        assert_eq!(ids("tag:ui".into(), d()).await, vec![a]);
        assert_eq!(ids("-tag:ui".into(), d()).await, vec![b, c]);
        assert_eq!(ids("status:done".into(), d()).await, vec![c]);
        assert_eq!(
            ids("status:any(open, 완료)".into(), d()).await,
            vec![a, b, c]
        );
        // REQ-040: 또는 · 괄호 · 범위 · 정규식(SQLite REGEXP) · title · 와일드카드.
        assert_eq!(ids("tag:ui | status:done".into(), d()).await, vec![a, c]);
        assert_eq!(
            ids("(tag:ui OR urgency:1) -status:done".into(), d()).await,
            vec![a, b]
        );
        assert_eq!(ids("urgency:1..=1".into(), d()).await, vec![b]);
        assert_eq!(ids("/^로그인\\s화/".into(), d()).await, vec![b]);
        assert_eq!(ids("title:/화면$/".into(), d()).await, vec![b]);
        assert_eq!(ids("title:=\"로그인 화면\"".into(), d()).await, vec![b]);
        assert_eq!(ids("title:=로그인".into(), d()).await, Vec::<i64>::new());
        assert_eq!(ids("title:로그인*".into(), d()).await, vec![b]);
        assert_eq!(ids("tag:U*".into(), d()).await, vec![a]);
        // 상태도 다른 글 키처럼 `*` · 정규식을 받는다 — 전에는 조용히 0건이었다.
        assert_eq!(ids("status:do*".into(), d()).await, vec![c]);
        assert_eq!(ids("status:/^DO/".into(), d()).await, vec![c]);
        assert_eq!(ids("tag:/^u/".into(), d()).await, vec![a]);
        assert_eq!(ids("urgency:<=2".into(), d()).await, vec![b]);
        assert_eq!(ids(format!("parent:{slug_a}"), d()).await, vec![b]);
        assert_eq!(ids("parent:none".into(), d()).await, vec![a, c]);
        assert_eq!(ids("campaign:c-7".into(), d()).await, vec![a, b]);
        assert_eq!(ids("campaign:none".into(), d()).await, vec![c]);
        assert_eq!(ids("due:overdue".into(), d()).await, vec![a, b]);
        assert_eq!(ids("due:none".into(), d()).await, Vec::<i64>::new());
        assert_eq!(ids("due:<=2000-01-15".into(), d()).await, vec![a, c]);
        assert_eq!(ids("로그인".into(), d()).await, vec![b]);
        let prefix_a = slug_a.split('-').next().unwrap().to_lowercase();
        assert_eq!(
            ids(format!("-로그인 type:{prefix_a}"), d()).await,
            vec![a, c]
        );
        assert_eq!(
            ids(format!("-type:{prefix_a}"), d()).await,
            Vec::<i64>::new()
        );
        // DEV-448: 마지막 댓글의 날짜 — 댓글은 `updated_at` 을 안 바꾸므로 따로 본다.
        // 날짜는 이 기계 시간대로 재므로, 어느 시간대에서 돌아도 그날이 되게 적는다.
        let off = chrono::Local::now().format("%:z");
        for (qid, ts) in [
            (a, format!("2026-10-01T12:00:00{off}")),
            (a, format!("2026-10-20T12:00:00{off}")),
            (b, format!("2026-09-01T12:00:00{off}")),
        ] {
            sqlx::query(
                "INSERT INTO quest_comments (quest_id, entry_id, ts, author, body)
                 VALUES (?, (SELECT COALESCE(MAX(entry_id), 0) + 1 FROM quest_comments WHERE quest_id = ?), ?, 'x', 'y')",
            )
            .bind(qid)
            .bind(qid)
            .bind(ts)
            .execute(&pool)
            .await
            .unwrap();
        }
        assert_eq!(ids("commented:>=2026-10-15".into(), d()).await, vec![a]);
        assert_eq!(ids("commented:<2026-10-01".into(), d()).await, vec![b]);
        assert_eq!(ids("commented:2026-10-20".into(), d()).await, vec![a]);
        assert_eq!(ids("commented:none".into(), d()).await, vec![c]);
        assert_eq!(ids("-commented:none".into(), d()).await, vec![a, b]);
        // 같은 것을 옵션으로(CLI --commented-after/--before, 서버 ?commented_after=, 앱의 '댓글' 범위).
        assert_eq!(
            ids(
                String::new(),
                ListQuery {
                    commented_after: Some("2026-10-15".into()),
                    ..d()
                }
            )
            .await,
            vec![a]
        );
        assert_eq!(
            ids(
                String::new(),
                ListQuery {
                    commented_before: Some("2026-10-01".into()),
                    ..d()
                }
            )
            .await,
            vec![b]
        );
        // 목록 행에 마지막 댓글 시각이 실린다 — 화면이 거를 때 쓴다.
        let rows = list(&pool, &ListQuery::default()).await.unwrap();
        let last = |id: i64| {
            rows.iter()
                .find(|r| r.id == id)
                .unwrap()
                .last_comment_at
                .clone()
        };
        assert_eq!(
            last(a).as_deref(),
            Some(format!("2026-10-20T12:00:00{off}").as_str())
        );
        assert_eq!(last(c), None);
        // 다른 필터와는 그리고.
        assert_eq!(
            ids(
                "campaign:C-007".into(),
                ListQuery {
                    tag: Some("ui".into()),
                    ..d()
                }
            )
            .await,
            vec![a]
        );
        // 틀린 쿼리는 BadRequest.
        let bad = ListQuery {
            q: Some("stauts:open".into()),
            ..d()
        };
        assert!(matches!(
            list(&pool, &bad).await,
            Err(AppError::BadRequest(_))
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// REQ-039: 기한을 나눠 보는 키 · 번호 · 만든 날 · 고친 날 · 관계 · 토론.
    #[tokio::test]
    async fn created_date_is_the_local_day_whatever_zone_was_written() {
        let (dir, store) = fresh_store("query_local_day").await;
        let a = make_quest(&store).await;
        // 옛 데이터는 UTC 로 적혀 있다 — 앞 10글자가 곧 그날은 아니다.
        let raw = "2020-03-01T20:00:00Z";
        sqlx::query("UPDATE quests SET created_at = ? WHERE id = ?")
            .bind(raw)
            .bind(a)
            .execute(&store.index_pool)
            .await
            .unwrap();
        let local = chrono::DateTime::parse_from_rfc3339(raw)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d")
            .to_string();
        let query = ListQuery {
            q: Some(format!("created:{local}")),
            ..Default::default()
        };
        let rows = list(&store.index_pool, &query).await.unwrap();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![a]);
        // 시각은 적힌 시간대가 달라도 같은 순간으로 잰다 — 20:00Z = 다음 날 05:00+09:00.
        for (time, hit) in [
            ("2020-03-02T04:59+09:00", true),
            ("2020-03-02T05:01+09:00", false),
            ("2020-03-01T19:59:00Z", true),
            ("2020-03-01T20:01:00Z", false),
        ] {
            let query = ListQuery {
                q: Some(format!("created:>={time}")),
                ..Default::default()
            };
            let rows = list(&store.index_pool, &query).await.unwrap();
            assert_eq!(!rows.is_empty(), hit, "{time}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn query_keys_for_dues_ids_dates_links_and_discussions() {
        let (dir, store) = fresh_store("query_keys").await;
        let pool = store.index_pool.clone();
        let a = make_quest(&store).await; // 필수 기한만 지남 · 미해결 토론 · 부모 · 선행
        let b = make_quest(&store).await; // 희망 기한만 지남 · 해결된 토론 · a 의 자식
        let c = make_quest(&store).await; // 캠페인 끝 날만 지남 · a 의 후행
        let run = |sql: &'static str, x: i64, y: i64| {
            let pool = pool.clone();
            async move {
                sqlx::query(sql)
                    .bind(x)
                    .bind(y)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        run("UPDATE quests SET parent_quest_id = ? WHERE id = ?", a, b).await;
        run(
            "INSERT INTO quest_dependencies (quest_id, prerequisite_id) VALUES (?, ?)",
            c,
            a,
        )
        .await;
        // 날짜는 이 기계 시간대로 재므로, 어느 시간대에서 돌아도 그날이 되게 적는다.
        let off = chrono::Local::now().format("%:z");
        sqlx::query(&format!(
            "UPDATE quests SET required_due = '2000-01-01', desired_due = '2999-01-01',
                    created_at = '2020-03-01T10:00:00{off}', updated_at = '2021-03-01T10:00:00{off}'
              WHERE id = ?"
        ))
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE quests SET desired_due = '2000-01-01' WHERE id = ?")
            .bind(b)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO campaigns (id, campaign_slug, title, status, ended_at, created_at, updated_at)
             VALUES (7, 'C-007', 'c', 'active', '2000-02-01', '2026-01-01', '2026-01-01')",
        )
        .execute(&pool)
        .await
        .unwrap();
        run(
            "INSERT INTO campaign_quests (campaign_id, quest_id) VALUES (?, ?)",
            7,
            c,
        )
        .await;
        for (q, entry, discussion, resolved) in [
            (a, 1, 1, 0),
            (a, 2, 1, 1),
            (b, 1, 1, 1),
            (c, 1, 0, 0), // 그냥 댓글은 토론이 아니다
        ] {
            sqlx::query(
                "INSERT INTO quest_comments (quest_id, entry_id, body, discussion, resolved)
                 VALUES (?, ?, 'x', ?, ?)",
            )
            .bind(q)
            .bind(entry)
            .bind(discussion)
            .bind(resolved)
            .execute(&pool)
            .await
            .unwrap();
        }
        let slug = |id: i64| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (String, i64)>(
                    "SELECT qt.prefix, q.number FROM quests q
                      JOIN quest_types qt ON q.quest_type_id = qt.id WHERE q.id = ?",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let ids = |text: String| {
            let pool = pool.clone();
            async move {
                let q = ListQuery {
                    q: Some(text),
                    ..ListQuery::default()
                };
                let mut v: Vec<i64> = list(&pool, &q)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|r| r.id)
                    .collect();
                v.sort();
                v
            }
        };
        let none = Vec::<i64>::new();

        // 기한 — 필수만 · 희망만 · 캠페인만, due 는 필수와 캠페인을 합친다.
        assert_eq!(ids("required_due:overdue".into()).await, vec![a]);
        assert_eq!(ids("desired_due:overdue".into()).await, vec![b]);
        assert_eq!(ids("campaign_end:overdue".into()).await, vec![c]);
        assert_eq!(ids("due:overdue".into()).await, vec![a, c]);
        assert_eq!(ids("required_due:none".into()).await, vec![b, c]);
        assert_eq!(ids("desired_due:2999-01-01".into()).await, vec![a]);
        assert_eq!(ids("campaign_end:none".into()).await, vec![a, b]);
        // 끝난 상태는 overdue 가 아니다.
        sqlx::query("UPDATE quests SET status_id = (SELECT id FROM quest_statuses WHERE slug = 'done') WHERE id = ?")
            .bind(a)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(ids("required_due:overdue".into()).await, none);
        assert_eq!(ids("required_due:<=2000-01-01".into()).await, vec![a]);

        // 번호 — 0 을 안 채워도, 대소문자, 여러 개, 범위, *, 정규식.
        let (p, na) = slug(a).await;
        let (_, nc) = slug(c).await;
        assert_eq!(ids(format!("id:{p}-{na}")).await, vec![a]);
        assert_eq!(
            ids(format!("id:{}-{na:03}", p.to_lowercase())).await,
            vec![a]
        );
        assert_eq!(ids(format!("id:any({p}-{na}, {p}-{nc})")).await, vec![a, c]);
        assert_eq!(ids(format!("id:{p}-{na}..={p}-{nc}")).await, vec![a, b, c]);
        assert_eq!(ids(format!("id:{p}-{na}..{p}-{nc}")).await, vec![a, b]);
        assert_eq!(ids(format!("id:{p}-{nc}..")).await, vec![c]);
        assert_eq!(ids(format!("id:{p}-*")).await, vec![a, b, c]);
        assert_eq!(ids(format!("id:/^{p}-0*{na}$/")).await, vec![a]);
        assert_eq!(ids(format!("-id:{p}-{na}")).await, vec![b, c]);
        assert_eq!(ids("id:NOPE-1".into()).await, none);

        // 만든 날 · 고친 날.
        assert_eq!(ids("created:2020-03-01".into()).await, vec![a]);
        assert_eq!(ids("created:..2021-01-01".into()).await, vec![a]);
        assert_eq!(ids("updated:2021-03-01".into()).await, vec![a]);
        // 시각 — 시간대를 안 적으면 이 기계 시간대.
        let has = async |q: &str| ids(q.into()).await.contains(&a);
        assert!(has("created:>=2020-03-01T09:59").await);
        assert!(!has("created:>=2020-03-01T10:01").await);
        assert!(has("created:2020-03-01T09:00..2020-03-01T11:00:00").await);
        assert_eq!(ids("-updated:2021-03-01".into()).await, vec![b, c]);

        // 관계 — 부모 · 자식, 선행 · 후행은 서로 반대 방향.
        let (sa, sb, sc) = (
            format!("{p}-{na}"),
            format!("{p}-{}", slug(b).await.1),
            format!("{p}-{nc}"),
        );
        assert_eq!(ids(format!("parent:{sa}")).await, vec![b]);
        assert_eq!(ids(format!("child:{sb}")).await, vec![a]);
        assert_eq!(ids("child:none".into()).await, vec![b, c]);
        assert_eq!(ids("-child:none".into()).await, vec![a]);
        assert_eq!(ids(format!("prereq:{sa}")).await, vec![c]);
        assert_eq!(ids(format!("successor:{sc}")).await, vec![a]);
        assert_eq!(ids("prereq:none".into()).await, vec![a, b]);
        assert_eq!(ids("successor:none".into()).await, vec![b, c]);

        // 지운 퀘스트는 관계로 안 친다.
        sqlx::query("UPDATE quests SET deleted_at = '2026-01-01' WHERE id = ?")
            .bind(b)
            .execute(&pool)
            .await
            .unwrap();
        assert!(ids("child:none".into()).await.contains(&a));
        sqlx::query("UPDATE quests SET deleted_at = NULL WHERE id = ?")
            .bind(b)
            .execute(&pool)
            .await
            .unwrap();

        // 토론 — 목록의 아이콘과 같은 뜻.
        assert_eq!(ids("discussion:unresolved".into()).await, vec![a]);
        assert_eq!(ids("discussion:resolved".into()).await, vec![b]);
        assert_eq!(ids("discussion:none".into()).await, vec![c]);

        // 틀린 값은 안내와 함께 오류.
        for bad in [
            "discussion:open",
            "child:아무거나",
            "required_due:곧",
            "id:DEV",
            "id:DEV-1..BUG-9",
            "id:..",
            "created:어제",
            // 시각은 딱 맞을 일이 없어 비교 · 범위로만.
            "created:2020-03-01T10:00",
        ] {
            assert!(crate::query::parse(bad).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ─── BUG-284: 위치 일괄 저장 ───

    /// 여러 위치가 **한 번에** 저장된다. 보드가 자동 배치 노드를 고정할 때 쓴다 —
    /// 건별로 수백 개를 쏘지 않으려고 만들었다.
    #[tokio::test]
    async fn update_positions_writes_all_in_one_call() {
        let (dir, store) = fresh_store("pos-bulk").await;
        let a = make_quest(&store).await;
        let b = make_quest(&store).await;

        let n = update_positions(
            &store.index_pool,
            &[
                PositionItem {
                    quest_id: a,
                    x: 10.0,
                    y: 20.0,
                },
                PositionItem {
                    quest_id: b,
                    x: 30.0,
                    y: 40.0,
                },
            ],
        )
        .await
        .unwrap();
        assert_eq!(n, 2);

        let got = list_positions(&store.index_pool).await.unwrap();
        let find = |id| got.iter().find(|p| p.quest_id == id).map(|p| (p.x, p.y));
        assert_eq!(find(a), Some((10.0, 20.0)));
        assert_eq!(find(b), Some((30.0, 40.0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 없는 퀘스트는 건너뛴다 — 보드가 들고 있던 목록과 그사이 지워진 퀘스트가
    /// 어긋날 수 있고, 그것 때문에 나머지 전부를 실패시킬 이유는 없다.
    #[tokio::test]
    async fn update_positions_skips_missing_quests() {
        let (dir, store) = fresh_store("pos-missing").await;
        let a = make_quest(&store).await;
        let n = update_positions(
            &store.index_pool,
            &[
                PositionItem {
                    quest_id: 999_999,
                    x: 1.0,
                    y: 1.0,
                },
                PositionItem {
                    quest_id: a,
                    x: 5.0,
                    y: 6.0,
                },
            ],
        )
        .await
        .unwrap();
        assert_eq!(n, 1, "없는 것을 건너뛰고 있는 것만 써야 한다");
        let got = list_positions(&store.index_pool).await.unwrap();
        assert!(got.iter().any(|p| p.quest_id == a && p.x == 5.0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 다시 저장하면 덮어쓴다(끌어 옮긴 뒤 다시 고정할 때).
    #[tokio::test]
    async fn update_positions_overwrites() {
        let (dir, store) = fresh_store("pos-over").await;
        let a = make_quest(&store).await;
        update_positions(
            &store.index_pool,
            &[PositionItem {
                quest_id: a,
                x: 1.0,
                y: 1.0,
            }],
        )
        .await
        .unwrap();
        update_positions(
            &store.index_pool,
            &[PositionItem {
                quest_id: a,
                x: 7.0,
                y: 8.0,
            }],
        )
        .await
        .unwrap();
        let got = list_positions(&store.index_pool).await.unwrap();
        let mine: Vec<_> = got.iter().filter(|p| p.quest_id == a).collect();
        assert_eq!(mine.len(), 1, "같은 퀘스트가 두 줄이 됐다");
        assert_eq!((mine[0].x, mine[0].y), (7.0, 8.0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ─── REQ-003: soft-deleted 퀘스트의 상태 변경 ───

    /// 삭제된 퀘스트에 대한 `change_status` 는 NotFound 여야 하고,
    /// **아무것도 바꾸지 않아야 한다.**
    ///
    /// 예전엔 UPDATE 에 `deleted_at IS NULL` 이 없어, 행을 실제로 고친 뒤
    /// `fetch_by_id`(필터 있음)가 NotFound 를 냈다 — 호출자에겐 "없음" 이라고
    /// 답하면서 데이터는 바뀌어 있는 상태.
    #[tokio::test]
    async fn change_status_on_deleted_quest_changes_nothing() {
        let (dir, store) = fresh_store("cs-deleted").await;
        let id = make_quest(&store).await;
        delete(&store.index_pool, id, &[]).await.unwrap();

        // 기준선은 **삭제 직후** 값이다. `delete` 자체가
        // `UPDATE quests SET deleted_at = ?, updated_at = ?` 로 updated_at 을
        // 갱신하므로, 삭제 **전** 값과 비교하면 생성과 삭제가 같은 초에
        // 일어났을 때만 우연히 통과한다(타임스탬프가 초 단위라).
        // 이 테스트가 확인하려는 것은 "delete 가 안 바꿨다" 가 아니라
        // "change_status 가 안 바꿨다" 이므로 기준선이 여기여야 맞다.
        let before = list_deleted(&store.index_pool)
            .await
            .unwrap()
            .into_iter()
            .find(|q| q.id == id)
            .expect("삭제 직후 목록에 있어야 한다");

        let err = change_status(
            &store.index_pool,
            id,
            ChangeStatusRequest {
                status_slug: "done".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, AppError::NotFound(_)),
            "NotFound 여야 한다: {err:?}"
        );

        // 삭제 목록에서 원래 상태 그대로인지 확인 — 조용히 바뀌면 안 된다.
        let deleted = list_deleted(&store.index_pool).await.unwrap();
        let row = deleted
            .iter()
            .find(|q| q.id == id)
            .expect("삭제 목록에 있어야 한다");
        assert_eq!(row.status_id, before.status_id, "status 가 바뀌었다");
        assert_eq!(row.updated_at, before.updated_at, "updated_at 이 바뀌었다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 살아있는 퀘스트는 예전과 동일하게 동작한다(회귀).
    #[tokio::test]
    async fn change_status_on_alive_quest_still_works() {
        let (dir, store) = fresh_store("cs-alive").await;
        let id = make_quest(&store).await;
        let row = change_status(
            &store.index_pool,
            id,
            ChangeStatusRequest {
                status_slug: "done".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(row.status_slug, "done");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ─── DEV-076: set_due_dates ───

    #[tokio::test]
    async fn set_due_dates_sets_both() {
        let (dir, store) = fresh_store("set-both").await;
        let id = make_quest(&store).await;
        let q = set_due_dates(
            &store.index_pool,
            id,
            Some(Some("2026-06-01".into())),
            Some(Some("2026-06-15".into())),
        )
        .await
        .unwrap();
        assert_eq!(q.desired_due.as_deref(), Some("2026-06-01"));
        assert_eq!(q.required_due.as_deref(), Some("2026-06-15"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn set_due_dates_clear_via_some_none() {
        let (dir, store) = fresh_store("set-clear").await;
        let id = make_quest(&store).await;
        set_due_dates(&store.index_pool, id, Some(Some("2026-06-01".into())), None)
            .await
            .unwrap();
        // 이제 None 으로 해제.
        let q = set_due_dates(&store.index_pool, id, Some(None), None)
            .await
            .unwrap();
        assert!(q.desired_due.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn set_due_dates_outer_none_is_noop() {
        let (dir, store) = fresh_store("set-noop").await;
        let id = make_quest(&store).await;
        set_due_dates(
            &store.index_pool,
            id,
            Some(Some("2026-06-01".into())),
            Some(Some("2026-06-15".into())),
        )
        .await
        .unwrap();
        // outer None = 변경 없음 — 기존값 보존.
        let q = set_due_dates(&store.index_pool, id, None, None)
            .await
            .unwrap();
        assert_eq!(q.desired_due.as_deref(), Some("2026-06-01"));
        assert_eq!(q.required_due.as_deref(), Some("2026-06-15"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn set_due_dates_empty_string_normalized_to_none() {
        let (dir, store) = fresh_store("set-empty").await;
        let id = make_quest(&store).await;
        let q = set_due_dates(
            &store.index_pool,
            id,
            Some(Some("   ".into())),
            Some(Some("".into())),
        )
        .await
        .unwrap();
        assert!(q.desired_due.is_none());
        assert!(q.required_due.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn set_due_dates_rejects_bad_format() {
        let (dir, store) = fresh_store("set-bad").await;
        let id = make_quest(&store).await;
        for bad in &[
            "bad-date",
            "2026/06/15",
            "2026-6-15",
            "26-06-15",
            "2026-13-45-extra",
        ] {
            let err = set_due_dates(&store.index_pool, id, Some(Some((*bad).into())), None)
                .await
                .unwrap_err();
            assert!(
                matches!(err, AppError::BadRequest(_)),
                "expected BadRequest for {bad:?}, got {err:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn set_due_dates_missing_quest_id_is_not_found() {
        let (dir, store) = fresh_store("set-missing").await;
        let err = set_due_dates(
            &store.index_pool,
            999_999,
            Some(Some("2026-06-15".into())),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, AppError::NotFound(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ─── BUG-034: earliest_campaign_due 계산 (QUEST_SELECT subquery) ───
    //
    // 캠페인 연결 안 된 퀘스트는 None — 계산 식 정확성만 빠르게 확인.
    // 캠페인 연결 케이스는 server/ops 통합 테스트가 필요하므로 여기선 생략.

    #[tokio::test]
    async fn earliest_campaign_due_is_none_for_unlinked_quest() {
        let (dir, store) = fresh_store("ecd-unlinked").await;
        let id = make_quest(&store).await;
        let q = fetch_by_id(&store.index_pool, id).await.unwrap();
        assert!(
            q.earliest_campaign_due.is_none(),
            "unlinked quest 의 earliest_campaign_due 는 None 이어야 함"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ─── DEV-070: successors ───

    /// 후속 quest 없으면 빈 vec.
    #[tokio::test]
    async fn successors_empty_when_no_dependent() {
        let (dir, store) = fresh_store("succ-empty").await;
        let id = make_quest(&store).await;
        let succ = fetch_successors(&store.index_pool, id).await.unwrap();
        assert!(succ.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A 가 B 의 선행이면 B 는 A 의 후속.
    #[tokio::test]
    async fn successor_contains_dependent_quest() {
        let (dir, store) = fresh_store("succ-one").await;
        let a = make_quest(&store).await;
        let b = make_quest(&store).await;
        crate::ops::add_prerequisite(
            &store,
            b,
            crate::models::AddPrerequisiteRequest { prerequisite_id: a },
        )
        .await
        .unwrap();

        // A 의 successors = [B].
        let succ_a = fetch_successors(&store.index_pool, a).await.unwrap();
        assert_eq!(succ_a.len(), 1);
        assert_eq!(succ_a[0].id, b);

        // B 의 successors = []. (A 만 갖고 있으므로.)
        let succ_b = fetch_successors(&store.index_pool, b).await.unwrap();
        assert!(succ_b.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 후속 quest 가 soft-delete 되면 successors 에서 빠진다.
    #[tokio::test]
    async fn successors_excludes_deleted_quests() {
        let (dir, store) = fresh_store("succ-del").await;
        let a = make_quest(&store).await;
        let b = make_quest(&store).await;
        crate::ops::add_prerequisite(
            &store,
            b,
            crate::models::AddPrerequisiteRequest { prerequisite_id: a },
        )
        .await
        .unwrap();
        crate::ops::delete_quest(&store, b, &[]).await.unwrap();

        let succ = fetch_successors(&store.index_pool, a).await.unwrap();
        assert!(succ.is_empty(), "deleted 후속은 제외");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ─── DEV-068: tags ───

    /// set_quest_tags 가 DB 캐시 + 파일 frontmatter 둘 다 갱신.
    #[tokio::test]
    async fn set_quest_tags_syncs_db_and_file() {
        let (dir, store) = fresh_store("tags-sync").await;
        let q0 = crate::ops::create_quest(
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
        let id = q0.id;
        let quest = fetch_by_id(&store.index_pool, id).await.unwrap();

        crate::ops::set_quest_tags(&store, id, vec!["performance".into(), "backend".into()])
            .await
            .unwrap();

        // DB: 두 row.
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT tag FROM quest_tags WHERE quest_id = ? ORDER BY tag")
                .bind(id)
                .fetch_all(&store.index_pool)
                .await
                .unwrap();
        let tags: Vec<String> = rows.into_iter().map(|(t,)| t).collect();
        assert_eq!(tags, vec!["backend".to_string(), "performance".into()]);

        // File frontmatter.
        let qf = crate::repo::QuestFile::read(store.paths.quest_path(&quest.quest_id)).unwrap();
        assert_eq!(
            qf.frontmatter.tags,
            vec!["performance".to_string(), "backend".into()]
        );
        assert_eq!(
            crate::ops::quests::list_quest_tags(&store, &quest.quest_id).unwrap(),
            vec!["performance".to_string(), "backend".into()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 중복 / 빈 / 공백 tags 가 정규화됨.
    #[tokio::test]
    async fn set_quest_tags_normalizes_input() {
        let (dir, store) = fresh_store("tags-norm").await;
        let q = crate::ops::create_quest(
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
        let id = q.id;
        crate::ops::set_quest_tags(
            &store,
            id,
            vec![
                "  backend  ".into(),
                "".into(),
                "BACKEND".into(), // 다른 case — 중복 아님 (자유 문자열).
                "   ".into(),
                "backend".into(), // 중복.
            ],
        )
        .await
        .unwrap();
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT tag FROM quest_tags WHERE quest_id = ? ORDER BY tag")
                .bind(id)
                .fetch_all(&store.index_pool)
                .await
                .unwrap();
        let tags: Vec<String> = rows.into_iter().map(|(t,)| t).collect();
        assert_eq!(tags, vec!["BACKEND".to_string(), "backend".into()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// set_quest_tags(vec![]) 호출 시 모든 tag 삭제 + frontmatter 의 키 자체 생략.
    #[tokio::test]
    async fn set_quest_tags_empty_clears_all() {
        let (dir, store) = fresh_store("tags-clear").await;
        let q = crate::ops::create_quest(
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
        let id = q.id;
        crate::ops::set_quest_tags(&store, id, vec!["foo".into()])
            .await
            .unwrap();
        crate::ops::set_quest_tags(&store, id, vec![])
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM quest_tags WHERE quest_id = ?")
            .bind(id)
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 다른 mutation (status 변경 등) 후에도 tags 보존.
    #[tokio::test]
    async fn other_mutations_preserve_tags() {
        let (dir, store) = fresh_store("tags-preserve").await;
        let q = crate::ops::create_quest(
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
        let id = q.id;
        crate::ops::set_quest_tags(&store, id, vec!["x".into(), "y".into()])
            .await
            .unwrap();
        // 상태 변경.
        crate::ops::change_status(
            &store,
            id,
            crate::models::ChangeStatusRequest {
                status_slug: "in_progress".into(),
            },
        )
        .await
        .unwrap();
        // tags 가 DB / 파일 양쪽에 살아있어야.
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM quest_tags WHERE quest_id = ?")
            .bind(id)
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(n, 2);
        let q = fetch_by_id(&store.index_pool, id).await.unwrap();
        let qf = crate::repo::QuestFile::read(store.paths.quest_path(&q.quest_id)).unwrap();
        assert_eq!(qf.frontmatter.tags.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// reindex 가 frontmatter tags → quest_tags 적재.
    #[tokio::test]
    async fn reindex_loads_tags_from_frontmatter() {
        let (dir, store) = fresh_store("tags-reindex").await;
        let q = crate::ops::create_quest(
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
        let id = q.id;
        crate::ops::set_quest_tags(&store, id, vec!["foo".into(), "bar".into()])
            .await
            .unwrap();
        // cache wipe + reindex.
        sqlx::query("DELETE FROM quest_tags")
            .execute(&store.index_pool)
            .await
            .unwrap();
        let report = crate::reindex::reindex(&store).await.unwrap();
        assert_eq!(report.tags_loaded, 2);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM quest_tags")
            .fetch_one(&store.index_pool)
            .await
            .unwrap();
        assert_eq!(n, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// QuestDetail 의 successors 필드가 채워지는지 (E2E).
    #[tokio::test]
    async fn get_quest_detail_includes_successors() {
        let (dir, store) = fresh_store("detail-succ").await;
        let a = make_quest(&store).await;
        let b = make_quest(&store).await;
        crate::ops::add_prerequisite(
            &store,
            b,
            crate::models::AddPrerequisiteRequest { prerequisite_id: a },
        )
        .await
        .unwrap();
        let detail = get(&store.index_pool, a).await.unwrap();
        assert_eq!(detail.successors.len(), 1);
        assert_eq!(detail.successors[0].id, b);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
