//! BUG-287: ops 의 공개 함수가 **전부** 잠금 분류를 갖는지 강제한다.
//!
//! 잠금을 빠뜨린 쓰기는 조용히 데이터를 지우고, 잠금을 겹쳐 잡은 쓰기는 제자리에서
//! 멈춘다. 둘 다 평소 시험으로는 안 보인다(동시에 두 프로세스가 있어야 드러난다).
//! 그래서 소스를 읽어 모양으로 확인한다 — 새 공개 함수는 아래 표에 분류를 적기
//! 전까지 이 시험이 실패한다.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
enum Kind {
    /// 몸통 맨 앞에서 길드 **독점**(`store.lock_guild()`)을 잡는다 — 길드 전체를 고치는 것.
    Guild,
    /// 몸통 맨 앞에서 **문서 잠금**(`store.lock_docs(..)` 또는 `lock_resolved(..)`)을 잡는다(DEV-432).
    Docs,
    /// 이 모듈의 비공개 함수가 대신 잡는다 — 공개 함수는 경로만 골라 넘긴다.
    Via(&'static str),
    /// 잠금을 잡는 진입점들을 **차례로** 부른다. 사이에 오래 걸리는 복사가 있어
    /// 한 번에 쥐면 그동안 길드 전체가 멈춘다.
    Composes,
    /// 읽기만 한다(DB 캐시 자가 치유 UPDATE 는 파일을 안 건드리므로 읽기로 친다).
    Read,
    /// 잠금을 이미 쥔 진입점 안에서만 불린다 — 여기서 잡으면 교착.
    Helper,
    /// 고유한 새 이름의 파일만 만든다. 기존 것을 읽어 고치지 않으니 잃을 것이 없고,
    /// 업로드 내내 쥐면 그동안 모든 쓰기가 멈춘다.
    NewFile,
}
use Kind::*;

const SOURCES: &[(&str, &str)] = &[
    ("attachments", include_str!("attachments.rs")),
    ("backlinks", include_str!("backlinks.rs")),
    ("campaign_comments", include_str!("campaign_comments.rs")),
    ("campaigns", include_str!("campaigns.rs")),
    ("comments", include_str!("comments.rs")),
    ("counter", include_str!("counter.rs")),
    ("doc_history", include_str!("doc_history.rs")),
    ("library", include_str!("library.rs")),
    ("meta", include_str!("meta.rs")),
    ("positions", include_str!("positions.rs")),
    ("quests", include_str!("quests.rs")),
    ("rules", include_str!("rules.rs")),
    ("search", include_str!("search.rs")),
    ("worklog", include_str!("worklog.rs")),
];

const TABLE: &[(&str, &str, Kind)] = &[
    ("attachments", "validate_guild_rel", Read),
    ("attachments", "save_attachment", NewFile),
    ("attachments", "new_attachment_dest", NewFile),
    ("attachments", "save_attachment_from_file", NewFile),
    (
        "attachments",
        "save_attachment_from_file_with_progress",
        NewFile,
    ),
    (
        "attachments",
        "save_attachment_from_file_cancellable",
        NewFile,
    ),
    ("attachments", "list_quest_attachments", Read),
    ("attachments", "list_campaign_attachments", Read),
    ("attachments", "list_book_attachments", Read),
    ("attachments", "add_quest_attachment", Via("add_attachment")),
    (
        "attachments",
        "add_campaign_attachment",
        Via("add_attachment"),
    ),
    ("attachments", "add_book_attachment", Via("add_attachment")),
    (
        "attachments",
        "remove_quest_attachment",
        Via("remove_attachment"),
    ),
    (
        "attachments",
        "remove_campaign_attachment",
        Via("remove_attachment"),
    ),
    (
        "attachments",
        "remove_book_attachment",
        Via("remove_attachment"),
    ),
    ("backlinks", "list_backlinks", Read),
    ("backlinks", "refresh_for", Helper),
    ("campaign_comments", "list_entries", Read),
    ("campaign_comments", "add_entry", Docs),
    ("campaign_comments", "update_entry", Composes),
    ("campaign_comments", "update_entry_with", Docs),
    ("campaign_comments", "delete_entry", Docs),
    // DEV-497: 답글까지 — `delete_entry` 를 하나씩 부른다.
    ("campaign_comments", "delete_thread", Composes),
    ("campaign_comments", "toggle_reaction", Docs),
    ("campaign_comments", "toggle_pinned", Docs),
    ("campaign_comments", "set_fold", Docs),
    ("campaign_comments", "get_memo", Read),
    ("campaign_comments", "set_memo", Docs),
    ("campaigns", "fetch_detail", Read),
    ("campaigns", "create_campaign", Docs),
    ("campaigns", "update_campaign", Docs),
    ("campaigns", "begin_banner_image", Docs),
    ("campaigns", "commit_banner_image", Docs),
    ("campaigns", "set_banner_image", Composes),
    ("campaigns", "clear_banner_image", Docs),
    ("campaigns", "delete_campaign", Docs),
    ("campaigns", "link_quest_by_slug", Docs),
    ("campaigns", "unlink_quest_by_slug", Docs),
    ("campaigns", "add_checklist_line", Docs),
    ("campaigns", "set_checklist_checked_by_index", Docs),
    ("campaigns", "remove_checklist_by_index", Docs),
    ("campaigns", "write_campaign_file", Helper),
    ("campaigns", "rename_linked_quests", Helper),
    // DEV-463: 퀘스트 상태 변경(잠금을 쥔 채)이 든 캠페인의 이력을 남길 때 쓴다.
    ("campaigns", "campaign_keys_of_quest", Read),
    ("campaigns", "quests_done_before", Helper),
    ("campaigns", "note_quests_all_done", Helper),
    ("counter", "check_and_fix_counters", Guild),
    ("comments", "get_comments", Read),
    ("comments", "set_comments", Docs),
    ("comments", "list_comment_entries", Read),
    ("comments", "add_comment_entry", Docs),
    ("comments", "update_comment_entry", Composes),
    ("comments", "update_comment_entry_with", Docs),
    ("comments", "toggle_comment_reaction", Docs),
    ("comments", "toggle_comment_discussion", Docs),
    ("comments", "toggle_comment_resolved", Docs),
    ("comments", "toggle_comment_pinned", Docs),
    ("comments", "set_comment_fold", Docs),
    ("comments", "delete_comment_entry", Docs),
    // DEV-497: 답글까지 — `delete_comment_entry` 를 하나씩 부른다.
    ("comments", "delete_comment_thread", Composes),
    ("comments", "get_memo", Read),
    ("comments", "set_memo", Docs),
    ("doc_history", "record", Helper),
    ("doc_history", "rename", Helper),
    ("doc_history", "purge", Helper),
    ("library", "list_books", Read),
    ("library", "list_books_in", Read),
    // REQ-027: 태그까지 거른다 — 위와 같이 읽기만 한다.
    ("library", "list_books_filtered", Read),
    ("library", "list_books_query", Read),
    ("library", "get_book", Read),
    ("library", "set_book_tags", Docs),
    ("library", "edit_book_tags", Docs),
    ("library", "history", Read),
    ("library", "create_book", Docs),
    ("library", "update_book", Composes),
    ("library", "update_book_with", Docs),
    ("library", "delete_book", Docs),
    ("library", "list_folders", Read),
    ("library", "create_folder", Docs),
    ("library", "move_folder", Guild),
    ("library", "delete_folder", Guild),
    ("meta", "create_type", Guild),
    ("meta", "update_type", Guild),
    ("meta", "delete_type", Guild),
    ("meta", "rename_type", Guild),
    ("meta", "rename_status_slug", Guild),
    ("meta", "count_quests_by_type", Read),
    ("meta", "create_status", Guild),
    ("meta", "update_status", Guild),
    ("meta", "delete_status", Guild),
    ("meta", "count_quests_by_status", Read),
    ("meta", "upsert_tag_def", Guild),
    ("meta", "delete_tag_def", Guild),
    ("positions", "update_position", Docs),
    ("positions", "update_positions", Docs),
    ("quests", "create_quest", Docs),
    ("quests", "refuse_existing_file", Helper),
    ("quests", "move_sidecars", Helper),
    ("quests", "rewrite_deleted_quest_file", Helper),
    ("quests", "list_quests", Read),
    ("quests", "update_quest", Docs),
    ("quests", "set_due_dates", Docs),
    ("quests", "set_quest_tags", Docs),
    ("quests", "edit_quest_tags", Docs),
    ("quests", "list_quest_tags", Read),
    ("quests", "file_version", Read),
    ("quests", "change_status", Docs),
    ("quests", "change_quest_type", Guild),
    ("quests", "change_parent", Docs),
    ("quests", "delete_quest", Docs),
    ("quests", "restore_quest", Docs),
    ("quests", "add_prerequisite", Docs),
    ("quests", "remove_prerequisite", Docs),
    ("quests", "write_quest_file", Helper),
    ("rules", "list_rules", Read),
    ("rules", "get_rule", Read),
    ("rules", "history", Read),
    ("rules", "get_rule_entry", Read),
    ("rules", "rule_version", Read),
    ("rules", "set_rule", Composes),
    ("rules", "set_rule_with", Docs),
    ("rules", "create_rule", Docs),
    ("rules", "delete_rule", Docs),
    ("rules", "rename_rule", Guild),
    ("rules", "set_rule_tags", Docs),
    ("rules", "edit_rule_tags", Docs),
    ("rules", "get_rules", Read),
    ("rules", "set_rules", Docs),
    ("search", "search", Read),
    ("worklog", "validate_date", Read),
    ("worklog", "activities", Read),
    ("worklog", "daily_summary", Read),
    ("worklog", "get_note", Read),
    ("worklog", "set_note", Docs),
    ("worklog", "list_notes", Read),
];

const GUILD: &str = "store.lock_guild().await";
const DOCS: [&str; 2] = ["store.lock_docs(", "lock_resolved("];

/// 잠금을 잡는 첫 자리 — 없으면 `None`.
fn lock_at(body: &str) -> Option<usize> {
    std::iter::once(GUILD)
        .chain(DOCS)
        .filter_map(|p| body.find(p))
        .min()
}

fn takes_lock(body: &str) -> bool {
    lock_at(&join_chains(body)).is_some()
}

/// DEV-472: rustfmt 가 메서드 줄을 나눈 것(`store\n        .lock_docs(`)을 한 줄로 — 위 글자 찾기가 서식에 따라
/// 갈리지 않게.
fn join_chains(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    for (i, line) in body.lines().enumerate() {
        let t = line.trim_start();
        if i > 0 && !t.starts_with('.') {
            out.push('\n');
        }
        out.push_str(if t.starts_with('.') { t } else { line });
    }
    out
}

struct Fn {
    public: bool,
    body: String,
}

/// 모듈 최상위 함수(들여쓰기 없는 `fn`)를 이름 → 몸통으로. 시험 모듈은 뺀다.
fn functions(src: &str) -> BTreeMap<String, Fn> {
    let src = match src.find("#[cfg(test)]") {
        Some(i) => &src[..i],
        None => src,
    };
    let mut out = BTreeMap::new();
    let lines: Vec<&str> = src.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let public = line.starts_with("pub ") || line.starts_with("pub(");
        let rest = line
            .trim_start_matches("pub(crate) ")
            .trim_start_matches("pub(super) ")
            .trim_start_matches("pub ")
            .trim_start_matches("async ");
        if let Some(sig) = rest.strip_prefix("fn ") {
            let name: String = sig
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            // 최상위 함수의 끝은 들여쓰기 없는 `}` 한 줄이다.
            let mut body = String::new();
            let mut j = i;
            while j < lines.len() {
                body.push_str(lines[j]);
                body.push('\n');
                if lines[j] == "}" {
                    break;
                }
                j += 1;
            }
            out.insert(name, Fn { public, body });
            i = j;
        }
        i += 1;
    }
    out
}

