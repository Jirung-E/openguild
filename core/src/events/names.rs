//! DEV-374: 공개 이벤트 이름 — `리소스.동사`.
//!
//! 문자열 리터럴을 여기 모아 두는 이유는 둘이다:
//! - 오타가 컴파일 에러가 된다(emit 지점과 카탈로그가 같은 상수를 쓴다).
//! - "무엇이 공개돼 있나" 를 한 화면에서 볼 수 있다.
//!
//! **내부 함수와 1:1 일 필요가 없다.** `toggle_comment_resolved` 하나가
//! `comment.resolved` / `comment.unresolved` 둘로 갈리는 것이 그 예다 —
//! "댓글이 해결됨" 을 구독하는데 해제까지 잡히면 쓸모가 없다.

// ── 퀘스트 ──────────────────────────────────────────────
pub const QUEST_CREATED: &str = "quest.created";
pub const QUEST_UPDATED: &str = "quest.updated";
pub const QUEST_DELETED: &str = "quest.deleted";
pub const QUEST_RESTORED: &str = "quest.restored";
pub const QUEST_STATUS_CHANGED: &str = "quest.status_changed";
pub const QUEST_TYPE_CHANGED: &str = "quest.type_changed";
pub const QUEST_PARENT_CHANGED: &str = "quest.parent_changed";
pub const QUEST_TAGS_CHANGED: &str = "quest.tags_changed";
pub const QUEST_DUE_CHANGED: &str = "quest.due_changed";
pub const QUEST_PREREQ_ADDED: &str = "quest.prereq_added";
pub const QUEST_PREREQ_REMOVED: &str = "quest.prereq_removed";

// ── 댓글 (퀘스트) ────────────────────────────────────────
pub const COMMENT_ADDED: &str = "comment.added";
pub const COMMENT_UPDATED: &str = "comment.updated";
pub const COMMENT_DELETED: &str = "comment.deleted";
pub const COMMENT_RESOLVED: &str = "comment.resolved";
pub const COMMENT_UNRESOLVED: &str = "comment.unresolved";
pub const COMMENT_PINNED: &str = "comment.pinned";
pub const COMMENT_UNPINNED: &str = "comment.unpinned";
pub const COMMENT_DISCUSSION_ON: &str = "comment.discussion_on";
pub const COMMENT_DISCUSSION_OFF: &str = "comment.discussion_off";
pub const COMMENT_REACTION_CHANGED: &str = "comment.reaction_changed";

// ── 캠페인 ([[DEV-388]]) ─────────────────────────────────
pub const CAMPAIGN_CREATED: &str = "campaign.created";
pub const CAMPAIGN_UPDATED: &str = "campaign.updated";
pub const CAMPAIGN_DELETED: &str = "campaign.deleted";
pub const CAMPAIGN_QUEST_LINKED: &str = "campaign.quest_linked";
pub const CAMPAIGN_QUEST_UNLINKED: &str = "campaign.quest_unlinked";
pub const CAMPAIGN_CHECKLIST_ADDED: &str = "campaign.checklist_added";
pub const CAMPAIGN_CHECKLIST_REMOVED: &str = "campaign.checklist_removed";
pub const CAMPAIGN_CHECKLIST_CHECKED: &str = "campaign.checklist_checked";
/// 배너를 걸든 지우든 같은 이름 — `banner` 가 null 이면 지운 것이다.
/// 이벤트 수를 안 늘리는 쪽([[DEV-373]])과 같은 결.
pub const CAMPAIGN_BANNER_CHANGED: &str = "campaign.banner_changed";

// ── 도서관 ───────────────────────────────────────────────
pub const BOOK_CREATED: &str = "book.created";
pub const BOOK_UPDATED: &str = "book.updated";
pub const BOOK_DELETED: &str = "book.deleted";
pub const BOOK_TAGS_CHANGED: &str = "book.tags_changed";
pub const FOLDER_CREATED: &str = "folder.created";
pub const FOLDER_DELETED: &str = "folder.deleted";
/// DEV-397: 폴더를 옮기거나 이름을 바꿨다. 그 아래 문서의 경로도 함께 바뀐다 —
/// `books` 에 바뀐 문서 번호를 싣는다(구독자가 전부 다시 훑지 않게).
pub const FOLDER_MOVED: &str = "folder.moved";