/// 시그니처 뒤 — 실제 몸통만.
fn inner(body: &str) -> &str {
    let mut depth = 0i32;
    for (i, c) in body.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '{' if depth == 0 => return &body[i + 1..],
            _ => {}
        }
    }
    ""
}

fn calls(body: &str, module: &str, target_module: &str, name: &str) -> bool {
    let body = inner(body);
    let qualified = format!("{target_module}::{name}(");
    if body.contains(&qualified) {
        return true;
    }
    if module != target_module {
        return false;
    }
    let bare = format!("{name}(");
    body.match_indices(&bare).any(|(i, _)| {
        let before = body[..i].chars().next_back();
        !matches!(before, Some(c) if c.is_alphanumeric() || c == '_' || c == '.' || c == ':')
    })
}

#[test]
fn every_ops_function_is_classified() {
    let classified: BTreeSet<(&str, &str)> = TABLE.iter().map(|(m, f, _)| (*m, *f)).collect();
    let mut missing = Vec::new();
    let mut stale = Vec::new();
    for (module, src) in SOURCES {
        let fns = functions(src);
        for (name, f) in &fns {
            if f.public && !classified.contains(&(*module, name.as_str())) {
                missing.push(format!("{module}::{name}"));
            }
        }
        for (m, name, _) in TABLE.iter().filter(|(m, _, _)| m == module) {
            if !fns.get(*name).is_some_and(|f| f.public) {
                stale.push(format!("{m}::{name}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "잠금 분류가 없는 ops 공개 함수 — lock_coverage.rs 의 TABLE 에 적을 것: {missing:#?}"
    );
    assert!(
        stale.is_empty(),
        "TABLE 에 있는데 공개 함수가 아니다: {stale:#?}"
    );
}

/// DEV-407: 잠금 전에 허용되는 것 — 플러그인에게 묻는 호출과 그 물음이 필요한지 확인하는 줄.
fn strip_pre_ask(src: &str) -> String {
    let mut out = String::new();
    let mut rest = src;
    while let Some(i) = rest
        .find("store.ask_pre(")
        .or_else(|| rest.find("store.events_wanted("))
        // 묻기를 감싼 헬퍼(`ask_…`)도 같은 이유로 잠금 전에 둔다.
        .or_else(|| rest.find("ask_"))
    {
        out.push_str(&rest[..i]);
        // 그 호출의 괄호가 닫힐 때까지 건너뛴다.
        let mut depth = 0usize;
        let mut end = i;
        for (j, c) in rest[i..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i + j + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[test]
fn guards_match_the_classification() {
    let mut wrong = Vec::new();
    for (module, name, kind) in TABLE {
        let src = SOURCES.iter().find(|(m, _)| m == module).unwrap().1;
        let fns = functions(src);
        let Some(f) = fns.get(*name) else { continue };
        let joined = join_chains(inner(&f.body));
        let body = joined.as_str();
        let holds = takes_lock(body);
        match kind {
            Guild | Docs => {
                let Some(at) = lock_at(body) else {
                    wrong.push(format!("{module}::{name}: 잠금이 없다"));
                    continue;
                };
                // DEV-432: 분류와 실제 잠금이 맞는지 — 길드 독점이라 적었는데 문서만 잠그면 길드 전체를
                // 고치는 동안 남이 끼어든다. 반대면 쓸데없이 모두를 세운다.
                let guild = body.contains(GUILD);
                let docs = DOCS.iter().any(|p| body.contains(p));
                match kind {
                    Guild if docs || !guild => wrong.push(format!(
                        "{module}::{name}: 길드 독점이라 적었는데 문서를 잠근다"
                    )),
                    Docs if guild || !docs => wrong.push(format!(
                        "{module}::{name}: 문서 잠금이라 적었는데 길드를 잠근다"
                    )),
                    _ => {}
                }
                // 검증용 읽기까지 잠금 안에 있어야 남이 막 바꾼 상태를 보고 판단한다.
                //
                // DEV-407: 플러그인에게 **묻는 것**(`ask_pre`)은 예외다 — 답이 밖으로 나갔다
                // 올 수도 있는 시간이라, 그동안 잠금을 쥐고 있으면 다른 작업이 전부 선다.
                // 그래서 잠금 전에 묻는다. 검증용 읽기가 아니므로 이 규칙의 대상이 아니다.
                let before = strip_pre_ask(&body[..at]);
                if before.contains("store.") || before.contains("store,") {
                    wrong.push(format!("{module}::{name}: 잠금 전에 store 를 만진다"));
                }
            }
            Via(private) => {
                if holds {
                    wrong.push(format!("{module}::{name}: Via 인데 직접 잡는다"));
                }
                match fns.get(*private) {
                    Some(p) if takes_lock(inner(&p.body)) => {}
                    _ => wrong.push(format!("{module}::{name}: {private} 가 잠금을 안 잡는다")),
                }
                if !calls(&f.body, module, module, private) {
                    wrong.push(format!("{module}::{name}: {private} 를 안 부른다"));
                }
            }
            Composes | Read | Helper | NewFile => {
                if holds {
                    wrong.push(format!("{module}::{name}: {kind:?} 인데 잠금을 잡는다"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn locked_entry_points_do_not_nest() {
    // 잠금은 재진입이 안 된다 — 쥔 채 다른 진입점을 부르면 영원히 기다린다.
    let locking: Vec<(&str, &str)> = TABLE
        .iter()
        .filter(|(_, _, k)| matches!(k, Guild | Docs | Via(_) | Composes))
        .map(|(m, f, _)| (*m, *f))
        .collect();
    let mut nested = Vec::new();
    for (module, src) in SOURCES {
        for (name, f) in functions(src) {
            if !takes_lock(inner(&f.body)) {
                continue;
            }
            for (tm, tf) in &locking {
                if (*tm, *tf) != (*module, name.as_str()) && calls(&f.body, module, tm, tf) {
                    nested.push(format!("{module}::{name} → {tm}::{tf}"));
                }
            }
        }
    }
    assert!(
        nested.is_empty(),
        "잠금을 쥔 채 잠그는 진입점을 부른다: {nested:#?}"
    );
}

#[test]
fn nobody_takes_the_bare_in_process_lock() {
    // 프로세스 안 뮤텍스만 잡으면 다른 프로세스를 못 막는다.
    let offenders: Vec<&str> = SOURCES
        .iter()
        .filter(|(_, src)| {
            let code = src.find("#[cfg(test)]").map_or(*src, |i| &src[..i]);
            // DEV-431: 프로세스 안 잠금은 `store.locks` 다 — 파일 잠금 없이 그것만 잡으면 안 된다.
            code.contains("store.locks")
                || code.contains(".locks.guild")
                || code.contains("write_lock.lock")
        })
        .map(|(m, _)| *m)
        .collect();
    assert!(
        offenders.is_empty(),
        "store.locks 를 직접 잡는다 — lock_guild / lock_docs 를 쓸 것: {offenders:?}"
    );
}

#[test]
fn the_scanner_sees_what_it_claims() {
    // 스캐너가 아무것도 못 찾으면 위 시험들이 전부 공허하게 통과한다.
    let fns = functions(include_str!("quests.rs"));
    let f = fns.get("create_quest").expect("create_quest 를 찾는다");
    assert!(f.public);
    assert!(inner(&f.body).contains("journal::append"));
    assert!(!fns.contains_key("fresh"), "시험 모듈 안 함수는 빼야 한다");
    // `store: &Store` 를 쓰지 않는다 — events/catalog 의 op 스캐너가 이 파일도 읽는다.
    let sample = "pub async fn a(s: &S) -> R {\n    b(s);\n    x.b(s);\n}\n";
    let fns = functions(sample);
    assert!(calls(&fns["a"].body, "m", "m", "b"));
    assert!(!calls("fn a() {\n    x.c(1);\n}\n", "m", "m", "c"));
}