// ── 규칙 ─────────────────────────────────────────────────
pub const RULE_CREATED: &str = "rule.created";
pub const RULE_UPDATED: &str = "rule.updated";
pub const RULE_DELETED: &str = "rule.deleted";
pub const RULE_RENAMED: &str = "rule.renamed";
pub const RULE_TAGS_CHANGED: &str = "rule.tags_changed";

// ── 첨부 ─────────────────────────────────────────────────
pub const ATTACHMENT_ADDED: &str = "attachment.added";
pub const ATTACHMENT_REMOVED: &str = "attachment.removed";

// ── 길드 설정(타입·상태·태그 정의) ───────────────────────
//
// 사용자가 자주 건드리는 것은 아니지만 **길드의 어휘가 바뀌는 일**이다.
// 상태 하나가 사라지면 그 상태를 쓰던 자동화가 조용히 멈춘다.
pub const TYPE_CREATED: &str = "type.created";
pub const TYPE_UPDATED: &str = "type.updated";
pub const TYPE_DELETED: &str = "type.deleted";
pub const TYPE_RENAMED: &str = "type.renamed";
pub const STATUS_CREATED: &str = "status.created";
pub const STATUS_UPDATED: &str = "status.updated";
pub const STATUS_DELETED: &str = "status.deleted";
pub const STATUS_RENAMED: &str = "status.renamed";
/// upsert 라 만들기와 고치기가 한 이름이다.
pub const TAG_DEFINED: &str = "tag.defined";
pub const TAG_DELETED: &str = "tag.deleted";

// ── 작업기록 ─────────────────────────────────────────────
pub const WORKLOG_NOTE_CHANGED: &str = "worklog.note_changed";

/// DEV-398: 백업(스냅샷)이 만들어졌다. **수동·자동 둘 다** — 같은 함수를 거친다.
///
/// 길드 안의 스냅샷은 7개만 남고 오래된 것이 지워진다. 밖으로 복사해 쌓아 두고 싶다면 이
/// 이벤트에 훅을 건다(예제 `backup-archive`). 경로는 **절대 경로**다 — 받는 쪽이 길드 밖에서
/// 파일을 다루기 때문이다.
pub const BACKUP_CREATED: &str = "backup.created";

// ── 길드에 들어감 · 커스텀 (DEV-489) ─────────────────────
//
// 둘 다 **길드가 바뀐 일이 아니다.** 그래서 [`ALL`](바뀐 일 전부)에 넣지 않고, `*` · `*.동사` 로도 잡히지
// 않는다 — 이름으로 구독해야 받는다. 바뀐 일을 다 받아 다른 곳에 옮기는 플러그인에 갑자기 섞이지 않게.

/// 앱 · 웹이 길드에 들어갔다(앱을 켜 길드를 열 때, 다른 길드로 바꿀 때, 원격 서버에 붙을 때, 웹 화면을 열 때).
/// CLI 는 명령마다 길드를 여닫으니 내지 않는다. `via` 에 누가 들어왔나(`app` / `web`).
pub const GUILD_ENTERED: &str = "guild.entered";

/// 길드가 저절로 내지 않고 사람이 `openguild event fire custom.이름` 으로 일으키는 이벤트의 앞말.
pub const CUSTOM_PREFIX: &str = "custom.";

/// 바뀐 일이 아닌 내장 이벤트.
pub const LIFECYCLE: &[&str] = &[GUILD_ENTERED];

/// 커스텀 이벤트 이름인가 — `custom.` 뒤에 영문 소문자 · 숫자 · `_` · `-` 1~48자.
pub fn is_custom(name: &str) -> bool {
    name.strip_prefix(CUSTOM_PREFIX).is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 48
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    })
}

/// 이름으로만 잡히는 이벤트(들어감 · 커스텀) — `*` · `*.동사` 에 안 걸린다.
pub fn is_quiet(name: &str) -> bool {
    LIFECYCLE.contains(&name) || name.starts_with(CUSTOM_PREFIX)
}

/// 바뀐 일이 아닌 이벤트를 가리키는 구독 패턴인가 — `guild.entered`, `custom.이름`, `custom.*`.
/// 적재 때 "어떤 이벤트와도 안 맞는다" 로 막지 않으려고 쓴다(커스텀 이름은 미리 알 수 없다).
pub fn is_quiet_pattern(pattern: &str) -> bool {
    LIFECYCLE.contains(&pattern) || pattern == "custom.*" || is_custom(pattern)
}

/// 같은 이름을 몇 번이고 쓰는 `&'static str` — 이벤트 이름 자리가 그 모양이라, 커스텀 이름을 넣을 때 쓴다.
/// 구독하는 플러그인이 있을 때만 부르므로 정의에 적힌 이름 수만큼만 쌓인다.
pub fn intern(name: &str) -> &'static str {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut g = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let set = g.get_or_insert_with(HashSet::new);
    if let Some(n) = set.get(name) {
        return n;
    }
    let leaked: &'static str = Box::leak(name.to_string().into_boxed_str());
    set.insert(leaked);
    leaked
}

/// 1단계에 실제로 나가는 이벤트 전부. 와일드카드 매칭 검증과 문서에 쓴다.
/// DEV-381: **관찰 pre 를 실제로 내는 이벤트.**
///
/// `validate` 는 오타 난 이벤트 이름을 적재 때 잡는다. 그런데 있지도 않은
/// phase 는 통과시켜서, `pre:quest.created` 를 구독하면 **아무 오류 없이 영원히
/// 안 돌았다** — 이 저장소가 제일 싫어하는 조용한 실패다.
///
/// 목록이 짧은 이유는 1단계가 관찰 pre 를 꼭 필요한 곳에만 달았기 때문이다
/// ([[DEV-373]]). 늘리면 여기에 추가한다.
pub const PRE_CAPABLE: &[&str] = &[
    COMMENT_ADDED,
    QUEST_CREATED,
    QUEST_DELETED,
    QUEST_STATUS_CHANGED,
];

/// 이 이름이 pre 를 낼 수 있나.
pub fn emits_pre(name: &str) -> bool {
    PRE_CAPABLE.contains(&name)
}

pub const ALL: &[&str] = &[
    QUEST_CREATED,
    QUEST_UPDATED,
    QUEST_DELETED,
    QUEST_RESTORED,
    QUEST_STATUS_CHANGED,
    QUEST_TYPE_CHANGED,
    QUEST_PARENT_CHANGED,
    QUEST_TAGS_CHANGED,
    QUEST_DUE_CHANGED,
    QUEST_PREREQ_ADDED,
    QUEST_PREREQ_REMOVED,
    COMMENT_ADDED,
    COMMENT_UPDATED,
    COMMENT_DELETED,
    COMMENT_RESOLVED,
    COMMENT_UNRESOLVED,
    COMMENT_PINNED,
    COMMENT_UNPINNED,
    COMMENT_DISCUSSION_ON,
    COMMENT_DISCUSSION_OFF,
    COMMENT_REACTION_CHANGED,
    // DEV-388
    CAMPAIGN_CREATED,
    CAMPAIGN_UPDATED,
    CAMPAIGN_DELETED,
    CAMPAIGN_QUEST_LINKED,
    CAMPAIGN_QUEST_UNLINKED,
    CAMPAIGN_CHECKLIST_ADDED,
    CAMPAIGN_CHECKLIST_REMOVED,
    CAMPAIGN_CHECKLIST_CHECKED,
    CAMPAIGN_BANNER_CHANGED,
    BOOK_CREATED,
    BOOK_UPDATED,
    BOOK_DELETED,
    BOOK_TAGS_CHANGED,
    FOLDER_CREATED,
    FOLDER_DELETED,
    FOLDER_MOVED,
    RULE_CREATED,
    RULE_UPDATED,
    RULE_DELETED,
    RULE_RENAMED,
    RULE_TAGS_CHANGED,
    ATTACHMENT_ADDED,
    ATTACHMENT_REMOVED,
    TYPE_CREATED,
    TYPE_UPDATED,
    TYPE_DELETED,
    TYPE_RENAMED,
    STATUS_CREATED,
    STATUS_UPDATED,
    STATUS_DELETED,
    STATUS_RENAMED,
    TAG_DEFINED,
    TAG_DELETED,
    WORKLOG_NOTE_CHANGED,
    BACKUP_CREATED,
];

/// 구독 패턴이 이벤트 이름과 맞는지.
///
/// 지원하는 형태 — `quest.created`(정확히), `quest.*`(리소스), `*.created`(동사),
/// `*`(전부). 앞에 `pre:` 가 붙으면 단계까지 가른다.
///
/// 와일드카드가 필요한 이유: 이벤트가 21종(앞으로 더 늘)이라 일일이 나열하게
/// 하면 플러그인 작성이 고통스럽고, **새 이벤트가 생겨도 기존 구독자가 못
/// 받는다**.
pub fn matches(pattern: &str, name: &str, phase: super::Phase) -> bool {
    let (want_phase, pat) = match pattern.strip_prefix("pre:") {
        Some(rest) => (super::Phase::Pre, rest),
        None => (super::Phase::Post, pattern),
    };
    if want_phase != phase {
        return false;
    }
    // DEV-489: 들어감 · 커스텀은 그 이름(`custom.*` 까지)으로만.
    if is_quiet(name) {
        if phase == super::Phase::Pre {
            return false; // 바뀐 일이 아니라 바뀌기 전 단계가 없다.
        }
        return match (pat.split_once('.'), name.split_once('.')) {
            (Some((pr, pv)), Some((nr, nv))) => pr == nr && (pv == "*" || pv == nv),
            _ => false,
        };
    }
    if pat == "*" {
        return true;
    }
    match (pat.split_once('.'), name.split_once('.')) {
        (Some((pr, pv)), Some((nr, nv))) => (pr == "*" || pr == nr) && (pv == "*" || pv == nv),
        _ => pat == name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Phase;

    #[test]
    fn exact_match_needs_same_phase() {
        assert!(matches("quest.created", QUEST_CREATED, Phase::Post));
        // 기본은 post — `pre:` 없이 pre 이벤트를 잡으면 안 된다.
        assert!(!matches("quest.created", QUEST_CREATED, Phase::Pre));
        assert!(matches("pre:quest.created", QUEST_CREATED, Phase::Pre));
        assert!(!matches("pre:quest.created", QUEST_CREATED, Phase::Post));
    }

    #[test]
    fn resource_wildcard() {
        assert!(matches("quest.*", QUEST_STATUS_CHANGED, Phase::Post));
        assert!(!matches("quest.*", COMMENT_ADDED, Phase::Post));
    }

    #[test]
    fn verb_wildcard_crosses_resources() {
        assert!(matches("*.created", QUEST_CREATED, Phase::Post));
        assert!(!matches("*.created", QUEST_UPDATED, Phase::Post));
    }

    #[test]
    fn star_catches_everything_in_its_phase() {
        for n in ALL {
            assert!(matches("*", n, Phase::Post), "{n}");
            assert!(!matches("*", n, Phase::Pre), "{n}");
            assert!(matches("pre:*", n, Phase::Pre), "{n}");
        }
    }

    /// 이름이 전부 `리소스.동사` 여야 와일드카드가 성립한다.
    #[test]
    fn every_name_is_resource_dot_verb() {
        for n in ALL {
            let (r, v) = n.split_once('.').unwrap_or_else(|| panic!("`.` 없음: {n}"));
            assert!(!r.is_empty() && !v.is_empty(), "{n}");
            assert!(!v.contains('.'), "동사에 `.` 가 또 있다: {n}");
        }
    }

    #[test]
    fn entered_and_custom_events_are_caught_only_by_name() {
        for n in [GUILD_ENTERED, "custom.todo"] {
            assert!(!matches("*", n, Phase::Post), "{n}");
            assert!(!matches("*.entered", n, Phase::Post), "{n}");
            assert!(!matches("*.todo", n, Phase::Post), "{n}");
            assert!(!matches(&format!("pre:{n}"), n, Phase::Pre), "{n}");
        }
        assert!(matches("guild.entered", GUILD_ENTERED, Phase::Post));
        assert!(matches("guild.*", GUILD_ENTERED, Phase::Post));
        assert!(matches("custom.todo", "custom.todo", Phase::Post));
        assert!(matches("custom.*", "custom.todo", Phase::Post));
        assert!(!matches("custom.todo", "custom.other", Phase::Post));
        assert!(is_custom("custom.todo-list_2"));
        for bad in [
            "custom.",
            "custom.Todo",
            "custom.a.b",
            "custom.한글",
            "quest.created",
        ] {
            assert!(!is_custom(bad), "{bad}");
        }
        assert!(is_quiet_pattern("custom.*") && is_quiet_pattern(GUILD_ENTERED));
        assert!(!is_quiet_pattern("guild.*") && !is_quiet_pattern("*"));
        assert!(std::ptr::eq(intern("custom.x"), intern("custom.x")));
    }

    #[test]
    fn names_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for n in ALL {
            assert!(seen.insert(*n), "중복: {n}");
        }
    }
}
