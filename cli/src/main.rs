//! openguild CLI (`openguild`)
//!
//! 두 모드 지원:
//!   - **로컬 (기본)**: cwd 부터 `.guild` 탐색 → core 직접 호출. 서버 불필요.
//!   - **원격**: `--remote URL` 또는 env `OPENGUILD_REMOTE` 지정 시 HTTP 호출.
//!
//! 환경변수:
//!   OPENGUILD_REMOTE   원격 서버 base URL. 지정 시 원격 모드.
//!
//! 글로벌 옵션:
//!   --remote URL     원격 모드 강제 (env 보다 우선)
//!   --guild PATH     로컬 모드에서 .guild 가 있는 디렉토리 직접 지정 (cwd 자동탐색 대체)
//!   --json           JSON 출력 (agent 용)

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use openguild_core::models::{
    AddPrerequisiteRequest, ChangeParentRequest, ChangeStatusRequest, ChangeTypeRequest,
    CreateQuestRequest, ListQuery, QuestDetail, QuestRow as Quest, QuestStatus, QuestType,
    UpdateQuestRequest,
};
use openguild_core::services::{
    comments::{GlobalComment, GlobalCommentsFilter},
    meta as meta_svc, quests as quest_svc,
};
use serde::{Deserialize, Serialize};

// ─────────────────────────── CLI 정의 ───────────────────────────

/// DEV-211: `--compact` 전역 플래그 — 파싱 직후 1회 설정, json_str() 이 참조.
/// 30여 개 출력 지점에 bool 을 실어 나르는 대신 프로세스 전역(한 번 실행되고
/// 끝나는 CLI 특성상 안전).
static JSON_COMPACT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// DEV-254: 현재 CLI 출력 언어 — `run()` 이 **parse 이전에** 설정(help 렌더도
/// 언어를 따라야 하므로). `tf!` 매크로가 참조.
static LOCALE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false); // true = en

fn current_locale_is_en() -> bool {
    LOCALE.load(std::sync::atomic::Ordering::Relaxed)
}

/// DEV-254: 사람이 읽는 CLI 출력의 ko/en 템플릿을 한 호출로 선택.
/// `println!("...", args)` 자리를 `println!("{}", tf!("ko 템플릿 {}", "en template {}", args))`
/// 로 대체하는 식으로 기존 println!/format! 호출부에 최소 침습적으로 적용.
/// --json 출력(기계 파싱용)은 대상이 아님 — 사람이 읽는 텍스트만.
/// clap 의 `about =`/`help =` 속성에도 사용 가능(파생 매크로가 Command 빌드
/// 시점에 평가) — 단 LOCALE 이 parse 이전에 로드돼 있어야 함.
macro_rules! tf {
    ($ko:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if current_locale_is_en() {
            format!($en $(, $arg)*)
        } else {
            format!($ko $(, $arg)*)
        }
    };
}

#[derive(Parser)]
#[command(
    name = "openguild",
    version,
    about = "openguild CLI — local + remote guild operations"
)]
struct Cli {
    // DEV-254: help 도 locale 반응 — doc 주석 대신 help = tf!() (런타임 평가).
    #[arg(long, global = true, value_name = "URL",
        help = tf!("원격 모드 — 서버 URL 지정 (env: OPENGUILD_REMOTE). 미지정 시 로컬 모드", "Remote mode — server URL (env: OPENGUILD_REMOTE). Local mode if omitted"))]
    remote: Option<String>,

    #[arg(long, global = true, value_name = "PATH",
        help = tf!("로컬 모드에서 사용할 길드 경로. 미지정 시 cwd 부터 .guild 자동 탐색", "Guild path for local mode. Auto-discovers .guild from cwd if omitted"))]
    guild: Option<String>,

    #[arg(long, global = true,
        help = tf!("JSON 출력 (agent 가 stdout 파싱용)", "JSON output (for agents parsing stdout)"))]
    json: bool,

    // DEV-211 — help 문자열에 quest id 금지(누출 테스트).
    #[arg(long, global = true, requires = "json",
        help = tf!("JSON 을 한 줄로 (파이프 / jq / 로그 수집용). --json 필요", "Single-line JSON (for pipes / jq / log collection). Requires --json"))]
    compact: bool,

    #[command(subcommand)]
    command: Command,
}

/// JSON 직렬화 — 기본 pretty(2-space, 기존 호환), --compact 면 한 줄.
fn json_str<T: serde::Serialize>(v: &T) -> String {
    if JSON_COMPACT.load(std::sync::atomic::Ordering::Relaxed) {
        serde_json::to_string(v).unwrap()
    } else {
        serde_json::to_string_pretty(v).unwrap()
    }
}

/// DEV-290: 규칙/BOOK 사이드카 이력 출력 (quest history 와 톤 맞춤). op 은
/// create/update/delete/rename — rename 만 old→new 를 가진다.
fn print_sidecar_history(history: &[openguild_core::repo::history::HistoryEntry], json: bool) {
    if json {
        println!("{}", json_str(&history));
    } else if history.is_empty() {
        println!("{}", tf!("(이력 없음)", "(no history)"));
    } else {
        for h in history {
            let rel = openguild_core::time::format_relative(&h.ts).unwrap_or_else(|| "—".into());
            match (h.old.as_deref(), h.new.as_deref()) {
                (Some(o), Some(n)) => println!("{}  {:<10} [{}] {} → {}", h.ts, rel, h.op, o, n),
                _ => println!("{}  {:<10} [{}]", h.ts, rel, h.op),
            }
        }
        println!("-- {} {}", history.len(), tf!("건", "entries"));
    }
}

/// DEV-261: 예전엔 `serde_json::json!(...)` 로 만든 값을 `println!` 로 바로
/// Display 했는데, serde_json::Value 의 Display 가 항상 compact 라
/// `--compact` 플래그(JSON_COMPACT) 여부와 무관하게 늘 한 줄로 나오는 버그
/// 경로였다. 이 매크로로 강제로 `json_str` 를 거치게 해 pretty/compact 를
/// 실제로 존중하게 한다.
macro_rules! json_println {
    ($v:expr) => {
        println!("{}", json_str(&$v))
    };
}

// DEV-187: `update --check` — 위의 `tf!` 를 쓰므로 그 뒤에 둔다.
mod update_check;

// QuestCmd 가 ListQuery 등 큰 필터 구조체를 포함하므로 다른 variant 와 크기 차가
// 크지만, CLI 는 한 번 실행되고 끝 — 메모리 영향 무시 가능. 박싱 회피.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Command {
    // DEV-254: 최상위 help 요약 — doc 주석 대신 about = tf!() (locale 반응).
    #[command(about = tf!("현재 디렉토리를 길드로 초기화 (.guild 마커 파일 생성)", "Initialize the current directory as a guild (creates .guild marker)"))]
    Init {
        #[arg(long, help = tf!("길드 이름. 미지정 시 현재 디렉토리 이름 사용", "Guild name. Defaults to the current directory name"))]
        name: Option<String>,
    },
    #[command(about = tf!("퀘스트 관련 명령", "Quest commands"))]
    Quest {
        #[command(subcommand)]
        sub: QuestCmd,
    },
    // DEV-227: 다른 top-level 명사 그룹(quest/campaign/template/backup/check/
    // index/journal/rule)과의 단수형 일관성 위해 canonical 이름을 단수로 —
    // 기존 스크립트 호환 위해 복수형은 alias 로 유지. sub 도 다른 그룹처럼
    // 필수로 — bare 호출이 조용히 list 로 떨어지던 예전 관행(DEV-062) 제거,
    // `type list` 명시 필요.
    #[command(name = "type", alias = "types",
        about = tf!("퀘스트 타입 — 목록 / 추가 / 수정 / 삭제 / 이름 변경", "Quest types — list / add / update / delete / rename"))]
    Types {
        #[command(subcommand)]
        sub: TypesCmd,
    },
    #[command(name = "status", alias = "statuses",
        about = tf!("퀘스트 상태 — 목록 / 추가 / 수정 / 삭제 / 이름 변경", "Quest statuses — list / add / update / delete / rename"))]
    Statuses {
        #[command(subcommand)]
        sub: StatusesCmd,
    },
    #[command(about = tf!("캠페인 관련 명령", "Campaign commands"))]
    Campaign {
        #[command(subcommand)]
        sub: CampaignCmd,
    },
    // BUG-016: help 문자열에 quest id 노출 금지 — 기능 설명만.
    // DEV-227/DEV-231: canonical 단수형. rules 는 사용자 지시로 alias 도
    // 남기지 않고 완전 제거(type/status 의 복수형 alias 와 다른 결정) —
    // rules 는 원래 bare 호출에 하위호환 관행이 없었으니 남길 이유도 없음.
    #[command(name = "rule",
        about = tf!("길드 규칙 — `.guild/rules/{{slug}}.md` 다중 파일 CRUD", "Guild rules — multi-file CRUD over `.guild/rules/{{slug}}.md`"))]
    Rules {
        #[command(subcommand)]
        sub: RulesCmd,
    },
    #[command(about = tf!("도서관 — 프로젝트 참고문서/노트 (`.guild/library/`, 자체 BOOK 번호)", "Library — project reference docs/notes (`.guild/library/`, own BOOK numbers)"))]
    Library {
        #[command(subcommand)]
        sub: LibraryCmd,
    },
    #[command(about = tf!("태그 정의 카탈로그 (`.guild/tags/{{slug}}.toml`) — quest/도서관/규칙 공유", "Tag definition catalog (`.guild/tags/{{slug}}.toml`) — shared by quests/library/rules"))]
    Tag {
        #[command(subcommand)]
        sub: TagDefCmd,
    },
    #[command(about = tf!("번들 문서를 stdout 으로 출력 — 빌드에 embed 되어 파일 경로/읽기 권한 불필요 (agent 친화). `docs list` 목록, `docs show <name>` 목차, 전체는 --full, 특정 절은 --section", "Print bundled docs to stdout — embedded at build time, no file paths/permissions needed (agent friendly). `docs list` for the list, `docs show <name>` for the TOC, --full for the body, --section for one section"))]
    Docs {
        #[command(subcommand)]
        sub: DocsCmd,
    },
    #[command(about = tf!("CLI 출력 언어 — GUI 와 같은 위치(~/.openguild/locale.json)에 저장, 이후 모든 실행이 따름. 인자 없으면 현재 값 출력", "CLI output language — saved to ~/.openguild/locale.json (shared with GUI), applied to all runs. Prints current value if no arg"))]
    Locale {
        #[arg(help = tf!("ko | en — 미지정 시 현재 값 출력", "ko | en — prints current value if omitted"))]
        lang: Option<String>,
    },
    #[command(about = tf!("알림함 — 플러그인 알림과 실패를 다시 본다(비공개, .guild/notices/, gitignored)", "Notice inbox — plugin notices and failures, kept to read again (private, `.guild/notices/`, gitignored)"))]
    Notice {
        #[command(subcommand)]
        sub: NoticeCmd,
    },
    #[command(about = tf!("작업 기록 — 날짜/기간별 활동 타임라인 + 날짜별 노트", "Work log — activity timeline by date/range + per-day notes"))]
    Worklog {
        #[command(subcommand)]
        sub: WorklogCmd,
    },
    #[command(about = tf!("퀘스트 템플릿 — `.guild/templates/{{name}}.md`. `quest new --template` 으로 사용", "Quest templates — `.guild/templates/{{name}}.md`. Used via `quest new --template`"))]
    Template {
        #[command(subcommand)]
        sub: TemplateCmd,
    },
    #[command(about = tf!("서버 상태 확인 (health)", "Check server health"))]
    Ping,
    #[command(about = tf!("백업(스냅샷) — 생성 / 목록 / 삭제", "Backups (snapshots) — create / list / delete"))]
    Backup {
        #[command(subcommand)]
        sub: BackupCmd,
    },
    #[command(about = tf!("백업(스냅샷)으로 복원. `--at` 으로 journal replay 시점 복원", "Restore from a backup (snapshot). `--at` for point-in-time journal replay"))]
    Restore {
        #[arg(long, help = tf!("특정 timestamp (YYYYMMDD-HHMMSS). 미지정 시 최신 사용.", "A specific timestamp (YYYYMMDD-HHMMSS). Uses the latest if omitted."))]
        to: Option<String>,
        #[arg(long, conflicts_with = "to",
              help = tf!("시점 복원 — 최신 snapshot 복원 후 journal(AOF) 을 이 시각(ISO8601 UTC, 예 2026-06-27T00:15:00Z, 포함)까지 재적용. latest 키워드 = journal 전체 재적용(최신 상태로 복구). 내용 op(댓글/메모 본문)·type 변경·첨부가 낀 구간은 안전을 위해 거부됨.",
                         "Point-in-time restore — restores the latest snapshot, then replays journal (AOF) up to this time (ISO8601 UTC, e.g. 2026-06-27T00:15:00Z, inclusive). `latest` = replay the entire journal (restore to current state). Rejected for safety if the range includes content ops (comment/memo bodies), type changes, or attachments."))]
        at: Option<String>,
        #[arg(long, conflicts_with_all = ["to", "at"],
              help = tf!("길드 밖에 둔 백업 파일로 복원 — backup-archive 가 쌓아 둔 `시각.db` 등. 로컬 모드만.",
                         "Restore from a backup file kept outside the guild — e.g. a `timestamp.db` collected by backup-archive. Local mode only."))]
        file: Option<std::path::PathBuf>,
        #[arg(long, requires = "file",
              help = tf!("다른 길드의 백업으로 보여도 복원한다(--file 과 함께).", "Restore even if the file looks like another guild's backup (with --file)."))]
        force: bool,
    },
    #[command(about = tf!("파일 → index.db 캐시 재구축 (외부 편집 / git pull / restore 후 정합). `index rebuild` 와 동일", "Rebuild index.db cache from files (after external edits / git pull / restore). Same as `index rebuild`"))]
    Reindex,
    #[command(about = tf!("점검 — drift / counters / sidecars", "Checks — drift / counters / sidecars"))]
    Check {
        #[command(subcommand)]
        sub: CheckCmd,
    },
    // DEV-187: 앱은 스스로 업데이트를 확인하지만 CLI · 서버만 쓰면 알 길이 없었다. 길드와 상관없는 일이라
    // 길드 점검(`check`) 묶음이 아니라 최상위에 둔다.
    #[command(about = tf!("새 버전 확인 — 앱과 같은 latest.json 을 읽고 안내만 한다(설치는 아직 안 함). CLI · 서버는 늘 같은 버전이다.", "Check for a new version — reads the same latest.json as the app and only tells you (does not install yet). The CLI and server always share a version."))]
    Update {
        #[arg(long, help = tf!("확인만 한다 — 스크립트는 이것을 쓴다. 나중에 `update` 가 직접 바꾸게 되어도 이것은 확인만 한다.", "Only check — use this in scripts. Even once `update` can install by itself, this stays check-only."))]
        check: bool,
    },
    #[command(about = tf!("index.db 캐시 — rebuild / vacuum", "index.db cache — rebuild / vacuum"))]
    Index {
        #[command(subcommand)]
        sub: IndexCmd,
    },
    #[command(about = tf!(
        "강화된 검색 — 본문뿐 아니라 댓글 / 첨부 이름까지 훑는다. 메모는 개인 기록이라 --in memo 로 명시할 때만.",
        "Enhanced search — scans comments and attachment names, not just bodies. Memos are private: only with --in memo."
    ))]
    Search {
        #[arg(help = tf!("검색어. 공백으로 나뉜 토큰이 **모두** 있어야 매치(AND). `/…/` 토큰은 정규식(대소문자 무시) — 안의 공백은 \\s 로.", "Query. All whitespace-separated tokens must match (AND). A `/…/` token is a case-insensitive regex — write spaces inside it as \\s."))]
        query: Vec<String>,
        #[arg(long = "in", value_delimiter = ',', help = tf!(
            "검색 영역 (쉼표 구분): body / comment / attachment / memo. 기본은 memo 를 뺀 나머지 — 메모는 gitignore 되는 개인 기록이라 명시해야 포함된다.",
            "Fields to search (comma-separated): body / comment / attachment / memo. Defaults to everything except memo — memos are gitignored personal notes and must be requested explicitly."
        ))]
        r#in: Option<Vec<String>>,
        #[arg(long, help = tf!("최대 N 건.", "Max N hits."))]
        limit: Option<usize>,
    },
    #[command(about = tf!("길드 전체 댓글 횡단 검색 — quest + campaign, 기본 오래된 순 20개", "Search comments across the guild — quest + campaign, oldest 20 by default"))]
    Comments {
        #[arg(long, help = tf!("작성자 일치 (대소문자 무시 정확 일치).", "Exact author match (case-insensitive)."))]
        author: Option<String>,
        #[arg(long, help = tf!("이 시각 이후 작성분만 — ISO date (2026-06-01) 또는 datetime.", "Only entries created after this time — ISO date (2026-06-01) or datetime."))]
        since: Option<String>,
        #[arg(long, help = tf!("이 시각 이전 작성분만.", "Only entries created before this time."))]
        until: Option<String>,
        #[arg(long, help = tf!("body 부분 일치 (대소문자 · 띄어쓰기 무시).", "Partial match on body (ignores case and spaces)."))]
        grep: Option<String>,
        #[arg(long, help = tf!("토론(discussion) 댓글만 (quest 전용 플래그 — campaign 댓글 제외됨).", "Discussion comments only (quest-only flag — excludes campaign comments)."))]
        discussion: bool,
        #[arg(long, conflicts_with = "discussion", help = tf!("미해결 토론만 (discussion 포함).", "Unresolved discussions only (implies discussion)."))]
        unresolved: bool,
        // 퀘스트 목록과 같은 쿼리 문법 — 키만 댓글 것.
        #[arg(short = 'q', long = "query", value_name = "QUERY", allow_hyphen_values = true,
              help = tf!("쿼리로 거르기 — 예: 'author:claude discussion:unresolved created:>=2026-11-01'. 문법은 quest list -q 와 같다, 키 없는 낱말 = 본문 · 문서 번호 검색. 키: id(문서 안의 번호) · quest · campaign(달린 문서 — 번호 · 범위 · * · none) · author · parent(답글을 받은 댓글 번호, none = 답글 아닌 것) · discussion(unresolved · resolved · none) · created · updated(날짜 · <=시각(2026-11-01T10:00) · 범위) · body(부분일치, =값 은 완전일치). 다른 옵션과는 그리고로 합친다.",
                         "Filter with a query — e.g. 'author:claude discussion:unresolved created:>=2026-11-01'. Same grammar as quest list -q; bare words = search body and document id. Keys: id (number in the document), quest, campaign (the document — id, range, *, none), author, parent (number of the comment replied to, none = not a reply), discussion (unresolved, resolved, none), created, updated (date, <=time (2026-11-01T10:00), range), body (contains; =value is exact). ANDed with the other options."))]
        query: Option<String>,
        // DEV-262: quest comment list 와 옵션셋 통일.
        #[arg(long = "top-only", conflicts_with = "reply_to", help = tf!("top-level 댓글만 (답글 제외).", "Top-level comments only (excludes replies)."))]
        top_only: bool,
        #[arg(long = "reply-to", help = tf!("특정 entry 의 답글만 (entry_id).", "Only replies to a specific entry (entry_id)."))]
        reply_to: Option<i64>,
        #[arg(long, help = tf!("최신순 출력 (기본은 오래된 순 = 대화 흐름 — quest comment list 와 동일).", "Newest first (default is oldest first = conversation order, same as `quest comment list`)."))]
        reverse: bool,
        #[arg(long, conflicts_with = "reverse",
              help = tf!("같은 slug 끼리 묶어 답글을 부모 아래 들여쓰기 트리로 출력. --reverse 와 상호배타.",
                         "Group by slug and print replies as an indented tree under their parent. Mutually exclusive with --reverse."))]
        tree: bool,
        #[arg(long, default_value_t = 20, help = tf!("최대 N 개 (기본 20, 필터/정렬 적용 후).", "Max N entries (default 20, after filters/sort)."))]
        limit: usize,
        #[arg(long, help = tf!("첫 줄 60자 요약만 출력 (기본: 본문 전체 — quest comment list 와 동일). 여러 건 훑어볼 때만 사용 — 요약만 보고 답글 달았다가 뒷내용을 놓친 사고(2026-07-05)로 기본을 전체 출력으로 바꿈.",
                              "Print only a 60-char first-line summary (default: full body, same as `quest comment list`). Use only when skimming many entries — the default was changed to full output after an incident (2026-07-05) where replying based on the summary alone missed the rest of the content."))]
        summary: bool,
    },
    #[command(about = tf!("journal(AOF) — tail. (시점 복원 replay 는 `restore` 에서 처리)", "Journal (AOF) — tail. (point-in-time replay is handled by `restore`)"))]
    Journal {
        #[command(subcommand)]
        sub: JournalCmd,
    },
    #[command(about = tf!("legacy guild.db → .guild/quests/*.md 파일 진리원 구조로 일회성 이전", "One-time migration: legacy guild.db → .guild/quests/*.md file-truth layout"))]
    MigrateToFiles,
    #[command(about = tf!("길드 메타 / index.db / snapshot / journal 요약 (진단)", "Guild meta / index.db / snapshot / journal summary (diagnostics)"))]
    Info {
        #[arg(long, help = tf!("1 줄 요약만 (script / status bar 친화)", "One-line summary (script / status bar friendly)"))]
        brief: bool,
    },
    // DEV-319: 길드 자체(어느 길드를 열지)에 관한 명령 — 이 그룹은 특정 길드가
    // 열려있을 필요가 없다(quest/campaign 등과 다름). `--guild`/cwd 탐색보다
    // 먼저, Backend::new() 호출 전에 처리된다.
    #[command(about = tf!("길드 자체(어느 길드를 열지) 관련 명령 — 특정 길드를 열지 않고도 동작", "Commands about guilds themselves (which one to open) — work without opening a specific guild"))]
    Guild {
        #[command(subcommand)]
        sub: GuildCmd,
    },

    // DEV-378: 플러그인은 **이 기계에서** 남의 코드를 돌리는 일이라
    // 동의를 남길 방법이 없으면 영원히 안 돈다. 코어는 묻지 않으므로
    // (컴포넌트마다 묻는 법이 다르고 CLI 는 비대화형일 수 있다) 여기가 그
    // 자리다.
    // REQ-032: 설치본에는 예제가 안 들어간다 — 예제는 복사해 고치라고 두는 것이라
    // 설치 폴더에 있으면 고칠 수 없는 자리에 놓이고, 고치면 갱신 때 덮인다. 그래서
    // **어디 있는지를 말해 주는 것**이 설치본이 할 수 있는 전부다. 처음 쓰는 사람이
    // 보는 자리 둘에 같은 주소를 둔다 — 여기(도움말)와 앱의 플러그인 화면.
    #[command(about = tf!("플러그인 — 적재 상태 확인과 허용/철회. 정의는 .guild/plugins/ (git 공유), 동의는 이 기계에만 남는다.", "Plugins — inspect what is loaded and allow/revoke. Definitions live in .guild/plugins/ (shared via git); consent stays on this machine."),
        after_help = examples_hint())]
    Plugin {
        #[command(subcommand)]
        sub: PluginCmd,
    },

    // DEV-489: 플러그인이 구독하는 이벤트 — 목록과, 사람이 일으키는 커스텀 이벤트.
    #[command(about = tf!("이벤트 — 플러그인이 구독할 수 있는 이름 목록, 커스텀 이벤트 일으키기.", "Events — the names plugins can subscribe to, and firing a custom event."))]
    Event {
        #[command(subcommand)]
        sub: EventCmd,
    },
}

/// DEV-489: 이벤트 그룹.
#[derive(Subcommand, Clone)]
enum EventCmd {
    #[command(about = tf!("구독할 수 있는 이벤트 이름 목록 — 대상 종류, `pre` 여부, `with` 로 받을 수 있는 것.", "Event names you can subscribe to — subject kind, whether it has `pre`, what `with` can receive."))]
    List,
    #[command(about = tf!("커스텀 이벤트(`custom.이름`)를 일으킨다. 받은 줄이 끝날 때까지 기다리고, 플러그인의 notify 글을 표준 출력으로 찍는다. 실패한 줄이 있으면 1 로 끝난다.", "Fire a custom event (`custom.<name>`). Waits for the lines that take it, prints the plugins' notify text to stdout, and exits 1 if a line failed."))]
    Fire {
        #[arg(help = tf!("`custom.이름` — 내장 이벤트(바뀐 일 · guild.entered)는 직접 일으킬 수 없다.", "`custom.<name>` — built-in events (changes, guild.entered) cannot be fired by hand."))]
        name: String,
        #[arg(long, help = tf!("함께 보낼 값(JSON) — 플러그인에서 `e.data`.", "Value to send along (JSON) — `e.data` in the plugin."))]
        data: Option<String>,
        #[arg(long, default_value_t = 30, help = tf!("받은 줄을 기다리는 가장 긴 시간(초).", "Longest wait for the lines that take it (seconds)."))]
        timeout: u64,
    },
}

/// REQ-032: 예제가 어디 있는지.
///
/// 설치본에는 예제가 없다(복사해 고치라고 두는 것이라 설치 폴더에 있으면 안 된다). 주소를 정하는
/// 규칙(릴리스 빌드는 그 태그, 그 밖은 develop)은 앱과 같아야 하므로 코어 것을 쓴다 — 예전엔 여기
/// 따로 있어서 둘을 같이 고쳐야 했다.
pub fn examples_url() -> String {
    openguild_core::plugins::view::examples_url()
}

fn examples_hint() -> String {
    // DEV-496: 설명서는 설치본 안에 있다 — 만드는 사람(에이전트 포함)이 소스를 찾으러 가지 않게 먼저 알려 준다.
    tf!(
        "만드는 법 (설치본에 들어 있음):\n  openguild docs show plugin-guide --full   # 순서와 시험\n  openguild docs show plugins --full        # 필드 · 스크립트 함수 · 이벤트 전부\n\n처음이라면 예제부터 — 복사해서 고쳐 쓰세요 (설치본에는 안 들어갑니다):\n  {}",
        "How to write one (bundled with the install):\n  openguild docs show plugin-guide --full   # procedure and testing\n  openguild docs show plugins --full        # every field, script call and event\n\nNew to this? Start from the examples — copy one and edit (they are not shipped with the install):\n  {}",
        examples_url()
    )
}

/// DEV-378: 플러그인 그룹.
#[derive(Subcommand, Clone)]
enum PluginCmd {
    #[command(about = tf!("적재 상태 — 도는 것 / 동의 대기 / 깨진 정의.", "What is loaded — running / awaiting consent / broken definitions."))]
    List,
    #[command(about = tf!("플러그인을 이 기계에서 허용 (이름 하나, 또는 --all). --yes 없이 부르면 무엇에 동의하는지 보여주기만 한다.", "Allow a plugin on this machine (one name, or --all). Without --yes it only shows what you would be consenting to."))]
    Allow {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        name: Option<String>,
        /// BUG-288: 지금 있는 것 전부에 개별 동의를 남긴다 — 모드가 아니라, 뒤에 오는 것은 묻는다.
        #[arg(long, help = tf!("지금 있는 플러그인 전부 (앞으로 추가되는 것은 묻는다 — 그건 `trust`).", "Every plugin present now (ones added later still ask — that is `trust`)."))]
        all: bool,
        #[arg(long, help = tf!("보여준 내용대로 실제로 허용한다.", "Actually grant consent for what was shown."))]
        yes: bool,
    },
    #[command(about = tf!("동의 철회 (이름 하나, 또는 --all) — 다시 허용할 때까지 안 돈다. 자동 허용 중에도 먹는다.", "Revoke consent (one name, or --all) — it stops until allowed again, even with auto-allow on."))]
    Revoke {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        name: Option<String>,
        #[arg(long, help = tf!("지금 있는 플러그인 전부.", "Every plugin present now."))]
        all: bool,
    },
    // BUG-288: 예전 "통째 신뢰" 는 개별 철회까지 덮었다. 이제는 **자동 허용** — 새로 오거나
    // 바뀐 것도 묻지 않지만, 직접 철회한 것은 계속 안 돈다.
    #[command(about = tf!("자동 허용 켜기 (혼자 쓰는 길드용) — 새로 추가되거나 바뀐 플러그인도 묻지 않고 돈다. 직접 철회한 것은 제외.", "Turn on auto-allow (for solo guilds) — new or changed plugins run without asking, except ones you revoked."))]
    Trust {
        #[arg(long, help = tf!("정말로 자동 허용을 켠다.", "Really turn on auto-allow."))]
        yes: bool,
    },
    #[command(about = tf!("자동 허용 끄기 — 지금 돌던 것은 그대로 돌고, 앞으로 추가·변경되는 것은 묻는다.", "Turn off auto-allow — what runs now keeps running; later additions and changes ask again."))]
    Untrust,
    // DEV-399: 길드 밖 폴더도 가져다 쓴다 — 복사하지 않고 그 자리에서 적재한다.
    #[command(about = tf!("플러그인을 가져다 쓸 폴더(소스) — 등록 / 목록 / 해제.", "Folders to take plugins from (sources) — add / list / remove."))]
    Source {
        #[command(subcommand)]
        sub: PluginSourceCmd,
    },
    #[command(about = tf!("등록한 소스들이 내놓는 플러그인 목록 — 이 길드에서 쓰는 것에 표시.", "Plugins offered by the registered sources — marks the ones this guild uses."))]
    Available,
    #[command(about = tf!("소스의 플러그인을 이 길드에서 쓴다. 폴더 경로를 주면 소스 등록까지 한 번에. (돌리려면 `allow` 가 따로 필요하다)", "Use a plugin from a source in this guild. Given a folder path, registers the source too. (Running it still needs `allow`.)"))]
    Add {
        #[arg(help = tf!("`이름` / `이름@소스` / 폴더 경로.", "`name`, `name@source`, or a folder path."))]
        target: String,
    },
    #[command(about = tf!("이 길드에서 안 쓴다 — 목록에서 빠진다. 파일은 안 지운다.", "Stop using it in this guild — it leaves the list. Files are not deleted."))]
    Remove { name: String },
    #[command(about = tf!("(곧 없어짐 — `openguild event list` 를 쓰세요) 구독할 수 있는 이벤트 이름 목록.", "(Deprecated — use `openguild event list`) Event names you can subscribe to."))]
    Events,
    // DEV-411: 적재는 깨진 플러그인을 조용히 끄고 넘어간다 — 만드는 쪽에서는 왜 안 도는지
    // 목록의 한 줄로만 본다. 이건 반대로, 한 폴더를 붙잡고 다 말한다.
    #[command(about = tf!("정의를 검사한다 (폴더 하나, 또는 생략하면 이 길드 전부) — 돌리기 전에 오류·실수를 짚는다.", "Check a definition (one folder, or every plugin in this guild) — catches errors and likely mistakes before it runs."))]
    Check {
        #[arg(help = tf!("플러그인 폴더. 생략하면 이 길드가 읽는 것 전부.", "Plugin folder. Omit to check everything this guild loads."))]
        path: Option<String>,
    },
    // DEV-412: 시험은 **적힌 대로 도는지**를 본다 — 나가는 것 없이, 같은 실행 규칙으로.
    #[command(about = tf!("플러그인의 시험 스크립트를 돌린다 (폴더 하나, 또는 생략하면 이 길드 전부) — `*.test.rhai` 의 `test_` 함수들.", "Run a plugin's test scripts (one folder, or every plugin in this guild) — `test_` functions in `*.test.rhai`."))]
    Test {
        #[arg(help = tf!("플러그인 폴더. 생략하면 이 길드가 읽는 것 전부.", "Plugin folder. Omit to test everything this guild loads."))]
        path: Option<String>,
    },
    #[command(about = tf!("편집기용 스키마 파일을 내놓는다 — plugin.toml 자동 완성과 오류 표시.", "Print the editor schema for plugin.toml — autocomplete and inline errors."))]
    Schema {
        #[arg(long, help = tf!("이 파일에 쓴다 (생략하면 화면에).", "Write to this file (default: stdout)."))]
        out: Option<String>,
    },
    // DEV-394: 자동 감지는 안 한다 — 손보는 중인 정의가 저장되는 순간 돌기 시작하면 안 된다.
    #[command(about = tf!("도는 서버가 플러그인을 다시 읽게 한다 (`--remote`, 서버와 같은 기계에서만). 바뀐 정의는 다시 동의를 받는다.", "Make a running server reload its plugins (`--remote`, from the server's own machine only). Changed definitions need consent again."))]
    Reload,
    // REQ-021: 값은 **stdin 으로** 받는다. 인자로 받으면 토큰이 셸 히스토리와
    // 프로세스 목록(`ps`)에 그대로 남는다.
    #[command(about = tf!("플러그인 설정값 보기 — 비밀값은 가려서 보여준다.", "Show a plugin's configured values — secrets are masked."))]
    Config { name: String },
    #[command(about = tf!("설정값 지정. 값은 stdin 으로 받는다 (셸 히스토리에 안 남는다): `echo -n <값> | openguild plugin set <이름> <키>`", "Set a value. The value is read from stdin so it never reaches your shell history: `echo -n <value> | openguild plugin set <name> <key>`"))]
    Set { name: String, key: String },
    #[command(about = tf!("설정값 지우기 — 정의의 기본값이나 환경변수로 돌아간다.", "Clear a value — it falls back to the definition's default or the environment."))]
    Unset { name: String, key: String },
}

/// DEV-319: 길드(어느 길드를 열지) 그룹. Backend/Store 무관 — recents.json 만 읽는다.
#[derive(Subcommand, Clone)]
enum GuildCmd {
    #[command(about = tf!("데스크톱 앱에서 최근 연 길드 목록 (이름 + 경로, CLI 로 쓴 길드는 안 나온다). `--guild <이름>` 에 쓸 수 있는 이름이 여기 나온다.", "Guilds recently opened in the desktop app (name + path; CLI use does not add to it). Names usable with `--guild <name>` are listed here."))]
    List,
}

/// DEV-177: 무결성 점검 그룹.
#[derive(Subcommand)]
enum CheckCmd {
    #[command(about = tf!("외부 편집 / 손상으로 index.db 가 파일과 어긋났는지 검사 (--resync 면 다시 색인).", "Check whether index.db has drifted from the files due to external edits/corruption (+ optional auto-resync)."))]
    Drift {
        #[arg(long, help = tf!("발견된 drift 를 자동으로 reindex 로 해소 (기본: 보고만).", "Automatically resolve found drift via reindex (default: report only)."))]
        resync: bool,
    },
    #[command(about = tf!("type · 캠페인의 last_number 가 실제 가장 큰 번호보다 작지 않은지 검사 (--fix 면 보정).", "Check that each type's and the campaign last_number is not below the actual max number (+ optional auto-fix)."))]
    Counters {
        #[arg(long, help = tf!("발견된 불일치를 파일 + SQL 에 직접 보정 (기본: 보고만).", "Fix found mismatches directly in files + SQL (default: report only)."))]
        fix: bool,
    },
    #[command(about = tf!("주인 없는 댓글 · 메모 · 첨부 파일 찾기 — 문서(`이름.md`)가 없는 것. 보고만 한다.", "Find comment/memo/attachment files whose document (`name.md`) is missing. Report only."))]
    Sidecars,
}

/// DEV-177: index.db 캐시 그룹.
#[derive(Subcommand)]
enum IndexCmd {
    #[command(about = tf!("파일 → index.db 캐시 재구축 (top-level `reindex` 와 동일).", "Rebuild the index.db cache from files (same as the top-level `reindex`)."))]
    Rebuild,
    #[command(about = tf!("SQLite VACUUM — index.db 의 dead row 제거 + 파일 크기 정리.", "SQLite VACUUM — removes dead rows from index.db and shrinks the file."))]
    Vacuum,
}

/// DEV-177: journal(AOF) 그룹. (replay 는 restore 에서 — DEV-022)
#[derive(Subcommand)]
enum JournalCmd {
    #[command(about = tf!("journal.db 의 최근 N 개 op 출력 (debug / audit 용).", "Print the most recent N ops from journal.db (for debug/audit)."))]
    Tail {
        #[arg(short = 'n', long, default_value_t = 50, help = tf!("출력할 row 수 (기본 50).", "Number of rows to print (default 50)."))]
        count: i64,
    },
}

/// DEV-176: 백업(스냅샷) 서브커맨드 — 다른 명사 그룹(quest/campaign…)과 통일.
#[derive(Subcommand)]
enum BackupCmd {
    #[command(about = tf!("백업(스냅샷) 즉시 생성 (quest/campaign 의 `new` 와 통일).", "Create a backup (snapshot) immediately (consistent with quest/campaign's `new`)."))]
    New,
    #[command(about = tf!("사용 가능한 백업 목록 (오래된 순)", "List available backups (oldest first)"))]
    List,
    #[command(name = "remove", about = tf!("특정 백업 삭제", "Delete a specific backup"))]
    Rm {
        #[arg(help = tf!("삭제할 timestamp (`YYYYMMDD-HHMMSS`). `backup list` 로 확인.", "Timestamp to delete (`YYYYMMDD-HHMMSS`). Check with `backup list`."))]
        timestamp: String,
    },
}

#[derive(Subcommand)]
enum QuestCmd {
    // DEV-254: help 도 locale 반응 — doc 주석 대신 about/help = tf!() (런타임 평가).
    #[command(about = tf!("퀘스트 목록 (인자 없으면 전체 alive, id DESC).", "Quest list (all alive quests, id DESC, if no args)."))]
    List {
        #[arg(long = "type", value_name = "PREFIX",
              value_delimiter = ',', num_args = 1..,
              help = tf!("타입 prefix 필터 — DEV / BUG / REQ. 다중 입력 가능: --type DEV BUG (공백), --type DEV,BUG (콤마), --type DEV --type BUG. 대소문자 무시.",
                         "Type prefix filter — DEV / BUG / REQ. Multiple: --type DEV BUG (space), --type DEV,BUG (comma), --type DEV --type BUG (repeat). Case-insensitive."))]
        type_prefix: Vec<String>,
        #[arg(long, value_delimiter = ',', num_args = 1..,
              help = tf!("상태 필터 — name_en (Open / In Progress) 또는 slug (open / in_progress / in-progress). 다중 입력: 공백 / 콤마 / 반복. 대소문자 / 공백 / _ / - 무시.",
                         "Status filter — name_en (Open / In Progress) or slug (open / in_progress / in-progress). Multiple: space / comma / repeat. Case/space/_/- insensitive."))]
        status: Vec<String>,
        #[arg(long, help = tf!("urgency 필터 — 단일 (2), 다중 CSV (1,2), 범위 (1-3). 1=Critical, 4=Low.", "Urgency filter — single (2), CSV (1,2), range (1-3). 1=Critical, 4=Low."))]
        urgency: Option<String>,
        #[arg(long = "created-after", value_name = "ISO",
              help = tf!("생성 시점 ≥ ISO date (2026-05-15 또는 2026-05-15T10:00:00Z).", "Created at ≥ ISO date (2026-05-15 or 2026-05-15T10:00:00Z)."))]
        created_after: Option<String>,
        #[arg(long = "created-before", value_name = "ISO", help = tf!("생성 시점 ≤ ISO date.", "Created at ≤ ISO date."))]
        created_before: Option<String>,
        #[arg(long = "updated-after", value_name = "ISO", help = tf!("갱신 시점 ≥ ISO date.", "Updated at ≥ ISO date."))]
        updated_after: Option<String>,
        #[arg(long = "updated-before", value_name = "ISO", help = tf!("갱신 시점 ≤ ISO date.", "Updated at ≤ ISO date."))]
        updated_before: Option<String>,
        // DEV-448: 댓글은 갱신 시점을 안 바꾼다 — 댓글이 달린 때는 따로 거른다.
        #[arg(long = "commented-after", value_name = "ISO",
              help = tf!("마지막 댓글 시점 ≥ ISO date — 그 뒤 댓글이 달린 것. 댓글은 갱신 시점(--updated-after)을 안 바꾼다.",
                         "Last comment at ≥ ISO date — commented since then. Comments do not change the updated time (--updated-after)."))]
        commented_after: Option<String>,
        #[arg(long = "commented-before", value_name = "ISO",
              help = tf!("마지막 댓글 시점 ≤ ISO date — 그 뒤로 댓글이 없는 것(댓글이 아예 없는 것은 빠진다).",
                         "Last comment at ≤ ISO date — no comments since then (quests with no comments are left out)."))]
        commented_before: Option<String>,
        // `--parent` 는 쿼리의 `parent:` · `quest add --parent` 와 같은 이름.
        #[arg(long = "child-of", visible_alias = "parent", value_name = "SLUG", conflicts_with = "no_parent",
              help = tf!("자식 표시 — 지정 quest slug 가 parent 인 직계 자식들만 보여줌. (--no-parent 와 상호배타.)",
                         "Show children — only direct children of the given quest slug. (Mutually exclusive with --no-parent.)"))]
        child_of: Option<String>,
        #[arg(long, help = tf!("top-level (parent 없는) quest 만.", "Top-level quests only (no parent)."))]
        no_parent: bool,
        #[arg(long = "has-prereq", conflicts_with = "no_prereq", help = tf!("선행 quest 가 1개 이상 있는 quest 만.", "Only quests with 1+ prerequisite."))]
        has_prereq: bool,
        #[arg(long = "no-prereq", help = tf!("선행 quest 가 없는 quest 만.", "Only quests with no prerequisites."))]
        no_prereq: bool,
        // 쿼리의 `child:` 와 같은 이름.
        #[arg(long = "has-child", conflicts_with = "no_child", help = tf!("자식 quest 가 1개 이상 있는 quest 만.", "Only quests with 1+ child quest."))]
        has_child: bool,
        #[arg(long = "no-child", help = tf!("자식 quest 가 없는 leaf quest 만.", "Only leaf quests (no child quests)."))]
        no_child: bool,
        #[arg(long, help = tf!("title / description 부분 일치 검색(대소문자 · 띄어쓰기 무시). 공백 split AND.", "Partial match on title / description (ignores case and spaces). Space-separated tokens are AND'd."))]
        search: Option<String>,
        #[arg(long = "title-only", help = tf!("search 검색을 title 만으로 제한. description 제외.", "Limit `search` to title only, excluding description."))]
        title_only: bool,
        #[arg(long = "search-comments", help = tf!(
            "search 대상을 댓글 본문까지 넓힘. 기본 검색을 대체하지 않고 더한다.",
            "Widen `search` to include comment bodies. Adds to the default search rather than replacing it."
        ))]
        search_comments: bool,
        #[arg(long = "search-attachments", help = tf!(
            "search 대상을 첨부 **파일 이름**까지 넓힘 (내용은 아님).",
            "Widen `search` to include attachment **file names** (not contents)."
        ))]
        search_attachments: bool,
        // REQ-027 후속(admin "cli는?"): 화면에만 있던 태그 필터를 CLI 에도.
        #[arg(long, value_delimiter = ',', num_args = 1..,
              help = tf!("태그 필터 — 여러 개면 **모두 가진 것만**(AND). 다중 입력: --tag a,b 또는 --tag a --tag b.",
                         "Tag filter — with several, only quests having **all** of them (AND). Multiple: --tag a,b or --tag a --tag b."))]
        tag: Vec<String>,
        // DEV-446 (REQ-039): 쿼리 문법 — 해석은 코어 한 곳(`openguild_core::query`).
        // `-tag:wip` 처럼 `-` 로 시작하는 쿼리를 옵션으로 읽지 않게 한다.
        #[arg(short = 'q', long = "query", value_name = "QUERY", allow_hyphen_values = true,
              help = tf!("쿼리로 거르기 — 예: 'status:any(open, testing) (tag:ui | due:overdue) -tag:wip urgency:1..=2 로그인'. 띄어 쓰면 그리고(& · AND), | 나 OR = 또는, 앞의 - = 아닌 것, ( ) 로 묶기, 여러 값 = any(a, b) 하나라도 · all(a, b) 모두 · only(a, b) 정확히 이것들만, 범위 a..b(끝 제외) · a..=b(끝 포함), * = 아무 글, /정규식/(대소문자 무시), 키 없는 낱말 = 검색. 키: id(번호 · 범위 · DEV-*) · status · type · tag · campaign(번호 또는 none) · urgency(2 · 1..=3 · <=2) · due(overdue · none · <=날짜 · 날짜..날짜) · required_due · desired_due · campaign_end(값은 due 와 같음) · parent · child · prereq · successor(번호 또는 none) · discussion(unresolved · resolved · none) · created · updated(날짜 · <=날짜 · 범위 · >=시각) · commented(마지막 댓글 — >=날짜 · <시각(2026-11-01T10:00) · none; 댓글은 갱신 시점을 안 바꾼다) · title · body(부분일치, =값 은 완전일치). 다른 옵션과는 그리고로 합친다.",
                         "Filter with a query — e.g. 'status:any(open, testing) (tag:ui | due:overdue) -tag:wip urgency:1..=2 login'. Separate terms = AND (& · AND), | or OR = OR, leading - = NOT, group with ( ), several values = any(a, b) one of them · all(a, b) all of them · only(a, b) exactly these, range a..b (end excluded) · a..=b (end included), * = any text, /regex/ (case-insensitive), bare words = search. Keys: id (an id, a range, DEV-*), status, type, tag, campaign (id or none), urgency (2, 1..=3, <=2), due (overdue, none, <=date, date..date), required_due, desired_due, campaign_end (same values as due), parent, child, prereq, successor (id or none), discussion (unresolved, resolved, none), created, updated (date, <=date, range, >=time), commented (the last comment — >=date, <time (2026-11-01T10:00), none; comments do not change the updated time), title, body (contains; =value is exact). ANDed with the other options."))]
        query: Option<String>,
        #[arg(long, value_delimiter = ',', num_args = 1..,
              help = tf!("정렬 키 — id (기본) / urgency / status / updated / created. 다중 입력 가능 (--sort urgency,id 또는 --sort urgency id). 대소문자 무시.",
                         "Sort key — id (default) / urgency / status / updated / created. Multiple: --sort urgency,id or --sort urgency id. Case-insensitive."))]
        sort: Vec<String>,
        #[arg(long, help = tf!("정렬 방향 전체 토글 — 모든 sort 키의 기본 방향 뒤집음.", "Reverse all sort directions."))]
        reverse: bool,
        #[arg(long, help = tf!("결과 최대 행 수.", "Max result rows."))]
        limit: Option<i64>,
        #[arg(long, help = tf!("페이지네이션 offset.", "Pagination offset."))]
        offset: Option<i64>,
        #[arg(long, conflicts_with = "count",
              help = tf!("quest_id (slug) 만 한 줄씩 출력 — xargs / pipe 친화. --count 와 상호배타. --json 과는 무시되고 정상 JSON 출력.",
                         "Print quest_id (slug) only, one per line — xargs/pipe friendly. Mutually exclusive with --count. Ignored with --json (normal JSON is printed)."))]
        id_only: bool,
        #[arg(long, help = tf!("매칭 개수만 정수로 출력. --id-only 와 상호배타.", "Print only the match count as an integer. Mutually exclusive with --id-only."))]
        count: bool,
        // BUG-016: doc 에 quest_id prefix 누출 금지.
        #[arg(long, help = tf!("tree 모드 — root quest 부터 들여쓰기로 자식 표시. 기본 flat. --id-only / --count / --json 과 함께 쓰면 무시 (구조화 출력 우선).",
                               "Tree mode — indent children under root quests. Flat by default. Ignored with --id-only / --count / --json (structured output wins)."))]
        tree: bool,
        // BUG-251: `json` 은 전역 인자라 clap 의 conflicts_with 대상이 못 된다
        // (debug assert 가 subcommand 스코프에서 못 찾음) — 핸들러에서 수동 검증.
        // 이 주석은 원래 있던 것인데 REQ-005 에서 "실제로는 된다" 며 지웠다가
        // CI 에서 되돌아왔다. 릴리즈 빌드에는 그 assert 가 없어서 로컬 실측이
        // 통과했던 것이다.
        #[arg(long, conflicts_with_all = ["tree", "id_only", "count"],
              help = tf!("정렬된 표(헤더 + 컬럼 정렬)로 출력 — 사람용. --json/--tree 와 상호배타.", "Aligned table output (header + columns) — for humans. Mutually exclusive with --json/--tree."))]
        table: bool,
    },
    #[command(about = tf!("퀘스트 검색 — title / description / slug 부분 일치 (대소문자 · 띄어쓰기 무시, 공백 split AND). 사실상 `list --search` 의 별칭이지만 발견성을 위해 단독 명령으로 노출.",
                          "Quest search — partial match on title/description/slug (ignores case and spaces; space-separated AND). Effectively an alias for `list --search`, exposed as its own command for discoverability."))]
    Search {
        #[arg(help = tf!("검색 키워드. 다중 토큰은 공백 구분 (AND).", "Search keyword(s). Multiple tokens are space-separated (AND)."))]
        query: String,
        #[arg(long = "title-only", help = tf!("title 만 검사 (description / slug 도 매치하는 기본 동작 비활성). 단 slug 매치는 항상 유지 (메타 정보).",
                                              "Search title only (disables the default match on description/slug). Slug match is always kept (metadata)."))]
        title_only: bool,
        #[arg(long, help = tf!("결과 최대 행 수.", "Max result rows."))]
        limit: Option<i64>,
        #[arg(long = "id-only", conflicts_with = "count", help = tf!("id (slug) 만 출력 — script 친화.", "Print id (slug) only — script friendly."))]
        id_only: bool,
        #[arg(long, help = tf!("매칭 개수만 정수로 출력.", "Print only the match count as an integer."))]
        count: bool,
    },
    #[command(about = tf!("퀘스트 상세 (슬러그로 조회).", "Quest detail (lookup by slug)."))]
    Show {
        slug: String,
        // DEV-347: 여러 개를 한 번에 받는다 (`--field title status parent`).
        // 하나만 주면 값만 그대로 출력(기존 동작 — 파이프 친화), 여러 개면
        // `field: value` 형태로 준다.
        #[arg(long, value_name = "FIELD", num_args = 1..,
              help = tf!("지정한 필드만 출력 (script / pipe 친화, 여러 개 가능). 사용 가능: id / title / status / status_ko / status_slug / urgency / description / type / parent / children / prerequisites / successors / created_at / updated_at / version. 하나면 값만, 여러 개면 `필드: 값`.",
                         "Print only the given fields (script/pipe friendly, repeatable). Available: id / title / status / status_ko / status_slug / urgency / description / type / parent / children / prerequisites / successors / created_at / updated_at / version. One field prints the bare value; several print `field: value`."))]
        field: Vec<String>,
        // DEV-347: 기본 출력은 요약. 예전의 전부 쏟아내던 형식은 여기로.
        #[arg(long, help = tf!("본문·관계·태그·기한까지 전체 출력 (예전 기본 형식).",
                               "Print everything — body, relations, tags, due dates (the old default)."))]
        full: bool,
    },
    #[command(about = tf!("quest 의 변경 이력 — 최신 → 과거 순.", "Quest change history — newest to oldest."))]
    History { slug: String },
    #[command(about = tf!("새 퀘스트 생성", "Create a new quest"))]
    New {
        #[arg(long = "type", value_name = "PREFIX",
              help = tf!("타입 prefix (DEV / BUG / REQ ...). --template 의 type 으로 대체 가능.", "Type prefix (DEV / BUG / REQ ...). Can be overridden by --template's type."))]
        type_prefix: Option<String>,
        #[arg(long, help = tf!("제목. --template 의 title 로 대체 가능.", "Title. Can be overridden by --template's title."))]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long = "description-file", conflicts_with = "description",
              help = tf!("본문을 UTF-8 파일에서 읽기 — 한글 인코딩/따옴표 이스케이프/-- 로 시작하는 본문의 플래그 오인 회피 (comment add --file 관례).",
                         "Read the body from a UTF-8 file — avoids Korean encoding/quote-escaping issues and flag misparsing for bodies starting with `--` (same convention as `comment add --file`)."))]
        description_file: Option<std::path::PathBuf>,
        #[arg(long, help = tf!("1=Critical 2=High 3=Medium 4=Low (기본 3, 템플릿이 있으면 그 값)", "1=Critical 2=High 3=Medium 4=Low (default 3, or the template's value if set)"))]
        urgency: Option<i64>,
        #[arg(long, help = tf!("부모 퀘스트 슬러그 (서브퀘스트로 생성)", "Parent quest slug (creates as a sub-quest)"))]
        parent: Option<String>,
        // 생성과 선행 지정이 갈라져 있으면(만든 뒤 `prereq add` 를 따로 실행)
        // 그 단계를 그냥 건너뛰게 된다 — 본문에 링크만 적고 관계는 안 걸리는
        // 일이 실제로 반복됐다. 한 번에 끝낼 수 있게 한다.
        #[arg(long, value_delimiter = ',', num_args = 1..,
              help = tf!("선행 퀘스트 슬러그 (쉼표 구분 다중 가능). 생성 직후 선행 관계로 연결.",
                         "Prerequisite quest slug(s), comma-separated. Linked right after creation."))]
        prereq: Vec<String>,
        #[arg(long, help = tf!("템플릿 이름 (.guild/templates/{{name}}.md). 명시 옵션이 템플릿보다 우선.", "Template name (`.guild/templates/{{name}}.md`). Explicit options override the template."))]
        template: Option<String>,
    },
    #[command(about = tf!("수정 (제공된 필드만)", "Update (only the fields provided)"))]
    Update {
        slug: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long = "description-file", conflicts_with = "description",
              help = tf!("본문을 UTF-8 파일에서 읽기 (--description 과 상호배타).", "Read the body from a UTF-8 file (mutually exclusive with --description)."))]
        description_file: Option<std::path::PathBuf>,
        #[arg(long)]
        urgency: Option<i64>,
        #[arg(long = "base-version", help = tf!("편집을 시작할 때 본 번호(show 의 version) — 그사이 바뀌었으면 저장하지 않고 0 아닌 종료 코드로 지금 내용을 보여 준다.",
              "The version you started from (`show` prints it) — if it changed since, nothing is saved and the current content is shown with a non-zero exit code."))]
        base_version: Option<u64>,
        #[arg(long, help = tf!("실제 수정 대신 변경 미리보기만 출력", "Preview the change instead of applying it"))]
        dry_run: bool,
    },
    #[command(about = tf!("삭제 (soft delete — restore 가능). 안전장치: --yes 없으면 거부", "Delete (soft delete — restorable). Safety: rejected without --yes"))]
    Delete {
        slug: String,
        #[arg(long, value_delimiter = ',', help = tf!("같이 삭제할 직계 자식 슬러그 (콤마 구분)", "Direct child slugs to delete along with it (comma-separated)"))]
        cascade: Vec<String>,
        #[arg(long, help = tf!("실제 실행 대신 영향 미리보기만 출력 (변경 X)", "Preview the impact instead of executing (no changes)"))]
        dry_run: bool,
        #[arg(long, help = tf!("삭제를 명시적으로 승인. dry-run 이 아닌 모든 실제 삭제에 필수.", "Explicitly confirm the deletion. Required for any real (non-dry-run) delete."))]
        yes: bool,
    },
    #[command(about = tf!("삭제된(soft deleted) 퀘스트 목록", "List soft-deleted quests"))]
    Deleted {
        // REQ-005: 도움말이 "상호배타" 라고 적혀 있는데 `quest list` 만 실제로
        // 막고 나머지는 --table 을 조용히 무시하고 JSON 을 냈다 — 같은 플래그
        // 조합에 서브커맨드마다 다른 (문서화되지 않은) 동작이라 스크립트
        // 작성자가 당한다. 핸들러에서 `ensure_table_json_exclusive` 로 통일한다.
        //
        // BUG-251: 여기에 `conflicts_with = "json"` 을 쓸 수 없다 — `json` 은
        // 전역 인자라 서브커맨드 스코프에서 clap 이 못 찾고, **debug 빌드에서만**
        // 도는 assertion 이 터진다("Argument or group 'json' ... does not exist").
        // 릴리즈 빌드로 검증하면 조용히 통과해서 CI(debug)에서만 드러난다.
        #[arg(long, help = tf!("정렬된 표(헤더 + 컬럼)로 출력 — 사람용. --json 과 상호배타.", "Aligned table output (header + columns) — for humans. Mutually exclusive with --json."))]
        table: bool,
    },
    #[command(about = tf!("삭제된 퀘스트 복원", "Restore a deleted quest"))]
    Restore { slug: String },
    #[command(about = tf!("현재 상태 출력. status 인자 지정 시 변경도 가능 — deprecated, `move` 사용 권장.",
                          "Print current status. Can also change it if the status arg is given — deprecated, use `move` instead."))]
    Status {
        slug: String,
        #[arg(help = tf!("(deprecated) 상태 변경 — 새 명령 quest move <slug> <status> 사용. 인자 미지정 시 현재 상태만 출력.",
                         "(deprecated) Change status — use the new `quest move <slug> <status>` command. Prints current status only if omitted."))]
        status: Option<String>,
    },
    #[command(about = tf!("상태 변경. status: name_en / slug / ID.", "Change status. status: name_en / slug / ID."))]
    Move { slug: String, status: String },
    #[command(about = tf!("타입 변경 — 퀘스트가 새 타입의 다음 번호를 받는다(옛 → 새 번호를 출력). 댓글 · 메모 · 첨부 · 보드 위치가 따라간다.",
                          "Change the type — the quest gets the next number of the new type (prints old → new). Comments, memo, attachments and board position follow."))]
    Retype {
        slug: String,
        #[arg(help = tf!("새 타입 prefix (대소문자 무시). `openguild type list` 참고.", "New type prefix (case-insensitive). See `openguild type list`."))]
        type_prefix: String,
    },
    #[command(about = tf!("상태를 In Progress 로 변경", "Change status to In Progress"))]
    Start { slug: String },
    #[command(about = tf!("상태를 Done 으로 변경", "Change status to Done"))]
    Done { slug: String },
    #[command(about = tf!("상태를 Open 으로 변경", "Change status to Open"))]
    Reopen { slug: String },
    #[command(about = tf!("부모 변경 (slug 또는 --detach)", "Change parent (slug or --detach)"))]
    Parent {
        slug: String,
        #[arg(help = tf!("새 부모 슬러그", "New parent slug"))]
        parent: Option<String>,
        #[arg(long, help = tf!("부모에서 분리", "Detach from parent"))]
        detach: bool,
    },
    #[command(about = tf!("선행 퀘스트 관리", "Manage prerequisite quests"))]
    Prereq {
        #[command(subcommand)]
        sub: PrereqCmd,
    },
    // BUG-037: doc comment 의 quest id (DEV-076) 가 clap help 로 leak — 외부에
    // 노출되면 안 됨. 일반 doc comment 는 plain 코멘트로 변경.
    #[command(about = tf!("희망 / 필수 기한 조회 / 설정 / 해제. 인자 없으면 현재 상태 출력. --desired / --required 로 설정. --clear-desired / --clear-required 로 해제.",
                          "View/set/clear desired/required due dates. Prints current state if no args. Set via --desired / --required. Clear via --clear-desired / --clear-required."))]
    Due {
        slug: String,
        #[arg(long, value_name = "YYYY-MM-DD", conflicts_with = "clear_desired",
              help = tf!("희망 기한 — YYYY-MM-DD. 정보성 (Home 임박 판단에는 사용 안 함).", "Desired due date — YYYY-MM-DD. Informational only (not used for Home's upcoming-deadline logic)."))]
        desired: Option<String>,
        #[arg(long, value_name = "YYYY-MM-DD", conflicts_with = "clear_required",
              help = tf!("필수 기한 — YYYY-MM-DD. Home \"마감 임박\" / \"Overdue\" 섹션의 기준.", "Required due date — YYYY-MM-DD. Basis for Home's \"upcoming\"/\"overdue\" sections."))]
        required: Option<String>,
        #[arg(long = "clear-desired", help = tf!("희망 기한 해제 (NULL).", "Clear the desired due date (NULL)."))]
        clear_desired: bool,
        #[arg(long = "clear-required", help = tf!("필수 기한 해제 (NULL).", "Clear the required due date (NULL)."))]
        clear_required: bool,
    },
    // BUG-016: quest_id leak 방지 — about 에는 기능 설명만.
    #[command(about = tf!("댓글 (entry 단위, 공개) — list / show / add / edit / remove. 진리원: .guild/quests/{{slug}}.comments.md (git tracked).",
                          "Comments (per-entry, public) — list / show / add / edit / remove. Source of truth: `.guild/quests/{{slug}}.comments.md` (git tracked)."))]
    Comment {
        #[command(subcommand)]
        sub: CommentCmd,
    },
    #[command(about = tf!("첨부 (본문과 별개 섹션) — list / add / remove. 진리원: .guild/quests/{{slug}}.attachments.json + .guild/attachments/.",
                          "Attachments (separate from the body) — list / add / remove. Source of truth: `.guild/quests/{{slug}}.attachments.json` + `.guild/attachments/`."))]
    Attach {
        #[command(subcommand)]
        sub: AttachCmd,
    },
    #[command(about = tf!("메모 (단일 텍스트, 비공개) — show / set / clear. 진리원: .guild/quests/{{slug}}.memo.md (gitignored).",
                          "Memo (single private text) — show / set / clear. Source of truth: `.guild/quests/{{slug}}.memo.md` (gitignored)."))]
    Memo {
        #[command(subcommand)]
        sub: MemoCmd,
    },
    // DEV-449: 앱 · 웹에서 칠한 형광펜(DEV-443) — 에이전트가 사용자가 중요하게 본 곳을 보고, 시키면 칠한다.
    #[command(about = tf!("형광펜 — list / add / remove. 읽기 화면에서 칠한 곳(비공개, .guild/highlights/, gitignored).",
                          "Highlights — list / add / remove. Marks in the reading view (private, `.guild/highlights/`, gitignored)."))]
    Highlight {
        #[command(subcommand)]
        sub: HighlightCmd,
    },
    // DEV-501: 앱 · 서버의 "이 문서를 참고하는 문서" 와 같은 목록.
    #[command(about = tf!("이 문서를 참고하는 문서 — 본문 · 댓글에 [[이 문서]] 를 적은 퀘스트 · 캠페인 · 규칙 · 도서관.",
                          "Documents that reference this one — quests, campaigns, rules and library docs whose body or comments link to it with [[..]]."))]
    Backlinks { id: String },
    // BUG-016: doc 에 quest_id prefix 누출 X.
    #[command(about = tf!("태그 — list / add / remove / set. frontmatter 가 진리원.", "Tags — list / add / remove / set. Frontmatter is the source of truth."))]
    Tag {
        #[command(subcommand)]
        sub: TagCmd,
    },
}

#[derive(Subcommand)]
enum TagCmd {
    #[command(about = tf!("현재 quest 의 tag 목록 (공백 구분 1줄).", "List the current quest's tags (space-separated, one line)."))]
    List { slug: String },
    #[command(about = tf!("tag 1개 또는 여러 개 추가 (기존과 합쳐 dedupe).", "Add one or more tags (merged with existing, deduped)."))]
    Add {
        slug: String,
        #[arg(required = true, num_args = 1.., help = tf!("추가할 tag 들. 공백 구분 또는 여러 인자.", "Tags to add. Space-separated or multiple args."))]
        tags: Vec<String>,
    },
    #[command(name = "remove", about = tf!("tag 1개 또는 여러 개 제거 (없는 건 무시).", "Remove one or more tags (ignores tags that don't exist)."))]
    Rm {
        slug: String,
        #[arg(required = true, num_args = 1.., help = tf!("제거할 tag 들.", "Tags to remove."))]
        tags: Vec<String>,
    },
    #[command(about = tf!("tag 전체 교체 (기존 모두 삭제 후 인자만). 인자 0 개 = 전체 삭제.", "Replace all tags (removes existing, keeps only the given args). 0 args = remove all."))]
    Set {
        slug: String,
        #[arg(help = tf!("새 tag 들 (공백 구분 또는 여러 인자).", "New tags (space-separated or multiple args)."))]
        tags: Vec<String>,
    },
}

/// DEV-060: 퀘스트 템플릿.
#[derive(Subcommand)]
enum TemplateCmd {
    #[command(about = tf!("템플릿 목록 (이름 / 기본값 요약).", "Template list (name / default-values summary)."))]
    List,
    #[command(about = tf!("템플릿 본문 출력.", "Print a template's body."))]
    Show { name: String },
    #[command(about = tf!("템플릿 생성/갱신 — .guild/templates/{{name}}.md. 본문은 --file / stdin. (독립 엔티티라 quest/campaign 처럼 new.)",
                          "Create/update a template — `.guild/templates/{{name}}.md`. Body via --file / stdin. (Independent entity, so `new` like quest/campaign.)"))]
    New {
        #[arg(help = tf!("템플릿 이름 (파일명 stem).", "Template name (file stem)."))]
        name: String,
        #[arg(long = "type", help = tf!("기본 type prefix (DEV / BUG ...).", "Default type prefix (DEV / BUG ...)."))]
        type_prefix: Option<String>,
        #[arg(long, help = tf!("새 quest 의 기본 제목.", "Default title for the new quest."))]
        title: Option<String>,
        #[arg(long, help = tf!("기본 urgency (1=Critical .. 4=Low).", "Default urgency (1=Critical .. 4=Low)."))]
        urgency: Option<i64>,
        #[arg(long, value_delimiter = ',', help = tf!("기본 tags — 반복 또는 콤마 구분.", "Default tags — repeat or comma-separated."))]
        tags: Vec<String>,
        #[arg(long, help = tf!("본문 파일. 미지정 시 stdin (파이프 없으면 빈 본문). 한글 등 비ASCII 는 --file 권장 — PowerShell 파이프(echo | ...)는 인코딩이 안 맞아 깨질 수 있음.",
                              "Body file. Defaults to stdin (empty body if not piped). --file recommended for non-ASCII (Korean etc.) — PowerShell pipes (`echo | ...`) can mangle encoding."))]
        file: Option<std::path::PathBuf>,
        #[arg(long, help = tf!("이미 있으면 덮어쓰기 허용.", "Allow overwriting if it already exists."))]
        force: bool,
    },
}

#[derive(Subcommand)]
enum CommentCmd {
    #[command(about = tf!("entry 목록 (id / ts / author / 기본 본문 전체). --summary일 때만 첫 줄 60자. 필터 옵션은 모두 AND 결합.", "Entry list (id / ts / author / full body by default). Only --summary uses a 60-char first-line summary. All filter options are AND'd."))]
    List {
        slug: String,
        #[arg(long, help = tf!("작성자 일치 (대소문자 무시 정확 일치).", "Exact author match (case-insensitive)."))]
        author: Option<String>,
        #[arg(long, help = tf!("이 시각 이후 작성분만 — ISO date (2026-06-01) 또는 datetime.", "Only entries created after this time — ISO date (2026-06-01) or datetime."))]
        since: Option<String>,
        // DEV-262: 전역 `comments` 와 옵션셋 통일.
        #[arg(long, help = tf!("이 시각 이전 작성분만.", "Only entries created before this time."))]
        until: Option<String>,
        #[arg(long = "top-only", conflicts_with = "reply_to", help = tf!("top-level 댓글만 (답글 제외).", "Top-level comments only (excludes replies)."))]
        top_only: bool,
        #[arg(long = "reply-to", help = tf!("특정 entry 의 답글만.", "Only replies to a specific entry."))]
        reply_to: Option<u64>,
        #[arg(long, help = tf!("body 부분 일치 (대소문자 · 띄어쓰기 무시).", "Partial match on body (ignores case and spaces)."))]
        grep: Option<String>,
        #[arg(long, help = tf!("토론(discussion) 댓글만.", "Discussion comments only."))]
        discussion: bool,
        #[arg(long, conflicts_with = "discussion", help = tf!("미해결 토론만 (discussion 포함).", "Unresolved discussions only (implies discussion)."))]
        unresolved: bool,
        #[arg(long, help = tf!("최신순 출력 (기본은 오래된 순 = 대화 흐름).", "Newest first (default is oldest first = conversation order)."))]
        reverse: bool,
        #[arg(long, help = tf!("최대 N 개만 (필터/정렬 적용 후).", "Max N entries (after filters/sort are applied)."))]
        limit: Option<usize>,
        #[arg(long, conflicts_with = "reverse",
              help = tf!("답글을 부모 아래 들여쓰기 트리로 출력. --reverse 와 상호배타 (트리는 대화 흐름 순). 필터로 부모가 빠진 답글은 root 로 표시.",
                         "Print replies as an indented tree under their parent. Mutually exclusive with --reverse (tree is conversation order). Replies whose parent was filtered out are shown as root."))]
        tree: bool,
        #[arg(long, help = tf!("첫 줄 60자 요약만 출력 (기본: 본문 전체 — 전역 `comments` 와 동일).",
                              "Print only a 60-char first-line summary (default: full body, same as the global `comments` command)."))]
        summary: bool,
    },
    #[command(about = tf!("entry 본문 전체 또는 단일. --id 지정 시 --depth/--with-parents 로 그 entry 의 답글/부모를 얼마나 같이 보여줄지 조절 (기본은 그 entry 만).",
                          "Print all entries or a single one. With --id, control how much of that entry's replies/parents to include via --depth/--with-parents (default: just that entry)."))]
    Show {
        slug: String,
        #[arg(long, help = tf!("특정 entry id 만 출력. 미지정 시 모든 entry(이 경우 --depth/--with-parents 무시).", "Print only this entry id. If omitted, prints all entries (and --depth/--with-parents are ignored)."))]
        id: Option<u64>,
        #[arg(long, default_value = "0", value_parser = parse_comment_depth,
              help = tf!("답글을 몇 단계까지 함께 출력할지 (0 = 대상 entry 만, 기본값). all = 무제한 (전체 답글 트리). --id 없이는 무시.",
                         "How many levels of replies to include (0 = just the target entry, default). `all` = unlimited (full reply tree). Ignored without --id."))]
        depth: usize,
        #[arg(long, help = tf!("부모 체인(조상, root 까지)도 함께 출력. --id 없이는 무시.", "Also print the parent chain (ancestors, up to root). Ignored without --id."))]
        with_parents: bool,
        // DEV-262: --id 없이 실행하면 기본은 최근 20개만 — 전체는 --all 로 명시.
        #[arg(long, conflicts_with = "id", help = tf!("--id 없이 실행 시 기본 최근 20개 제한을 풀고 전체 출력.", "Without --id, lift the default recent-20 limit and print everything."))]
        all: bool,
    },
    #[command(about = tf!("새 댓글 entry 추가. 본문은 --file PATH 또는 stdin.", "Add a new comment entry. Body via --file PATH or stdin."))]
    Add {
        slug: String,
        #[arg(long, help = tf!("작성자 (자유 문자열, 빈 값 허용).", "Author (free-form string, empty allowed)."))]
        author: Option<String>,
        #[arg(long = "parent-id", help = tf!("답글인 경우 부모 entry id.", "Parent entry id, if this is a reply."))]
        parent_id: Option<u64>,
        #[arg(long, help = tf!("본문 파일. 미지정 시 stdin. 한글 등 비ASCII 는 --file 권장 — PowerShell 파이프(echo | ...)는 인코딩이 안 맞아 깨질 수 있음.",
                              "Body file. Defaults to stdin. --file recommended for non-ASCII (Korean etc.) — PowerShell pipes (`echo | ...`) can mangle encoding."))]
        file: Option<std::path::PathBuf>,
        // DEV-361: 이 플래그가 없어서 토론 댓글을 만들려면 add 후 discussion 토글로
        // 2단계를 밟아야 했고, 그래서 작성자가 1단계만 하고 본문 말머리에 "[토론]"
        // 이라고 적는 오용이 반복됐다. 말머리는 완료 차단도 --unresolved 필터도
        // 동작하지 않아 사실상 토론을 안 남긴 것과 같다.
        #[arg(long, help = tf!("토론(discussion) 댓글로 바로 생성 (quest 전용). 미해결 토론이 있으면 그 quest 의 완료 전환이 차단된다.",
                              "Create directly as a discussion comment (quest only). An unresolved discussion blocks that quest's transition to done."))]
        discussion: bool,
    },
    #[command(about = tf!("기존 entry 의 body 교체. ts / author 보존.", "Replace an existing entry's body. Keeps ts / author."))]
    Edit {
        slug: String,
        id: u64,
        #[arg(long, help = tf!("본문 파일. 미지정 시 stdin. 한글 등은 --file 권장.", "Body file. Defaults to stdin. --file recommended for non-ASCII."))]
        file: Option<std::path::PathBuf>,
    },
    #[command(name = "remove", about = tf!("entry 삭제. --force 없으면 prompt.", "Delete an entry. Prompts for confirmation unless --force."))]
    Rm {
        slug: String,
        id: u64,
        #[arg(long)]
        force: bool,
        /// DEV-497: 그 밑의 답글까지 — 없으면 이 댓글만 지우고 답글은 남는다.
        #[arg(long, help = tf!("그 밑의 답글까지 모두 삭제 (없으면 이 댓글만 지우고 답글은 남는다).", "Also delete every reply under it (without it only this comment goes; replies stay)."))]
        with_replies: bool,
    },
    #[command(about = tf!("이모지 반응 토글 — 이미 눌렀으면 제거 (GUI 와 동일 시맨틱).", "Toggle an emoji reaction — removes it if already set (same semantics as the GUI)."))]
    React {
        slug: String,
        id: u64,
        #[arg(help = tf!("이모지 (임의 문자열 허용 — GUI 고정 4종 외에도 가능).", "Emoji (any string allowed — not limited to the GUI's fixed set of 4)."))]
        emoji: String,
        #[arg(long, help = tf!("반응 주체 — author 단위 토글이라 필수.", "Reaction author — required since toggling is per-author."))]
        author: String,
    },
    #[command(about = tf!("토론(discussion) 플래그 토글 (quest 전용). 미해결 토론이 있으면 그 quest 의 완료 전환이 차단됨. discussion 을 끄면 resolved 도 해제.",
                          "Toggle the discussion flag (quest only). An unresolved discussion blocks that quest from moving to Done. Turning discussion off also clears resolved."))]
    Discussion { slug: String, id: u64 },
    #[command(about = tf!("discussion 댓글의 resolved 토글 (quest 전용).", "Toggle resolved on a discussion comment (quest only)."))]
    Resolved { slug: String, id: u64 },
    #[command(about = tf!("상단 고정(pin) 토글 — quest/campaign 댓글 둘 다 지원.", "Toggle pin (pin to top) — supported for both quest and campaign comments."))]
    Pinned { slug: String, id: u64 },
    /// DEV-498: 기본 접힘 — 모두에게 같은 시작값. 플러그인의 `run` 프로그램이 부르는 길.
    #[command(about = tf!("기본 접힘 — 앱에서 이 댓글을 처음부터 접어 보인다(모두에게 같다, 사람이 펼치면 그 사람 화면에선 그쪽이 이긴다). 기본은 본문, --replies 면 밑의 답글. --off 로 푼다.", "Fold by default — the app shows this comment folded from the start (the same for everyone; a person who opens it keeps it open on their screen). The body by default, its replies with --replies. --off undoes it."))]
    Fold {
        slug: String,
        id: u64,
        #[arg(long, help = tf!("본문 대신 밑의 답글을 접는다.", "Fold the replies under it instead of the body."))]
        replies: bool,
        #[arg(long, help = tf!("접힘을 푼다.", "Undo the fold."))]
        off: bool,
    },
}

#[derive(Subcommand)]
enum MemoCmd {
    #[command(about = tf!("메모 본문 stdout. 파일 없으면 \"(메모 없음)\".", "Print the memo body to stdout. Prints \"(no memo)\" if there's no file."))]
    Show { slug: String },
    #[command(about = tf!("메모 본문 교체. 본문은 --file PATH 또는 stdin. 한글 등 비ASCII 는 --file 권장 — PowerShell 파이프(echo | ...)는 인코딩이 안 맞아 깨질 수 있음.",
                          "Replace the memo body. Body via --file PATH or stdin. --file recommended for non-ASCII (Korean etc.) — PowerShell pipes (`echo | ...`) can mangle encoding."))]
    Set {
        slug: String,
        #[arg(long)]
        file: Option<std::path::PathBuf>,
    },
    #[command(about = tf!("메모 본문 비움 (빈 문자열로 교체 — 파일은 남음).", "Clear the memo body (replaces with empty string — the file itself remains)."))]
    Clear { slug: String },
}

/// DEV-449: 형광펜. 칠할 글은 **읽기 화면에 보이는 글자**로 받는다 — 화면이 그 글자로 자리를 다시 찾기
/// 때문이다(`highlight_text`).
#[derive(Subcommand)]
enum HighlightCmd {
    #[command(about = tf!("칠한 곳 목록 — 칠한 순서대로. 어느 부분(본문 · 메모 · 댓글 #N)인지와 칠한 글. 앞뒤 글자는 --json 에.",
                          "List highlights in the order they were made — which part (body / memo / comment #N) and the highlighted text. Surrounding text is in --json."))]
    List { id: String },
    // admin(2026-10-23): AI 가 스스로 칠하면 화면이 난잡해진다 — 사용자가 칠해 달라고 할 때만.
    #[command(about = tf!("칠하기 — 사용자가 칠해 달라고 했을 때만 쓴다(AI 가 스스로 칠하지 않는다). 글은 읽기 화면에 보이는 그대로, 한 문단 안에서.",
                          "Highlight text — only when the user asks for it (an AI must not highlight on its own). Text as the reading view shows it, within one paragraph."))]
    Add {
        id: String,
        #[arg(allow_hyphen_values = true, help = tf!("칠할 글 — 화면에 보이는 글자 그대로(`**` · `[..](..)` 같은 마크다운 기호 없이). 공백 · 줄바꿈 차이는 무시.",
                                                     "Text to highlight — as the screen shows it (no markdown such as `**` or `[..](..)`). Differences in spaces/line breaks are ignored."))]
        text: String,
        #[arg(long, default_value = "body", help = tf!("어느 부분 — body · memo · comment:N. 메모 · 댓글은 퀘스트 · 캠페인만.",
                                                       "Which part — body / memo / comment:N. Memo and comments: quests and campaigns only."))]
        part: String,
        #[arg(long, help = tf!("같은 글이 여러 번 나오면 몇 번째인지 (1부터).", "Which occurrence when the text appears more than once (from 1)."))]
        nth: Option<usize>,
    },
    #[command(about = tf!("형광펜 지우기 — id 는 `highlight list` 에.", "Remove a highlight — ids are in `highlight list`."))]
    Remove { id: String, highlight_id: String },
}

#[derive(Subcommand)]
enum PrereqCmd {
    #[command(about = tf!("선행 퀘스트 추가", "Add a prerequisite quest"))]
    Add { slug: String, prereq: String },
    #[command(name = "remove", about = tf!("선행 퀘스트 제거", "Remove a prerequisite quest"))]
    Rm { slug: String, prereq: String },
}

/// DEV-062: type 관리. DEV-227: sub 필수 — `type list` 명시.
#[derive(Subcommand)]
enum TypesCmd {
    #[command(about = tf!("목록", "List"))]
    List {
        // REQ-005: 도움말이 "상호배타" 라고 적혀 있는데 `quest list` 만 실제로
        // 막고 나머지는 --table 을 조용히 무시하고 JSON 을 냈다 — 같은 플래그
        // 조합에 서브커맨드마다 다른 (문서화되지 않은) 동작이라 스크립트
        // 작성자가 당한다. 핸들러에서 `ensure_table_json_exclusive` 로 통일한다.
        //
        // BUG-251: 여기에 `conflicts_with = "json"` 을 쓸 수 없다 — `json` 은
        // 전역 인자라 서브커맨드 스코프에서 clap 이 못 찾고, **debug 빌드에서만**
        // 도는 assertion 이 터진다("Argument or group 'json' ... does not exist").
        // 릴리즈 빌드로 검증하면 조용히 통과해서 CI(debug)에서만 드러난다.
        #[arg(long, help = tf!("정렬된 표(헤더 + 컬럼)로 출력 — 사람용. --json 과 상호배타.", "Aligned table output (header + columns) — for humans. Mutually exclusive with --json."))]
        table: bool,
    },
    #[command(about = tf!("새 type 추가", "Add a new type"))]
    Add {
        #[arg(help = tf!("대문자/숫자 1~6자 (예: DEV / BUG / REQ)", "1-6 uppercase/digit chars (e.g. DEV / BUG / REQ)"))]
        prefix: String,
        #[arg(long, help = tf!("색 (#RGB 또는 #RRGGBB)", "Color (#RGB or #RRGGBB)"))]
        color: String,
        #[arg(long, help = tf!("설명 (선택)", "Description (optional)"))]
        description: Option<String>,
    },
    #[command(about = tf!("기존 type 수정 — color / description / prefix 통합. --prefix 가 현재와 다르면 그 type 의 모든 quest slug cascade.",
                          "Update an existing type — color / description / prefix combined. If --prefix differs from the current one, cascades to all that type's quest slugs."))]
    Update {
        prefix: String,
        #[arg(long = "prefix", help = tf!("새 prefix — 지정 시 rename + cascade (파일명 / frontmatter / DB slug).", "New prefix — renames + cascades (filenames / frontmatter / DB slug) if given."))]
        new_prefix: Option<String>,
        #[arg(long)]
        color: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, help = tf!("description 을 비움 (--description 과 동시 사용 불가)", "Clear the description (cannot combine with --description)"))]
        clear_description: bool,
    },
    #[command(about = tf!("사용 중 quest 없는 type 삭제", "Delete a type with no quests using it"))]
    Delete { prefix: String },
}

/// 태그 정의 관리 — GUI 어드민의 "Tag 정의" 섹션과 동일 registry.
/// 정의 없는 태그도 사용 자체는 가능(UI 기본 색) — 여기선 색/설명만 관리.
/// (quest 별 태그 부착은 별개 — quest tag 그룹의 TagCmd.)
#[derive(Subcommand)]
enum TagDefCmd {
    #[command(about = tf!("정의된 태그 목록 (slug / 색 / 설명)", "List defined tags (slug / color / description)"))]
    List {
        #[arg(long, help = tf!("실사용 중인 태그(quest/도서관 frontmatter)도 함께 — 정의 없이 쓰인 ad-hoc 태그를 발견하는 용도.",
                              "Also include actually-used tags (quest/library frontmatter) — for finding ad-hoc tags used without a definition."))]
        used: bool,
        // REQ-005: 도움말이 "상호배타" 라고 적혀 있는데 `quest list` 만 실제로
        // 막고 나머지는 --table 을 조용히 무시하고 JSON 을 냈다 — 같은 플래그
        // 조합에 서브커맨드마다 다른 (문서화되지 않은) 동작이라 스크립트
        // 작성자가 당한다. 핸들러에서 `ensure_table_json_exclusive` 로 통일한다.
        //
        // BUG-251: 여기에 `conflicts_with = "json"` 을 쓸 수 없다 — `json` 은
        // 전역 인자라 서브커맨드 스코프에서 clap 이 못 찾고, **debug 빌드에서만**
        // 도는 assertion 이 터진다("Argument or group 'json' ... does not exist").
        // 릴리즈 빌드로 검증하면 조용히 통과해서 CI(debug)에서만 드러난다.
        #[arg(long, help = tf!("정렬된 표(헤더 + 컬럼)로 출력 — 사람용. --json 과 상호배타.", "Aligned table output (header + columns) — for humans. Mutually exclusive with --json."))]
        table: bool,
    },
    #[command(about = tf!("새 태그 정의 추가 (이미 있으면 에러 — 수정은 update)", "Add a new tag definition (errors if it already exists — use `update` to modify)"))]
    Add {
        #[arg(help = tf!("태그 이름 그대로(한글 가능). 공백과 / \\ : * ? \" < > | 는 안 되고, 점으로 시작·끝날 수 없음. 최대 64자.", "The tag name as used (any script). No spaces or / \\ : * ? \" < > |, no leading/trailing dot. Max 64 chars."))]
        slug: String,
        #[arg(long, help = tf!("색 (#RGB 또는 #RRGGBB)", "Color (#RGB or #RRGGBB)"))]
        color: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    #[command(about = tf!("기존 태그 정의 수정 — 지정한 필드만 교체", "Update an existing tag definition — only the given fields are replaced"))]
    Update {
        slug: String,
        #[arg(long)]
        color: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    #[command(about = tf!("태그 정의 삭제 (quest 등의 태그 사용 자체는 보존 — 기본 색으로 표시)", "Delete a tag definition (existing tag usages are preserved — shown in default color)"))]
    Delete { slug: String },
}

/// DEV-399: 플러그인을 가져다 쓸 폴더(소스).
#[derive(Subcommand, Clone)]
enum PluginSourceCmd {
    #[command(about = tf!("소스 등록 — 그 폴더의 플러그인을 가져다 쓸 수 있게 된다(자동으로 돌지는 않는다).", "Register a source — its plugins become available (they do not run by themselves)."))]
    Add {
        path: String,
        #[arg(long, help = tf!("소스 이름(기본: 폴더 이름).", "Name for the source (default: folder name)."))]
        name: Option<String>,
    },
    #[command(about = tf!("등록된 소스 목록 — 경로와 그 안의 플러그인 수.", "Registered sources — path and how many plugins are inside."))]
    List,
    #[command(about = tf!("소스 등록 해제 — 그 소스에서 쓰던 것도 함께 빠진다. 파일은 안 지운다.", "Unregister a source — anything used from it leaves too. Files are not deleted."))]
    Remove { name: String },
}

/// DEV-062: status 관리. DEV-227: sub 필수 — `status list` 명시.
#[derive(Subcommand)]
enum StatusesCmd {
    #[command(about = tf!("목록", "List"))]
    List {
        // REQ-005: 도움말이 "상호배타" 라고 적혀 있는데 `quest list` 만 실제로
        // 막고 나머지는 --table 을 조용히 무시하고 JSON 을 냈다 — 같은 플래그
        // 조합에 서브커맨드마다 다른 (문서화되지 않은) 동작이라 스크립트
        // 작성자가 당한다. 핸들러에서 `ensure_table_json_exclusive` 로 통일한다.
        //
        // BUG-251: 여기에 `conflicts_with = "json"` 을 쓸 수 없다 — `json` 은
        // 전역 인자라 서브커맨드 스코프에서 clap 이 못 찾고, **debug 빌드에서만**
        // 도는 assertion 이 터진다("Argument or group 'json' ... does not exist").
        // 릴리즈 빌드로 검증하면 조용히 통과해서 CI(debug)에서만 드러난다.
        #[arg(long, help = tf!("정렬된 표(헤더 + 컬럼)로 출력 — 사람용. --json 과 상호배타.", "Aligned table output (header + columns) — for humans. Mutually exclusive with --json."))]
        table: bool,
    },
    #[command(about = tf!("새 status 추가. slug 는 name_en 에서 자동 생성.", "Add a new status. slug is auto-generated from name_en."))]
    Add {
        #[arg(help = tf!("영문 이름 (영문자 시작 + 영문/숫자/공백/-/_, 최대 32자).", "English name (starts with a letter, then letters/digits/space/-/_, max 32 chars)."))]
        name_en: String,
        #[arg(long)]
        color: String,
        #[arg(long = "name-ko", help = tf!("한국어 이름 (선택). 한글/영문/숫자/공백/-/_ 만, 최대 32자.", "Korean name (optional). Korean/letters/digits/space/-/_ only, max 32 chars."))]
        name_ko: Option<String>,
        #[arg(long = "sort-order", help = tf!("미지정 시 max(sort_order)+1.", "Defaults to max(sort_order)+1 if omitted."))]
        sort_order: Option<i64>,
    },
    #[command(about = tf!("기존 status 수정 — name_en / name_ko / color / sort_order / slug 통합. --slug 가 현재와 다르면 rename + cascade (history / 모든 quest frontmatter).",
                          "Update an existing status — name_en / name_ko / color / sort_order / slug combined. If --slug differs from the current one, renames + cascades (history / all quest frontmatter)."))]
    Update {
        slug: String,
        #[arg(long = "slug", help = tf!("새 slug — 지정 시 rename + cascade (a-z0-9_, 1~32자).", "New slug — renames + cascades if given (a-z0-9_, 1-32 chars)."))]
        new_slug: Option<String>,
        #[arg(long = "name-en")]
        name_en: Option<String>,
        #[arg(long = "name-ko")]
        name_ko: Option<String>,
        #[arg(long)]
        color: Option<String>,
        #[arg(long = "sort-order")]
        sort_order: Option<i64>,
        #[arg(long = "clear-name-ko", help = tf!("name_ko 를 비움.", "Clear name_ko."))]
        clear_name_ko: bool,
    },
    #[command(about = tf!("사용 중 quest 없는 status 삭제", "Delete a status with no quests using it"))]
    Delete { slug: String },
}

/// `--file PATH` 또는 stdin 에서 본문 읽기 — comment/memo/rules 공용.
///
/// DEV-186: `--file` 도 없고 stdin 이 파이프/리다이렉트 없이 터미널(tty)
/// 이면 예전엔 안내 없이 그냥 멈췄음(`rule new <slug>` 만 치면 hang —
/// 사용자 보고). tty 면 즉시 에러로 사용법 안내 + 비정상 종료.
fn read_content(path: Option<&std::path::Path>) -> Result<String> {
    if let Some(p) = path {
        std::fs::read_to_string(p).with_context(|| format!("파일 읽기 실패: {}", p.display()))
    } else {
        use std::io::{IsTerminal, Read};
        if std::io::stdin().is_terminal() {
            bail!(
                "본문을 --file 없이 stdin 으로 받으려 했지만 터미널입니다 \
                 (그냥 실행하면 멈춘 것처럼 보임).\n\
                 --file <PATH> 로 파일을 지정하거나, 파이프로 입력하세요 \
                 (예: echo \"내용\" | openguild ...).\n\
                 지원하는 명령이면 --empty 로 빈 본문 생성도 가능합니다."
            );
        }
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        Ok(s)
    }
}

// ─────────────────────────── Rules 서브명령 (DEV-016 multi-file) ───────────────────────────

/// DEV-348: `docs` 하위 명령 — 다른 명령(`quest`, `library`, `rule`, `campaign`)
/// 이 전부 `명사 동사` 꼴인데 docs 만 위치 인자(`docs usage`)라 형태가 어긋났다.
/// 하위 명령을 기대한 사용자는 `docs list` 를 쳤다가 실패를 본다(admin 지적).
#[derive(Subcommand, Clone)]
enum DocsCmd {
    #[command(about = tf!("번들 문서 목록.", "List bundled docs."))]
    List,
    #[command(about = tf!("문서 출력 — 기본은 목차, 전체는 --full, 특정 절은 --section.",
                          "Print a doc — table of contents by default, --full for the body, --section for one section."))]
    Show {
        #[arg(help = tf!("usage | readme | changelog", "usage | readme | changelog"))]
        name: String,
        // DEV-274: 기본은 목차만 — 전체를 늘 뱉으면 사람도 스크롤, agent 도
        // 토큰 낭비. 전체/섹션은 명시 옵션으로 분리.
        #[arg(long, conflicts_with = "section", help = tf!("문서 전체 본문 출력 (기본은 목차만).", "Print the full document body (default is table of contents only)."))]
        full: bool,
        #[arg(long, value_name = "HEADING", help = tf!("특정 절만 출력 — 제목(대소문자·공백 무시 부분일치) 또는 목차 번호. 하위 절 포함.", "Print one section only — by heading (case/space-insensitive substring) or its TOC number. Includes sub-sections."))]
        section: Option<String>,
    },
}

#[derive(Subcommand)]
enum RulesCmd {
    #[command(about = tf!("모든 규칙 slug 목록 (legacy .guild/rules.md 가 있으면 자동 마이그레이션).", "List all rule slugs (auto-migrates legacy `.guild/rules.md` if present)."))]
    List {
        // REQ-005: 도움말이 "상호배타" 라고 적혀 있는데 `quest list` 만 실제로
        // 막고 나머지는 --table 을 조용히 무시하고 JSON 을 냈다 — 같은 플래그
        // 조합에 서브커맨드마다 다른 (문서화되지 않은) 동작이라 스크립트
        // 작성자가 당한다. 핸들러에서 `ensure_table_json_exclusive` 로 통일한다.
        //
        // BUG-251: 여기에 `conflicts_with = "json"` 을 쓸 수 없다 — `json` 은
        // 전역 인자라 서브커맨드 스코프에서 clap 이 못 찾고, **debug 빌드에서만**
        // 도는 assertion 이 터진다("Argument or group 'json' ... does not exist").
        // 릴리즈 빌드로 검증하면 조용히 통과해서 CI(debug)에서만 드러난다.
        #[arg(long, help = tf!("정렬된 표(헤더 + 컬럼)로 출력 — 사람용. --json 과 상호배타.", "Aligned table output (header + columns) — for humans. Mutually exclusive with --json."))]
        table: bool,
    },
    #[command(about = tf!("한 규칙의 본문 출력 (stdout). slug 없으면 NotFound.", "Print a rule's body (stdout). NotFound if the slug doesn't exist."))]
    Show { slug: String },
    #[command(about = tf!("규칙의 변경 이력 — 최신 → 과거 순.", "Rule change history — newest to oldest."))]
    History { slug: String },
    #[command(about = tf!("한 규칙 본문 교체 (멱등). 파일이 없으면 만들고 / 있으면 덮어씀. 본문은 --file <PATH> 또는 stdin (인자 없을 때).",
                          "Replace a rule's body (idempotent). Creates the file if missing, overwrites if present. Body via --file <PATH> or stdin (if no arg)."))]
    Set {
        slug: String,
        #[arg(long, help = tf!("본문이 들어있는 파일. 미지정 시 stdin. 한글 등 비ASCII 는 --file 권장 — PowerShell 파이프(echo | ...)는 인코딩이 안 맞아 깨질 수 있음. rule show 로 확인했을 때 깨져 보이면 이 경우임.",
                              "File containing the body. Defaults to stdin. --file recommended for non-ASCII (Korean etc.) — PowerShell pipes (`echo | ...`) can mangle encoding. If `rule show` looks garbled, this is why."))]
        file: Option<std::path::PathBuf>,
        #[arg(long = "base-version", help = tf!("편집을 시작할 때 본 번호(`rule show --json` 의 version) — 그사이 바뀌었으면 저장하지 않고 0 아닌 종료 코드로 지금 내용을 보여 준다.",
              "The version you started from (`version` in `rule show --json`) — if it changed since, nothing is saved and the current content is shown with a non-zero exit code."))]
        base_version: Option<u64>,
    },
    // DEV-227/BUG-111/DEV-232: quest/campaign/template/backup 이 전부
    // `new` 를 쓰는데 rules 만 `create` 가 canonical 이라 --help 에 create
    // 가 나왔음 — canonical 을 new 로 스왑. DEV-232: create alias 도
    // 사용자 지시로 완전 제거(rules 와 동일하게 — 남길 이유 없다는 판단).
    #[command(name = "new", about = tf!("신규 규칙 생성 — 같은 slug 이미 있으면 에러. 본문은 --file / stdin. --empty 시 본문 없이 빈 규칙 생성.",
                                        "Create a new rule — errors if the slug already exists. Body via --file / stdin. With --empty, creates an empty rule with no body."))]
    Create {
        slug: String,
        #[arg(long, help = tf!("본문이 들어있는 파일. 미지정 시 stdin. 한글 등은 --file 권장 — PowerShell 파이프는 인코딩이 안 맞아 깨질 수 있음.",
                              "File containing the body. Defaults to stdin. --file recommended for non-ASCII — PowerShell pipes can mangle encoding."))]
        file: Option<std::path::PathBuf>,
        #[arg(long)]
        empty: bool,
    },
    #[command(about = tf!("규칙 삭제. --force 없으면 prompt.", "Delete a rule. Prompts for confirmation unless --force."))]
    Delete {
        slug: String,
        #[arg(long)]
        force: bool,
    },
    #[command(about = tf!("규칙 slug 변경.", "Rename a rule's slug."))]
    Rename { slug: String, new_slug: String },
    // DEV-333: 코어(set_rule_tags)·서버(PUT /api/rules/{slug}/tags)·GUI 에는
    // 있는데 CLI 만 없었다.
    #[command(about = tf!("태그 — list / add / remove / set. 진리원은 frontmatter.",
                          "Tags — list / add / remove / set. Frontmatter is the source of truth."))]
    Tag {
        #[command(subcommand)]
        sub: TagCmd,
    },
    // DEV-449: 앱 · 웹에서 칠한 형광펜(DEV-443) — 에이전트가 사용자가 중요하게 본 곳을 보고, 시키면 칠한다.
    #[command(about = tf!("형광펜 — list / add / remove. 읽기 화면에서 칠한 곳(비공개, .guild/highlights/, gitignored).",
                          "Highlights — list / add / remove. Marks in the reading view (private, `.guild/highlights/`, gitignored)."))]
    Highlight {
        #[command(subcommand)]
        sub: HighlightCmd,
    },
    // DEV-501: 앱 · 서버의 "이 문서를 참고하는 문서" 와 같은 목록.
    #[command(about = tf!("이 문서를 참고하는 문서 — 본문 · 댓글에 [[이 문서]] 를 적은 퀘스트 · 캠페인 · 규칙 · 도서관.",
                          "Documents that reference this one — quests, campaigns, rules and library docs whose body or comments link to it with [[..]]."))]
    Backlinks { id: String },
}

// ─────────────────────────── Library 서브명령 ───────────────────────────

/// 도서관 문서 관리 — 파일 진리원 `.guild/library/`, 자체 BOOK 번호
/// (quest 번호와 별개, 단조 증가 재사용 금지).
#[derive(Subcommand)]
enum LibraryCmd {
    #[command(about = tf!("문서 목록 (번호 / 제목 / 갱신 시각).", "Document list (number / title / updated time)."))]
    List {
        // REQ-005: 도움말이 "상호배타" 라고 적혀 있는데 `quest list` 만 실제로
        // 막고 나머지는 --table 을 조용히 무시하고 JSON 을 냈다 — 같은 플래그
        // 조합에 서브커맨드마다 다른 (문서화되지 않은) 동작이라 스크립트
        // 작성자가 당한다. 핸들러에서 `ensure_table_json_exclusive` 로 통일한다.
        //
        // BUG-251: 여기에 `conflicts_with = "json"` 을 쓸 수 없다 — `json` 은
        // 전역 인자라 서브커맨드 스코프에서 clap 이 못 찾고, **debug 빌드에서만**
        // 도는 assertion 이 터진다("Argument or group 'json' ... does not exist").
        // 릴리즈 빌드로 검증하면 조용히 통과해서 CI(debug)에서만 드러난다.
        #[arg(long, help = tf!("정렬된 표(헤더 + 컬럼)로 출력 — 사람용. --json 과 상호배타.", "Aligned table output (header + columns) — for humans. Mutually exclusive with --json."))]
        table: bool,
        // BUG-281: 문서를 폴더에 넣을 수는 있는데 **그 폴더로 찾을 수가 없었다.**
        // 넣기만 되고 못 거르면 폴더가 장식이 된다. 목록이 이미 `path` 를
        // 싣고 오므로 여기서 거른다 — 서비스 계층을 안 건드린다.
        #[arg(long, help = tf!("이 폴더에 든 것만 — 하위 폴더까지 포함. 빈 문자열(\"\")이면 최상위만.", "Only documents in this folder, including its subfolders. Empty string (\"\") means top-level only."))]
        folder: Option<String>,
        // REQ-027 후속(admin "cli는?"): 화면에만 있던 태그 필터를 CLI 에도.
        #[arg(long, value_delimiter = ',', num_args = 1..,
              help = tf!("태그 필터 — 여러 개면 **모두 가진 것만**(AND).",
                         "Tag filter — with several, only documents having **all** of them (AND)."))]
        tag: Vec<String>,
        // DEV-451 (REQ-039): 퀘스트 목록과 같은 쿼리 문법 — 키만 도서관 것.
        #[arg(short = 'q', long = "query", value_name = "QUERY", allow_hyphen_values = true,
              help = tf!("쿼리로 거르기 — 예: 'tag:any(설계, 결정) -folder:보관 updated:2026-10-01.. 잠금'. 띄어 쓰면 그리고(& · AND), | 나 OR = 또는, 앞의 - = 아닌 것, ( ) 로 묶기, 여러 값 = any(a, b) 하나라도 · all(a, b) 모두 · only(a, b) 정확히 이것들만, 범위 a..b(끝 제외) · a..=b(끝 포함), * = 아무 글, /정규식/(대소문자 무시), 키 없는 낱말 = 제목 · 본문 · 번호 검색. 키: id · tag · folder(하위 폴더까지, none = 최상위만) · created · updated(날짜 · <=날짜 · 범위 · >=시각) · title · body(부분일치, =값 은 완전일치). 다른 옵션과는 그리고로 합친다.",
                         "Filter with a query — e.g. 'tag:any(design, decision) -folder:archive updated:2026-10-01.. lock'. Separate terms = AND (& · AND), | or OR = OR, leading - = NOT, group with ( ), several values = any(a, b) one of them · all(a, b) all of them · only(a, b) exactly these, range a..b (end excluded) · a..=b (end included), * = any text, /regex/ (case-insensitive), bare words = search title, body and id. Keys: id, tag, folder (with subfolders; none = top level only), created, updated (date, <=date, range, >=time), title, body (contains; =value is exact). ANDed with the other options."))]
        query: Option<String>,
    },
    // REQ-028: 도서관의 폴더는 진짜 디렉터리가 아니라 문서가 적어 둔 값이다 — 밖으로 가져가려면
    // 그 구조를 그때 만들어야 한다.
    #[command(about = tf!("문서를 폴더 구조 그대로 밖으로 펼친다 (제목이 파일 이름, 첨부는 문서 옆 폴더).", "Export documents into a real folder tree (title becomes the filename; attachments go in a folder beside each doc)."))]
    Export {
        #[arg(help = tf!("펼칠 곳 (이미 있는 폴더).", "Destination — an existing folder."))]
        dest: String,
        #[arg(long, help = tf!("이 폴더와 그 아래만. 생략하면 도서관 전체.", "Only this folder and below. Omit for the whole library."))]
        folder: Option<String>,
        #[arg(long, conflicts_with = "folder", help = tf!("문서 하나만 (BOOK-NNN).", "A single document (BOOK-NNN)."))]
        id: Option<String>,
    },
    #[command(about = tf!("한 문서의 본문 출력 (stdout).", "Print a document's body (stdout)."))]
    Show {
        #[arg(help = tf!("문서 ID (BOOK-N 형식).", "Document ID (BOOK-N format)."))]
        id: String,
    },
    #[command(about = tf!("문서의 변경 이력 — 최신 → 과거 순.", "Document change history — newest to oldest."))]
    History {
        #[arg(help = tf!("문서 ID (BOOK-N 형식).", "Document ID (BOOK-N format)."))]
        id: String,
    },
    #[command(about = tf!("새 문서 생성 — 번호는 자동 부여. 본문은 --file (미지정 시 빈 본문).", "Create a new document — number is auto-assigned. Body via --file (empty body if omitted)."))]
    New {
        #[arg(long)]
        title: String,
        #[arg(long, help = tf!("본문 파일 (UTF-8). 한글 등 비ASCII 는 stdin 파이프 대신 파일 권장.", "Body file (UTF-8). File recommended over stdin pipe for non-ASCII (Korean etc.)."))]
        file: Option<std::path::PathBuf>,
        // BUG-281: canonical 은 `--folder` 다. 이 명령군의 도메인 이름이 이미
        // folder 이고(`library folder` 하위 명령, 도움말의 "폴더"), 플래그만
        // `--path` 라서 사람도 에이전트도 `--folder` 를 먼저 시도하다 "안 되는
        // 기능" 으로 판단했다. 옛 이름은 alias 로 남겨 스크립트를 안 깬다
        // (`types`/`statuses` 를 단수형으로 바꿀 때 쓴 방식과 같다).
        #[arg(long, alias = "path", help = tf!("소속 폴더 (미지정 = 최상위). 예: `아키텍처/서브`. (옛 이름: --path)", "Parent folder (top-level if omitted). e.g. `architecture/sub`. (old name: --path)"))]
        folder: Option<String>,
    },
    #[command(about = tf!("문서 수정 — 제공된 필드만 (title / 본문 파일 / 폴더 이동).", "Update a document — only the fields provided (title / body file / folder move)."))]
    Update {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, help = tf!("새 본문 파일 (UTF-8). 미지정 시 본문 유지.", "New body file (UTF-8). Keeps the current body if omitted."))]
        file: Option<std::path::PathBuf>,
        #[arg(long, alias = "path", help = tf!("새 폴더로 이동. 빈 문자열(\"\")이면 최상위로 이동. 미지정 시 현재 위치 유지. (옛 이름: --path)",
                              "Move to a new folder. Empty string (\"\") moves to top-level. Keeps current location if omitted. (old name: --path)"))]
        folder: Option<String>,
        #[arg(long = "base-version", help = tf!("편집을 시작할 때 본 번호(show 의 version) — 그사이 바뀌었으면 저장하지 않고 0 아닌 종료 코드로 지금 내용을 보여 준다.",
              "The version you started from (`show` prints it) — if it changed since, nothing is saved and the current content is shown with a non-zero exit code."))]
        base_version: Option<u64>,
    },
    #[command(about = tf!("문서 삭제 (soft delete — 번호는 재사용되지 않음). --yes 없으면 확인.", "Delete a document (soft delete — the number is not reused). Confirms unless --yes."))]
    Delete {
        id: String,
        #[arg(long)]
        yes: bool,
    },
    #[command(about = tf!("폴더(계층) 관리 — 순수 컨테이너, 본문 없음.", "Manage folders (hierarchy) — pure containers, no body."))]
    Folder {
        #[command(subcommand)]
        sub: LibraryFolderCmd,
    },
    // BUG-150: quest/campaign 첨부(DEV-170)와 동일한 명령 — list / add / remove.
    // core(ops::attachments::*_book_attachment)/server/GUI 는 이미 지원했는데
    // CLI만 빠져 있었음.
    #[command(about = tf!("첨부 (본문과 별개 섹션, 큰 파일용) — list / add / remove. 진리원: .guild/library/{{id}}.attachments.json + .guild/attachments/.",
                          "Attachments (separate from the body, for large files) — list / add / remove. Source of truth: `.guild/library/{{id}}.attachments.json` + `.guild/attachments/`."))]
    Attach {
        #[command(subcommand)]
        sub: AttachCmd,
    },
    // DEV-333: 코어(set_book_tags)·서버(PATCH /api/library/{id}/tags)·GUI 에는
    // 있는데 CLI 만 없었다 — BUG-150(첨부)과 같은 종류의 파리티 구멍.
    #[command(about = tf!("태그 — list / add / remove / set. 진리원은 frontmatter.",
                          "Tags — list / add / remove / set. Frontmatter is the source of truth."))]
    Tag {
        #[command(subcommand)]
        sub: TagCmd,
    },
    // DEV-449: 앱 · 웹에서 칠한 형광펜(DEV-443) — 에이전트가 사용자가 중요하게 본 곳을 보고, 시키면 칠한다.
    #[command(about = tf!("형광펜 — list / add / remove. 읽기 화면에서 칠한 곳(비공개, .guild/highlights/, gitignored).",
                          "Highlights — list / add / remove. Marks in the reading view (private, `.guild/highlights/`, gitignored)."))]
    Highlight {
        #[command(subcommand)]
        sub: HighlightCmd,
    },
    // DEV-501: 앱 · 서버의 "이 문서를 참고하는 문서" 와 같은 목록.
    #[command(about = tf!("이 문서를 참고하는 문서 — 본문 · 댓글에 [[이 문서]] 를 적은 퀘스트 · 캠페인 · 규칙 · 도서관.",
                          "Documents that reference this one — quests, campaigns, rules and library docs whose body or comments link to it with [[..]]."))]
    Backlinks { id: String },
}

#[derive(Subcommand)]
enum LibraryFolderCmd {
    #[command(about = tf!("폴더 목록 (path 순).", "Folder list (path order)."))]
    List,
    #[command(about = tf!("새 폴더 생성.", "Create a new folder."))]
    New { path: String },
    #[command(about = tf!("폴더 삭제 — 안에 문서/하위 폴더가 없어야 함.", "Delete a folder — must contain no documents/sub-folders."))]
    Delete {
        path: String,
        #[arg(long)]
        yes: bool,
    },
    // DEV-397: 옮기기와 이름 바꾸기는 같은 연산이다 — 새 **전체 경로**를 준다.
    #[command(about = tf!("폴더 옮기기·이름 바꾸기 — 하위 폴더와 그 안 문서까지 함께. `to` 는 새 전체 경로(예: 보관/설계).", "Move or rename a folder — sub-folders and their documents come along. `to` is the new full path (e.g. archive/design)."))]
    Move { from: String, to: String },
}

// ─────────────────────────── Worklog 서브명령 ───────────────────────────

/// DEV-478: 알림함 — 플러그인 `notify` 와 실패. 앱의 종과 같은 목록.
#[derive(Subcommand)]
enum NoticeCmd {
    #[command(about = tf!("알림 목록 — 최근 것부터. 안 읽은 것에 * 표시", "List notices, newest first. Unread ones are marked *"))]
    List {
        #[arg(long, help = tf!("안 읽은 것만", "Only unread ones"))]
        unread: bool,
    },
    #[command(about = tf!("모두 읽음으로 표시 — 앱의 종 표시도 꺼진다", "Mark all as read — the app's bell badge clears too"))]
    Read,
    #[command(about = tf!("알림을 모두 지운다", "Remove all notices"))]
    Clear,
    #[command(about = tf!("알림을 지운다 — 번호는 `notice list` 의 앞 번호(1 이 가장 최근)", "Remove notices — numbers as `notice list` shows them (1 is the newest)"))]
    Remove {
        #[arg(required = true, help = tf!("지울 번호", "Numbers to remove"))]
        numbers: Vec<usize>,
    },
}

/// 작업 기록 — 활동은 캐시 조회(quest 이력/댓글/생성), 노트는
/// `.guild/worklog/{YYYY-MM-DD}.md` (전역 공유, git tracked).
#[derive(Subcommand)]
enum WorklogCmd {
    #[command(about = tf!("기간 내 활동 타임라인 + 집계. 기본: 오늘 하루.", "Activity timeline + aggregation for a range. Default: today."))]
    Show {
        #[arg(long, conflicts_with_all = ["from", "to"], help = tf!("특정 날짜 하루 (YYYY-MM-DD). --from/--to 와 상호배타.", "A single date (YYYY-MM-DD). Mutually exclusive with --from/--to."))]
        date: Option<String>,
        #[arg(long, requires = "to", help = tf!("기간 시작 (YYYY-MM-DD).", "Range start (YYYY-MM-DD)."))]
        from: Option<String>,
        #[arg(long, requires = "from", help = tf!("기간 끝 (YYYY-MM-DD, 포함).", "Range end (YYYY-MM-DD, inclusive)."))]
        to: Option<String>,
    },
    #[command(about = tf!("날짜별 노트 — show / set / clear.", "Per-date notes — show / set / clear."))]
    Note {
        #[command(subcommand)]
        sub: WorklogNoteCmd,
    },
}

#[derive(Subcommand)]
enum WorklogNoteCmd {
    #[command(about = tf!("노트 본문 출력. 없으면 \"(노트 없음)\".", "Print a note's body. Prints \"(no note)\" if none."))]
    Show {
        #[arg(help = tf!("YYYY-MM-DD.", "YYYY-MM-DD."))]
        date: String,
    },
    #[command(about = tf!("노트 본문 교체. 본문은 --file <PATH> (UTF-8) — 한글 등은 파일 권장.", "Replace a note's body. Body via --file <PATH> (UTF-8) — file recommended for non-ASCII."))]
    Set {
        date: String,
        #[arg(long, help = tf!("본문 파일. 미지정 시 stdin.", "Body file. Defaults to stdin."))]
        file: Option<std::path::PathBuf>,
    },
    #[command(about = tf!("노트 삭제 (파일 제거).", "Delete a note (removes the file)."))]
    Clear { date: String },
}

// ─────────────────────────── Campaign 서브명령 (DEV-011) ───────────────────────────

#[derive(Subcommand)]
enum CampaignCmd {
    #[command(about = tf!("캠페인 공개 댓글 — quest comment 와 동일 형식 / 필터.", "Campaign public comments — same format/filters as quest comment."))]
    Comment {
        #[command(subcommand)]
        sub: CommentCmd,
    },
    #[command(about = tf!("캠페인 첨부 — quest attach 와 동일 (list / add / remove).", "Campaign attachments — same as quest attach (list / add / remove)."))]
    Attach {
        #[command(subcommand)]
        sub: AttachCmd,
    },
    #[command(about = tf!("캠페인 비공개 메모 — quest memo 와 동일.", "Campaign private memo — same as quest memo."))]
    Memo {
        #[command(subcommand)]
        sub: MemoCmd,
    },
    // DEV-449: 앱 · 웹에서 칠한 형광펜(DEV-443) — 에이전트가 사용자가 중요하게 본 곳을 보고, 시키면 칠한다.
    #[command(about = tf!("형광펜 — list / add / remove. 읽기 화면에서 칠한 곳(비공개, .guild/highlights/, gitignored).",
                          "Highlights — list / add / remove. Marks in the reading view (private, `.guild/highlights/`, gitignored)."))]
    Highlight {
        #[command(subcommand)]
        sub: HighlightCmd,
    },
    // DEV-501: 앱 · 서버의 "이 문서를 참고하는 문서" 와 같은 목록.
    #[command(about = tf!("이 문서를 참고하는 문서 — 본문 · 댓글에 [[이 문서]] 를 적은 퀘스트 · 캠페인 · 규칙 · 도서관.",
                          "Documents that reference this one — quests, campaigns, rules and library docs whose body or comments link to it with [[..]]."))]
    Backlinks { id: String },
    #[command(about = tf!("새 캠페인 생성 (자동 C-NNN slug)", "Create a new campaign (auto C-NNN slug)"))]
    New {
        #[arg(long)]
        title: String,
        #[arg(long = "start", help = tf!("ISO 날짜 (YYYY-MM-DD)", "ISO date (YYYY-MM-DD)"))]
        started_at: Option<String>,
        #[arg(long = "end")]
        ended_at: Option<String>,
    },
    #[command(about = tf!("캠페인 목록", "Campaign list"))]
    List {
        #[arg(long, help = tf!("필터: active | done", "Filter: active | done"))]
        status: Option<String>,
        // DEV-451 (REQ-039): 퀘스트 목록과 같은 쿼리 문법 — 키만 캠페인 것.
        #[arg(short = 'q', long = "query", value_name = "QUERY", allow_hyphen_values = true,
              help = tf!("쿼리로 거르기 — 예: 'status:active (end:overdue | title:출시*)'. 띄어 쓰면 그리고(& · AND), | 나 OR = 또는, 앞의 - = 아닌 것, ( ) 로 묶기, 여러 값 = any(a, b) 하나라도 · all(a, b) 모두 · only(a, b) 정확히 이것들만, 범위 a..b(끝 제외) · a..=b(끝 포함), * = 아무 글, /정규식/(대소문자 무시), 키 없는 낱말 = 제목 · 설명 · 번호 검색. 키: id · status(active · done) · start · end(날짜 · <=날짜 · 범위 · none; end 는 overdue = 끝 날이 지났는데 진행 중) · quest(퀘스트 번호 — 그 퀘스트가 연결된 캠페인) · checklist(open · done · none) · created · updated(날짜 · <=날짜 · 범위 · >=시각) · title · body(부분일치, =값 은 완전일치). --status 와는 그리고로 합친다.",
                         "Filter with a query — e.g. 'status:active (end:overdue | title:launch*)'. Separate terms = AND (& · AND), | or OR = OR, leading - = NOT, group with ( ), several values = any(a, b) one of them · all(a, b) all of them · only(a, b) exactly these, range a..b (end excluded) · a..=b (end included), * = any text, /regex/ (case-insensitive), bare words = search title, description and id. Keys: id, status (active, done), start, end (date, <=date, range, none; end also takes overdue = past its end and still active), quest (a quest id — campaigns that quest is linked to), checklist (open, done, none), created, updated (date, <=date, range, >=time), title, body (contains; =value is exact). ANDed with --status."))]
        query: Option<String>,
        // REQ-005: 도움말이 "상호배타" 라고 적혀 있는데 `quest list` 만 실제로
        // 막고 나머지는 --table 을 조용히 무시하고 JSON 을 냈다 — 같은 플래그
        // 조합에 서브커맨드마다 다른 (문서화되지 않은) 동작이라 스크립트
        // 작성자가 당한다. 핸들러에서 `ensure_table_json_exclusive` 로 통일한다.
        //
        // BUG-251: 여기에 `conflicts_with = "json"` 을 쓸 수 없다 — `json` 은
        // 전역 인자라 서브커맨드 스코프에서 clap 이 못 찾고, **debug 빌드에서만**
        // 도는 assertion 이 터진다("Argument or group 'json' ... does not exist").
        // 릴리즈 빌드로 검증하면 조용히 통과해서 CI(debug)에서만 드러난다.
        #[arg(long, help = tf!("정렬된 표(헤더 + 컬럼)로 출력 — 사람용. --json 과 상호배타.", "Aligned table output (header + columns) — for humans. Mutually exclusive with --json."))]
        table: bool,
    },
    #[command(about = tf!("캠페인 상세", "Campaign detail"))]
    Show { slug: String },
    // DEV-280: core `update_campaign` 은 title/description/기간을 모두 받고
    // 서버(PATCH)·GUI 는 이미 노출하는데 CLI 만 상태 변경(start/end)밖에
    // 없었다 — quest update 와 같은 옵션 규약으로 맞춘다.
    #[command(about = tf!("캠페인 제목 / 본문 / 기간 수정", "Update campaign title / body / dates"))]
    Update {
        slug: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long = "description-file", conflicts_with = "description",
              help = tf!("본문을 UTF-8 파일에서 읽기 (--description 과 상호배타).", "Read the body from a UTF-8 file (mutually exclusive with --description)."))]
        description_file: Option<std::path::PathBuf>,
        #[arg(long = "start", help = tf!("ISO 날짜 (YYYY-MM-DD)", "ISO date (YYYY-MM-DD)"))]
        started_at: Option<String>,
        #[arg(long = "end")]
        ended_at: Option<String>,
    },
    #[command(about = tf!("캠페인 변경 이력 — 상태 · 체크리스트(추가 · 체크 · 해제 · 삭제) · 체크리스트 모두 완료 · 연결 퀘스트 모두 완료. 최신 → 과거 순.", "Campaign change history — status, checklist (added, checked, unchecked, removed), checklist complete, all linked quests done. Newest to oldest."))]
    History { slug: String },
    #[command(about = tf!("상태 변경 → active", "Change status → active"))]
    Start { slug: String },
    #[command(about = tf!("상태 변경 → done", "Change status → done"))]
    End { slug: String },
    #[command(about = tf!("캠페인에 quest 연결", "Link a quest to a campaign"))]
    Link {
        campaign_slug: String,
        quest_slug: String,
    },
    #[command(about = tf!("캠페인에서 quest 연결 해제", "Unlink a quest from a campaign"))]
    Unlink {
        campaign_slug: String,
        quest_slug: String,
    },
    #[command(about = tf!("캠페인 삭제 (soft)", "Delete a campaign (soft)"))]
    Delete {
        slug: String,
        #[arg(long, help = tf!("안전장치 — 없으면 거부", "Safety guard — rejected without it"))]
        yes: bool,
    },
    #[command(about = tf!("체크리스트 명령", "Checklist commands"))]
    Checklist {
        #[command(subcommand)]
        sub: CampaignChecklistCmd,
    },
}

#[derive(Subcommand)]
enum CampaignChecklistCmd {
    #[command(about = tf!("항목 추가 (캠페인 파일 본문 끝에 - [ ] {{text}} 한 줄 append)", "Add an item (appends a `- [ ] {{text}}` line to the end of the campaign file body)"))]
    Add { campaign_slug: String, text: String },
    #[command(about = tf!("N번째 (1-based) 항목 체크", "Check the Nth (1-based) item"))]
    Check { campaign_slug: String, index: usize },
    #[command(about = tf!("N번째 (1-based) 항목 언체크", "Uncheck the Nth (1-based) item"))]
    Uncheck { campaign_slug: String, index: usize },
    #[command(name = "remove", about = tf!("N번째 (1-based) 항목 삭제", "Delete the Nth (1-based) item"))]
    Rm { campaign_slug: String, index: usize },
}

// DTO 는 `openguild_core::models` 에서 직접 사용. 위 use 문 참고.

// ─────────────────────────── HTTP 클라이언트 ───────────────────────────

/// DEV-401: 플러그인 훅이 부른 CLI 면 원격 서버에도 "누가 일으켰나" 를 알린다 — 그 요청이 낸
/// 변경이 같은 플러그인에게 돌아가지 않게. 사람이 친 명령이면 헤더를 붙이지 않는다.
fn chain_aware_client(origin: openguild_core::events::origin::Origin) -> reqwest::blocking::Client {
    use openguild_core::events::origin::HEADER;
    let mut headers = reqwest::header::HeaderMap::new();
    if !origin.is_user()
        && let Ok(v) = reqwest::header::HeaderValue::from_str(&origin.to_header())
    {
        headers.insert(HEADER, v);
    }
    // DEV-479: 터미널에서 친 명령이면 이 CLI 의 이름을 붙인다 — 서버 플러그인의 `ask()` 가 여기로 묻는다.
    if let Some(id) = remote_ask_client()
        && let Ok(v) = reqwest::header::HeaderValue::from_str(id)
    {
        headers.insert(openguild_core::events::origin::CLIENT_HEADER, v);
    }
    reqwest::blocking::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new())
}

/// DEV-479: 원격 모드 CLI 의 이름 — 터미널일 때만(물을 수 있을 때만) 있다. 없으면 서버는 아니요로 친다.
fn remote_ask_client() -> Option<&'static str> {
    use std::io::IsTerminal;
    static ID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        (std::io::stdin().is_terminal() && std::io::stderr().is_terminal()).then(|| {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default();
            format!("cli-{}-{nanos:x}", std::process::id())
        })
    })
    .as_deref()
}

/// DEV-479: 서버 플러그인이 이 CLI 에 묻는 것을 가져와 터미널에서 묻고 답한다. 명령이 도는 동안 뒤에서 돈다 —
/// 명령이 끝나면 프로세스와 함께 멈추고, 서버는 한동안 안 오는 창을 닫힌 것으로 보고 아니요로 친다.
fn start_remote_asks(base: &str) {
    use openguild_core::events::origin::CLIENT_HEADER;
    use openguild_core::plugins::guild::{AskOptions, Notifier, Terminal};
    static STARTED: std::sync::Once = std::sync::Once::new();
    let Some(id) = remote_ask_client() else {
        return;
    };
    let base = base.trim_end_matches('/').to_string();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("openguild-asks".into())
            .spawn(move || {
                #[derive(Deserialize)]
                struct Question {
                    id: u64,
                    plugin: String,
                    text: String,
                    options: AskOptions,
                }
                let http = reqwest::blocking::Client::builder()
                    .timeout(std::time::Duration::from_secs(40))
                    .build()
                    .unwrap_or_else(|_| reqwest::blocking::Client::new());
                let mut answered = std::collections::BTreeSet::new();
                loop {
                    let got = http
                        .get(format!("{base}/api/plugin-asks"))
                        .header(CLIENT_HEADER, id)
                        .send()
                        .and_then(|r| r.error_for_status())
                        .and_then(|r| r.json::<Vec<Question>>());
                    let Ok(qs) = got else {
                        // 옛 서버(경로 없음)나 끊김 — 잠시 쉬고 다시. 못 물은 질문은 서버가 아니요로 친다.
                        std::thread::sleep(std::time::Duration::from_secs(5));
                        continue;
                    };
                    for q in qs {
                        if !answered.insert(q.id) {
                            continue;
                        }
                        let yes = Terminal
                            .ask(&q.plugin, &q.text, &q.options, None)
                            .unwrap_or(false);
                        let _ = http
                            .post(format!("{base}/api/plugin-asks/{}", q.id))
                            .header(CLIENT_HEADER, id)
                            .json(&serde_json::json!({ "yes": yes }))
                            .send();
                    }
                }
            });
    });
}

struct HttpClient {
    base: String,
    http: reqwest::blocking::Client,
}

impl HttpClient {
    fn new(base: String) -> Self {
        start_remote_asks(&base);
        Self {
            base,
            http: chain_aware_client(openguild_core::events::origin::current()),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    /// 응답 코드 검사 후 JSON 디코드. 4xx/5xx 면 {"error": "..."} 추출.
    fn handle<T: for<'de> Deserialize<'de>>(&self, res: reqwest::blocking::Response) -> Result<T> {
        let status = res.status();
        let body = res.text().unwrap_or_default();
        // DEV-465: 플러그인이 대신 처리했다 — 본문은 만든 것이 아니라 `{"instead": 문장}` 이다.
        if status == reqwest::StatusCode::ACCEPTED
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
            && let Some(msg) = v.get("instead").and_then(|m| m.as_str())
        {
            return Err(anyhow::Error::new(openguild_core::AppError::Instead(
                msg.to_string(),
            )));
        }
        if !status.is_success() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
                && let Some(err) = v.get("error").and_then(|e| e.as_str())
            {
                return Err(anyhow!("{status}: {err}"));
            }
            return Err(anyhow!("{status}: {body}"));
        }
        if body.is_empty() {
            // 204 No Content 등 — caller 가 () 또는 Option 받기를 기대해야
            return serde_json::from_str("null")
                .context("empty body, response type does not allow null");
        }
        serde_json::from_str(&body).with_context(|| format!("failed to parse JSON: {body}"))
    }

    fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        let res = self.http.get(self.url(path)).send()?;
        self.handle(res)
    }

    fn get_query<Q: Serialize + ?Sized, T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        query: &Q,
    ) -> Result<T> {
        let res = self.http.get(self.url(path)).query(query).send()?;
        self.handle(res)
    }

    fn post<B: Serialize, T: for<'de> Deserialize<'de>>(&self, path: &str, body: &B) -> Result<T> {
        let res = self.http.post(self.url(path)).json(body).send()?;
        self.handle(res)
    }

    /// 서버가 오래 붙들 수 있는 요청 — 기본 시간 제한(30초) 대신 `wait`.
    fn post_waiting<B: Serialize, T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: &B,
        wait: std::time::Duration,
    ) -> Result<T> {
        let res = self
            .http
            .post(self.url(path))
            .timeout(wait)
            .json(body)
            .send()?;
        self.handle(res)
    }

    fn patch<B: Serialize, T: for<'de> Deserialize<'de>>(&self, path: &str, body: &B) -> Result<T> {
        let res = self.http.patch(self.url(path)).json(body).send()?;
        self.handle(res)
    }

    fn put<B: Serialize, T: for<'de> Deserialize<'de>>(&self, path: &str, body: &B) -> Result<T> {
        let res = self.http.put(self.url(path)).json(body).send()?;
        self.handle(res)
    }

    /// DEV-239: 쿼리 파라미터(예: 폴더 path — 한글/슬래시 포함 가능)를 안전하게
    /// percent-encode 하기 위해 문자열 concat 대신 reqwest `.query()` 사용.
    fn delete_no_body_query(&self, path: &str, query: &[(&str, &str)]) -> Result<()> {
        let res = self.http.delete(self.url(path)).query(query).send()?;
        let status = res.status();
        if !status.is_success() {
            let body = res.text().unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
                && let Some(err) = v.get("error").and_then(|e| e.as_str())
            {
                return Err(anyhow!("{status}: {err}"));
            }
            return Err(anyhow!("{status}: {body}"));
        }
        Ok(())
    }

    fn delete_query<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        let res = self.http.delete(self.url(path)).query(query).send()?;
        self.handle(res)
    }

    fn delete_no_body(&self, path: &str) -> Result<()> {
        let res = self.http.delete(self.url(path)).send()?;
        let status = res.status();
        if !status.is_success() {
            let body = res.text().unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
                && let Some(err) = v.get("error").and_then(|e| e.as_str())
            {
                return Err(anyhow!("{status}: {err}"));
            }
            return Err(anyhow!("{status}: {body}"));
        }
        Ok(())
    }

    // ── 도메인 메서드 ─────────────────────────────────────

    fn ping(&self) -> Result<String> {
        let res = self.http.get(self.url("/health")).send()?;
        let status = res.status();
        if !status.is_success() {
            return Err(anyhow!("{status}"));
        }
        Ok(res.text().unwrap_or_else(|_| "ok".to_string()))
    }

    fn list_quests(&self, q: &ListQuery) -> Result<Vec<Quest>> {
        let qs = list_query_to_querystring(q);
        let path = if qs.is_empty() {
            "/api/quests".to_string()
        } else {
            format!("/api/quests?{qs}")
        };
        self.get(&path)
    }

    fn list_deleted_quests(&self) -> Result<Vec<Quest>> {
        self.get("/api/deleted-quests")
    }

    fn quest_by_slug(&self, slug: &str) -> Result<QuestDetail> {
        self.get(&format!("/api/quests/by/{}", urlenc(slug)))
    }

    fn list_quest_history(
        &self,
        id: i64,
    ) -> Result<Vec<openguild_core::models::QuestHistoryEntry>> {
        self.get(&format!("/api/quests/{id}/history"))
    }

    fn quest_types(&self) -> Result<Vec<QuestType>> {
        self.get("/api/quest-types")
    }

    fn quest_statuses(&self) -> Result<Vec<QuestStatus>> {
        self.get("/api/quest-statuses")
    }

    fn create_quest(&self, body: &CreateQuestRequest) -> Result<Quest> {
        self.post("/api/quests", body)
    }

    fn update_quest(&self, id: i64, body: &UpdateQuestRequest) -> Result<Quest> {
        self.patch(&format!("/api/quests/{id}"), body)
    }

    fn delete_quest(&self, id: i64, cascade_ids: &[i64]) -> Result<()> {
        let qs = if cascade_ids.is_empty() {
            String::new()
        } else {
            let s = cascade_ids
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",");
            format!("?cascade={s}")
        };
        self.delete_no_body(&format!("/api/quests/{id}{qs}"))
    }

    fn restore_quest(&self, id: i64) -> Result<Quest> {
        self.patch(&format!("/api/quests/{id}/restore"), &serde_json::json!({}))
    }

    fn change_status(&self, id: i64, status_slug: &str) -> Result<Quest> {
        // DEV-048: status_slug 전용.
        self.patch(
            &format!("/api/quests/{id}/status"),
            &serde_json::json!({ "status_slug": status_slug }),
        )
    }

    fn change_type(&self, id: i64, type_prefix: &str) -> Result<Quest> {
        self.patch(
            &format!("/api/quests/{id}/type"),
            &serde_json::json!({ "new_type_prefix": type_prefix }),
        )
    }

    fn change_parent(&self, id: i64, parent_id: Option<i64>) -> Result<Quest> {
        self.patch(
            &format!("/api/quests/{id}/parent"),
            &serde_json::json!({ "parent_quest_id": parent_id }),
        )
    }

    fn add_prerequisite(&self, id: i64, prereq_id: i64) -> Result<()> {
        let res = self
            .http
            .post(self.url(&format!("/api/quests/{id}/prerequisites")))
            .json(&serde_json::json!({ "prerequisite_id": prereq_id }))
            .send()?;
        let status = res.status();
        if !status.is_success() {
            let body = res.text().unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
                && let Some(err) = v.get("error").and_then(|e| e.as_str())
            {
                return Err(anyhow!("{status}: {err}"));
            }
            return Err(anyhow!("{status}: {body}"));
        }
        Ok(())
    }

    fn remove_prerequisite(&self, id: i64, prereq_id: i64) -> Result<()> {
        self.delete_no_body(&format!("/api/quests/{id}/prerequisites/{prereq_id}"))
    }

    /// DEV-076: 희망 / 필수 기한 설정 / 해제.
    /// 각 인자: `Some(Some(d))` = 설정, `Some(None)` = 해제, `None` = 변경 없음.
    fn set_due_dates(
        &self,
        id: i64,
        desired_due: Option<Option<String>>,
        required_due: Option<Option<String>>,
    ) -> Result<Quest> {
        // serde_json 은 Option<Option<T>> 를 직접 표현 못 함 — 명시적 키 존재만
        // 제어. server 가 키 존재 여부로 "변경 의도" 구분.
        let mut body = serde_json::Map::new();
        if let Some(v) = desired_due {
            body.insert("desired_due".into(), serde_json::to_value(v).unwrap());
        }
        if let Some(v) = required_due {
            body.insert("required_due".into(), serde_json::to_value(v).unwrap());
        }
        self.patch(
            &format!("/api/quests/{id}/due"),
            &serde_json::Value::Object(body),
        )
    }

    fn create_snapshot(&self) -> Result<openguild_core::snapshot::SnapshotInfo> {
        self.post("/api/admin/snapshot", &serde_json::json!({}))
    }

    fn list_snapshots(&self) -> Result<Vec<openguild_core::snapshot::SnapshotInfo>> {
        self.get("/api/admin/snapshots")
    }

    fn delete_snapshot(&self, timestamp: &str) -> Result<()> {
        self.delete_no_body(&format!("/api/admin/snapshots/{timestamp}"))
    }

    fn restore_snapshot(
        &self,
        to: Option<String>,
    ) -> Result<openguild_core::snapshot::SnapshotInfo> {
        let body = match to {
            Some(ts) => serde_json::json!({ "to": ts }),
            None => serde_json::json!({}),
        };
        let resp: serde_json::Value = self.post("/api/admin/restore", &body)?;
        // 응답에는 timestamp 만 있음 — list 에서 size 채우기 위해 한 번 더 조회.
        let ts = resp
            .get("restored_to")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                anyhow!(tf!(
                    "server 응답에 restored_to 누락",
                    "server response missing restored_to"
                ))
            })?
            .to_string();
        let list = self.list_snapshots()?;
        list.into_iter().find(|s| s.timestamp == ts).ok_or_else(|| {
            anyhow!(tf!(
                "복원된 snapshot 정보 누락",
                "restored snapshot info missing"
            ))
        })
    }

    /// DEV-022: 시점 복원 (journal replay) — HTTP admin.
    fn restore_to_point(&self, target_ts: &str) -> Result<openguild_core::replay::ReplayReport> {
        let resp: serde_json::Value = self.post(
            "/api/admin/restore",
            &serde_json::json!({ "at": target_ts }),
        )?;
        Ok(openguild_core::replay::ReplayReport {
            target_ts: resp
                .get("replayed_to")
                .and_then(|v| v.as_str())
                .unwrap_or(target_ts)
                .to_string(),
            applied: resp.get("applied").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            pre_backup: resp
                .get("pre_backup")
                .and_then(|v| v.as_str())
                .map(String::from),
        })
    }

    // ── Campaign (DEV-011 commit 3) ───────────────────────

    fn campaign_create(
        &self,
        body: &openguild_core::models::CreateCampaignRequest,
    ) -> Result<openguild_core::models::CampaignRow> {
        self.post("/api/campaigns", body)
    }

    fn campaign_list(
        &self,
        status: Option<&str>,
        query: Option<&str>,
    ) -> Result<Vec<openguild_core::models::CampaignRow>> {
        let mut params = Vec::new();
        if let Some(s) = status {
            params.push(format!("status={}", urlenc(s)));
        }
        if let Some(q) = query {
            params.push(format!("q={}", urlenc(q)));
        }
        let path = if params.is_empty() {
            "/api/campaigns".to_string()
        } else {
            format!("/api/campaigns?{}", params.join("&"))
        };
        self.get(&path)
    }

    fn campaign_show(&self, slug: &str) -> Result<openguild_core::models::CampaignDetail> {
        self.get(&format!("/api/campaigns/{slug}"))
    }

    /// DEV-226: 캠페인 변경 이력 — quest history 와 대칭.
    fn campaign_history(
        &self,
        slug: &str,
    ) -> Result<Vec<openguild_core::models::CampaignHistoryEntry>> {
        self.get(&format!("/api/campaigns/{slug}/history"))
    }

    fn campaign_update(
        &self,
        slug: &str,
        body: &openguild_core::models::UpdateCampaignRequest,
    ) -> Result<openguild_core::models::CampaignRow> {
        self.patch(&format!("/api/campaigns/{slug}"), body)
    }

    fn campaign_delete(&self, slug: &str) -> Result<()> {
        self.delete_no_body(&format!("/api/campaigns/{slug}"))
    }

    fn campaign_link(&self, campaign_slug: &str, quest_slug: &str) -> Result<()> {
        let body = openguild_core::models::LinkQuestRequest {
            quest_slug: quest_slug.to_string(),
        };
        let _: serde_json::Value =
            self.post(&format!("/api/campaigns/{campaign_slug}/quests"), &body)?;
        Ok(())
    }

    fn campaign_unlink(&self, campaign_slug: &str, quest_slug: &str) -> Result<()> {
        self.delete_no_body(&format!(
            "/api/campaigns/{campaign_slug}/quests/{quest_slug}"
        ))
    }

    fn campaign_checklist_add(
        &self,
        campaign_slug: &str,
        text: &str,
    ) -> Result<openguild_core::models::CampaignChecklistItem> {
        let body = openguild_core::models::AddChecklistRequest {
            text: text.to_string(),
        };
        self.post(&format!("/api/campaigns/{campaign_slug}/checklist"), &body)
    }

    fn campaign_checklist_set(
        &self,
        campaign_slug: &str,
        index: usize,
        checked: bool,
    ) -> Result<()> {
        let body = openguild_core::models::UpdateChecklistRequest {
            text: None,
            checked: Some(checked),
            order_idx: None,
        };
        let _: serde_json::Value = self.patch(
            &format!("/api/campaigns/{campaign_slug}/checklist/{index}"),
            &body,
        )?;
        Ok(())
    }

    fn campaign_checklist_rm(&self, campaign_slug: &str, index: usize) -> Result<()> {
        self.delete_no_body(&format!("/api/campaigns/{campaign_slug}/checklist/{index}"))
    }

    // ─── 태그 정의 (top-level tag 그룹) ───

    fn tag_defs(&self) -> Result<Vec<openguild_core::models::QuestTagDef>> {
        self.get("/api/tag-defs")
    }

    fn tag_def_upsert(
        &self,
        slug: &str,
        color: &str,
        description: &str,
    ) -> Result<openguild_core::models::QuestTagDef> {
        self.post(
            "/api/tag-defs",
            &serde_json::json!({ "slug": slug, "color": color, "description": description }),
        )
    }

    fn tag_def_delete(&self, slug: &str) -> Result<()> {
        self.delete_no_body(&format!("/api/tag-defs/{}", urlenc(slug)))
    }

    /// BUG-231: 파일 원문을 HTTP body로 바로 흘려보내 Vec/base64 메모리 복제를 피한다.
    fn upload_attachment_stream(
        &self,
        file: &std::path::Path,
        ext: &str,
        name: &str,
    ) -> Result<String> {
        let body = std::fs::File::open(file)
            .with_context(|| format!("파일 열기 실패: {}", file.display()))?;
        let res = self
            .http
            .post(self.url("/api/attachments/stream"))
            .query(&[("ext", ext), ("name", name)])
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(reqwest::blocking::Body::new(body))
            .send()?;
        self.handle(res)
    }
}

// ─────────────────────────── Backend (Http / Local) ───────────────────────────

/// DEV-164: `info` 결과 묶음 — 길드 메타 + index.db 요약 + snapshot/journal.
struct CliInfo {
    path: std::path::PathBuf,
    guild: openguild_core::guild_file::GuildFile,
    summary: openguild_core::maintenance::IndexSummary,
    snapshots: Vec<openguild_core::snapshot::SnapshotInfo>,
    journal_total: i64,
}

/// DEV-441: 원격 길드의 도서관을 `dest` 에 폴더 구조 그대로 펼친다 — 서버가 보낸 zip 을 푼다.
///
/// 펼치는 규칙(제목 → 파일 이름, 첨부 폴더)은 서버가 로컬과 같은 함수로 정했다. 여기서는 받은 것을 그대로
/// 풀기만 하되 두 가지를 지킨다: zip 안 이름이 `dest` 밖을 가리키면(`..`, 절대 경로) 버리고, 이미 있는 파일은
/// 덮지 않고 ` (2)` 를 붙인다 — 로컬 내보내기와 같다.
fn remote_library_export(
    h: &HttpClient,
    dest: &str,
    folder: Option<&str>,
    id: Option<&str>,
) -> Result<Vec<(String, std::path::PathBuf)>> {
    let dest = std::path::Path::new(dest);
    if !dest.is_dir() {
        return Err(anyhow!(tf!(
            "내보낼 폴더가 없습니다: {}",
            "no such folder to export into: {}",
            dest.display()
        )));
    }
    let mut query: Vec<(&str, &str)> = Vec::new();
    if let Some(i) = id {
        query.push(("id", i));
    } else if let Some(f) = folder {
        query.push(("folder", f));
    }
    let res = h
        .http
        .get(h.url("/api/library/export.zip"))
        .query(&query)
        .send()?;
    let status = res.status();
    if !status.is_success() {
        let body = res.text().unwrap_or_default();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
            && let Some(err) = v.get("error").and_then(|e| e.as_str())
        {
            return Err(anyhow!("{status}: {err}"));
        }
        return Err(anyhow!("{status}: {body}"));
    }
    let bytes = res.bytes()?.to_vec();
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    rt.block_on(async {
        let zip = async_zip::base::read::mem::ZipFileReader::new(bytes)
            .await
            .map_err(|e| {
                anyhow!(tf!(
                    "받은 zip 을 읽지 못했습니다: {e}",
                    "could not read the zip: {e}"
                ))
            })?;
        let mut written = Vec::new();
        for i in 0..zip.file().entries().len() {
            let name = zip.file().entries()[i]
                .filename()
                .as_str()
                .map(|s| s.to_string())
                .unwrap_or_default();
            if name.ends_with('/') {
                continue; // 폴더 항목 — 파일을 쓸 때 만든다.
            }
            let Some(rel) = safe_zip_rel(&name) else {
                continue;
            };
            let mut buf = Vec::new();
            let mut r = zip
                .reader_with_entry(i)
                .await
                .map_err(|e| anyhow!("{name}: {e}"))?;
            r.read_to_end_checked(&mut buf)
                .await
                .map_err(|e| anyhow!("{name}: {e}"))?;
            let target = unique_path(&dest.join(&rel));
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, &buf)?;
            let shown = target
                .strip_prefix(dest)
                .unwrap_or(&target)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            written.push((shown, target));
        }
        written.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(written)
    })
}

/// zip 안 이름을 `dest` 아래 상대 경로로. 밖을 가리키는 것(`..`, 절대 경로, 드라이브 문자)은 `None`.
fn safe_zip_rel(name: &str) -> Option<std::path::PathBuf> {
    let mut out = std::path::PathBuf::new();
    for seg in name.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains(':') {
            return None;
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 이미 있으면 ` (2)`, ` (3)` … — 내보내기가 남의 파일을 지우면 안 된다.
fn unique_path(p: &std::path::Path) -> std::path::PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = p.extension().map(|e| e.to_string_lossy().into_owned());
    for n in 2.. {
        let name = match &ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let cand = p.with_file_name(name);
        if !cand.exists() {
            return cand;
        }
    }
    unreachable!()
}

/// 백엔드 추상화. 같은 메서드 시그니처로 HTTP / Local 양쪽 지원.
///
/// - Http: 기존 reqwest blocking 클라이언트 위임
/// - Local: tokio runtime 으로 `core::services::*` 직접 호출
enum Backend {
    Http(HttpClient),
    // BUG-349: 상자에 넣는다 — 윈도우에서 `LocalBackend` 가 커서(256B 대 48B) clippy `large_enum_variant` 가
    // 걸리고, 그러면 `just test` 가 시험 전에 멈췄다. 백엔드는 프로세스에 한 번 만들어 비용이 없다.
    Local(Box<LocalBackend>),
}

struct LocalBackend {
    store: openguild_core::Store,
    rt: tokio::runtime::Runtime,
    /// 호스트 길드 경로 (info 출력용)
    guild_path: std::path::PathBuf,
}

/// DEV-378: CLI 는 곧 끝나는 프로세스라 전달이 도중에 끊긴다. 종료 직전에
/// 짧은 유예를 준다 — 여기서 재시도 큐까지 만들면 범위가 터진다.
///
/// `Drop` 에 두는 이유는 `run()` 의 **모든** 종료 경로(에러 `?` 포함)를
/// 지나가야 하기 때문이다. 플러그인이 없으면 sink 가 없어 즉시 돌아온다.
const PLUGIN_DRAIN_MS: u64 = 2_000;

impl Drop for LocalBackend {
    fn drop(&mut self) {
        let budget = std::time::Duration::from_millis(
            std::env::var("OPENGUILD_PLUGIN_DRAIN_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(PLUGIN_DRAIN_MS),
        );
        let finished = self.store.drain_events(budget);
        // DEV-381: 전달 실패를 조용히 삼키지 않는다. **유예 뒤에** 읽어야 그
        // 사이 실패한 것까지 잡힌다.
        for p in self.store.plugin_problems() {
            eprintln!("{}", tf!("⚠ 플러그인 — {}", "⚠ plugin — {}", p));
        }
        if !finished {
            // 조용히 버리지 않는다 — 왜 안 갔는지는 알아야 한다.
            //
            // BUG-334: **"중단했습니다" 는 사실이 아니었다.** 여기서 하는 일은 기다리기를
            // 그만두는 것뿐이고, 띄운 훅은 계속 돈다 — 재 보니 2초에 잘렸다고 찍힌 뒤에도
            // 8초짜리 훅이 멀쩡히 끝나고 결과를 남겼다. 그런데 문구가 죽었다는 뜻으로
            // 읽혀서, 사용자가 실패로 보고 결과를 안 기다렸다(admin).
            eprintln!(
                "{}",
                tf!(
                    "⚠ 플러그인 전달을 {}ms 까지만 기다렸습니다 — 훅은 계속 돌고 있을 수 있습니다(곧 끝납니다). 끝까지 기다리려면 OPENGUILD_PLUGIN_DRAIN_MS 를 올리세요.",
                    "⚠ waited {}ms for plugin delivery and stopped waiting — the hook may still be running and finish shortly. To wait for it, raise OPENGUILD_PLUGIN_DRAIN_MS.",
                    budget.as_millis()
                )
            );
        }
    }
}

/// DEV-222: `--description` / `--description-file` 통합 해석 — 파일 지정 시
/// UTF-8 로 읽는다 (clap `conflicts_with` 로 동시 지정은 이미 거부됨).
fn resolve_description_input(
    inline: Option<String>,
    file: Option<std::path::PathBuf>,
) -> Result<Option<String>> {
    match file {
        Some(p) => {
            let s = std::fs::read_to_string(&p)
                .with_context(|| format!("description 파일 읽기 실패: {}", p.display()))?;
            Ok(Some(s.trim_end().to_string()))
        }
        None => Ok(inline),
    }
}

/// DEV-210: `restore --at` 키워드 해석 — `latest`(대소문자 무시) 는 journal
/// 전체 재적용(= 최신 상태 복구)을 뜻하는 먼 미래 시각으로 치환. 그 외는
/// ISO 문자열 그대로(파싱/검증은 core 의 replay 가 담당).
fn resolve_at_keyword(at: &str) -> String {
    if at.eq_ignore_ascii_case("latest") {
        "9999-12-31T23:59:59Z".to_string()
    } else {
        at.to_string()
    }
}

/// `comment show --id <target>` 의 부모/자식 범위 조절 — admin 요청.
/// `depth` 만큼 답글을 BFS 로 따라가고(0 = target 만), `with_parents` 면
/// root 까지의 조상 체인도 앞에 붙인다(오래된 순). GUI(DEV-200)는 시각적으로
/// 2단까지만 보여주지만 실제 parent_id 체인은 임의 깊이라 CLI 는 그대로 노출.
/// target 이 없으면 None.
fn select_thread(
    entries: Vec<openguild_core::repo::comments::CommentEntry>,
    target: u64,
    depth: usize,
    with_parents: bool,
) -> Option<Vec<openguild_core::repo::comments::CommentEntry>> {
    use std::collections::HashMap;
    let by_id: HashMap<u64, openguild_core::repo::comments::CommentEntry> =
        entries.into_iter().map(|e| (e.id, e)).collect();
    let root = by_id.get(&target)?.clone();

    let mut out = Vec::new();
    if with_parents {
        let mut chain = Vec::new();
        let mut cur = root.parent_id;
        let mut seen = std::collections::HashSet::new();
        while let Some(pid) = cur {
            if !seen.insert(pid) {
                break; // 방어적 cycle 가드 — 정상 데이터에선 발생 안 함.
            }
            let Some(p) = by_id.get(&pid) else { break };
            chain.push(p.clone());
            cur = p.parent_id;
        }
        chain.reverse(); // 가장 오래된(root) 조상부터.
        out.extend(chain);
    }
    out.push(root);

    let mut frontier = vec![target];
    for _ in 0..depth {
        let mut next = Vec::new();
        for pid in &frontier {
            let mut children: Vec<_> = by_id
                .values()
                .filter(|e| e.parent_id == Some(*pid))
                .cloned()
                .collect();
            children.sort_by(|a, b| a.ts.cmp(&b.ts));
            for c in children {
                next.push(c.id);
                out.push(c);
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    Some(out)
}

/// BUG-166: 규칙 원격(HTTP) 응답 DTO — server `routes/rules.rs` 의
/// RulesListResponse / RuleResponse 와 1:1. 필요한 필드만 받는다(serde 는
/// 나머지를 무시하므로 서버가 필드를 더해도 안 깨진다).
#[derive(Debug, Deserialize)]
struct RulesListDto {
    entries: Vec<openguild_core::repo::rules::RuleEntry>,
}

#[derive(Debug, Deserialize)]
struct RuleDto {
    /// 파일 부재 시 null — 로컬 모드의 `Option<String>` 과 같은 의미.
    content: Option<String>,
    /// DEV-435: 파일 번호. 이 필드가 없던 서버는 0.
    #[serde(default)]
    version: u64,
}

/// DEV-333: 규칙 1건 — 태그 조회/설정 응답용(원격 모드).
#[derive(Debug, Deserialize)]
struct RuleEntryDto {
    #[serde(default)]
    tags: Vec<String>,
}

/// BUG-166: URL 경로 세그먼트 인코딩.
///
/// 규칙 slug 는 **공백을 포함할 수 있다**(`[[코딩 규칙]]` 처럼 파일명이 곧
/// slug — BUG-156). 그대로 경로에 끼우면 원격 요청이 깨지므로 unreserved
/// 문자(RFC 3986: ALPHA / DIGIT / `-` `.` `_` `~`)만 남기고 나머지는 %XX 로
/// 바꾼다. 의존성을 새로 넣지 않기 위한 최소 구현.
fn urlenc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// DEV-216: 도서관 문서 DTO — 서버 응답(BookResponse: book_id + flatten row)과
/// 동일 형태. 로컬 모드는 LibraryDocRow 에서 변환.
#[derive(Debug, Serialize, Deserialize)]
struct BookDto {
    book_id: String,
    number: i64,
    title: String,
    body: String,
    /// DEV-333: 태그 — 원격 응답에도 실려 온다(BookResponse 가 LibraryDocRow flatten).
    #[serde(default)]
    tags: Vec<String>,
    /// DEV-239: 소속 폴더 경로 ("" = 최상위).
    #[serde(default)]
    path: String,
    created_at: String,
    updated_at: String,
    deleted_at: Option<String>,
    #[serde(default)]
    attachments: Vec<openguild_core::models::quest::QuestAttachment>,
    /// DEV-435: 파일 번호(DEV-433) — `library update --base-version` 으로 돌려보낸다.
    #[serde(default)]
    version: u64,
}

/// REQ-027 후속: 태그 **모두 가진 것만**(AND) — 로컬·원격이 같은 규칙을 쓰도록 한 곳에 둔다.
fn filter_by_tags(rows: Vec<BookDto>, tags: &[String]) -> Vec<BookDto> {
    if tags.is_empty() {
        return rows;
    }
    rows.into_iter()
        .filter(|b| tags.iter().all(|t| b.tags.iter().any(|x| x == t)))
        .collect()
}

impl From<openguild_core::ops::library::LibraryDocRow> for BookDto {
    fn from(r: openguild_core::ops::library::LibraryDocRow) -> Self {
        Self {
            book_id: r.book_id(),
            number: r.number,
            title: r.title,
            body: r.body,
            tags: r.tags,
            path: r.path,
            created_at: r.created_at,
            updated_at: r.updated_at,
            deleted_at: r.deleted_at,
            attachments: Vec::new(),
            version: 0,
        }
    }
}

#[derive(Debug, Deserialize)]
struct CommentsListDto {
    entries: Vec<openguild_core::repo::comments::CommentEntry>,
}

#[derive(Debug, Deserialize)]
struct ContentDto {
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReindexSkippedDto {
    path: String,
    reason: String,
}

#[derive(Debug, Deserialize)]
struct ReindexHttpDto {
    types_loaded: usize,
    statuses_loaded: usize,
    quests_loaded: usize,
    dependencies_loaded: usize,
    #[serde(default)]
    positions_restored: usize,
    // BUG-286: 옛 서버는 이 필드를 안 보낸다 — default 로 받는다.
    #[serde(default)]
    positions_migrated: usize,
    #[serde(default)]
    campaigns_loaded: usize,
    #[serde(default)]
    comments_loaded: usize,
    #[serde(default)]
    memos_loaded: usize,
    #[serde(default)]
    tags_loaded: usize,
    #[serde(default)]
    history_loaded: usize,
    #[serde(default)]
    history_exported: usize,
    #[serde(default)]
    library_loaded: usize,
    #[serde(default)]
    skipped: Vec<ReindexSkippedDto>,
}

#[derive(Debug, Deserialize)]
struct SaveTemplateDto {
    path: String,
}

#[derive(Debug, Deserialize)]
struct InfoHttpDto {
    path: std::path::PathBuf,
    guild: openguild_core::guild_file::GuildFile,
    summary: openguild_core::maintenance::IndexSummary,
    snapshots: Vec<openguild_core::snapshot::SnapshotInfo>,
    journal_total: i64,
}

impl From<ReindexHttpDto> for openguild_core::reindex::ReindexReport {
    fn from(r: ReindexHttpDto) -> Self {
        Self {
            types_loaded: r.types_loaded,
            statuses_loaded: r.statuses_loaded,
            quests_loaded: r.quests_loaded,
            dependencies_loaded: r.dependencies_loaded,
            positions_restored: r.positions_restored,
            positions_migrated: r.positions_migrated,
            campaigns_loaded: r.campaigns_loaded,
            comments_loaded: r.comments_loaded,
            memos_loaded: r.memos_loaded,
            tags_loaded: r.tags_loaded,
            history_loaded: r.history_loaded,
            history_exported: r.history_exported,
            library_loaded: r.library_loaded,
            skipped: r.skipped.into_iter().map(|s| (s.path, s.reason)).collect(),
        }
    }
}

/// DEV-239: 도서관 폴더 DTO.
#[derive(Debug, Serialize, Deserialize)]
struct FolderDto {
    path: String,
    created_at: String,
    updated_at: String,
}

impl From<openguild_core::ops::library::LibraryFolderRow> for FolderDto {
    fn from(r: openguild_core::ops::library::LibraryFolderRow) -> Self {
        Self {
            path: r.path,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

impl Backend {
    /// `--remote` / `OPENGUILD_REMOTE` 지정 시 Http, 그 외 로컬 모드.
    /// 로컬 모드: `--guild PATH` 또는 cwd 부터 `.guild` 자동 탐색.
    fn new(remote: Option<String>, guild_arg: Option<String>) -> Result<Self> {
        let remote = remote.or_else(|| std::env::var("OPENGUILD_REMOTE").ok());
        if let Some(url) = remote {
            return Ok(Backend::Http(HttpClient::new(url)));
        }

        // 로컬 모드 — 길드 경로 결정.
        // DEV-319: `--guild` 값이 경로로 안 풀리면 길드 "이름"으로도 시도
        // (최근 접속 길드 목록에서 매칭). `resolve_guild_ref` 가 경로/이름
        // 판정과 모호함/미발견 에러 메시지까지 전부 처리.
        let guild_path = if let Some(p) = guild_arg {
            openguild_core::guild_file::resolve_guild_ref(&p)?
        } else {
            openguild_core::guild_file::find_from_cwd().ok_or_else(|| {
                anyhow!(
                    "no .guild found in cwd or its ancestors.\n\
                     로컬 모드: `openguild init` 으로 길드를 만드세요.\n\
                     원격 모드: `--remote URL` 또는 env OPENGUILD_REMOTE 지정."
                )
            })?
        };

        // Store 가 .guild/index.db + journal.db 자동 마이그레이션 + 시드.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("failed to start tokio runtime")?;
        let store = rt.block_on(openguild_core::Store::open(&guild_path))?;
        if let Some(aside) = &store.index_recovered {
            eprintln!(
                "{}",
                tf!(
                    "⚠ index.db(캐시)가 망가져 있어 파일에서 새로 만들었습니다 — 옛 파일: {}",
                    "⚠ index.db (cache) was corrupt and has been rebuilt from files — old file: {}",
                    aside.display()
                )
            );
        }

        // DEV-117: 여기서 `recents::add` 를 호출하지 않는다.
        //
        // 과거엔 매 CLI 호출 (e.g. `openguild quest comment add ...`) 마다
        // recents 가 갱신되어 사용자가 다른 길드에서 GUI 작업 중이어도
        // CLI 활동을 한 길드가 Welcome 의 '최근 연 길드' 최상단으로 올라가
        // 사용자에게 "왜 내가 안 연 길드가 최상단에 있나" 라는 혼란을 줬다.
        // recents 의 의미는 'GUI 로 사용자가 직접 연 길드' — CLI 활동은 X.
        // GUI 의 `recents::add` 호출 (gui/src/lib.rs) 만 유지.

        Ok(Backend::Local(Box::new(LocalBackend {
            store,
            rt,
            guild_path,
        })))
    }

    /// AppError → anyhow::Error 변환.
    fn map_err<T>(r: openguild_core::AppResult<T>) -> Result<T> {
        r.map_err(|e| match e {
            // DEV-435: 저장하지 않았다 — 무엇과 부딪혔는지(지금 내용)를 함께 보여 다시 시작할 수 있게.
            openguild_core::AppError::EditConflict(c) => match &c.current {
                Some(cur) => anyhow!(
                    "{}\n\n{}\n{cur}",
                    c.message,
                    tf!("--- 지금 내용 ---", "--- current content ---")
                ),
                None => anyhow!("{}", c.message),
            },
            // DEV-465: 실패가 아니다 — `main` 이 알아보고 안내만 찍고 정상 종료한다.
            e @ openguild_core::AppError::Instead(_) => anyhow::Error::new(e),
            other => anyhow!("{other}"),
        })
    }

    /// Local 모드에서 비정상 quest 파일 (파싱 실패 / 정의되지 않은 status) 을
    /// stderr 로 경고. 그런 파일은 reindex·동기화에서 조용히 skip 되므로 GUI
    /// 시동 알림과 동일 취지로 사용자에게 알린다. Http 모드 / 조회 실패는 noop.
    fn warn_problem_files(&self) {
        if let Backend::Local(l) = self {
            let scan =
                l.rt.block_on(openguild_core::health::scan_quest_files(&l.store));
            // BUG-395: 읽지 못한 파일은 내용 문제가 아니다 — 경로 · reindex 안내 없이 짧게.
            for msg in &scan.unreadable {
                eprintln!("⚠ {msg}");
            }
            let problems = scan.problems;
            if !problems.is_empty() {
                eprintln!(
                    "{}",
                    tf!(
                        "⚠ 비정상 파일 {} 개 감지 (캐시에서 제외됨):",
                        "⚠ {} problem file(s) detected (excluded from cache):",
                        problems.len()
                    )
                );
                for (path, why) in &problems {
                    eprintln!("    - {path}: {why}");
                }
                eprintln!(
                    "{}",
                    tf!(
                        "  파일을 고치거나 status 를 정의한 뒤 `openguild reindex` 하세요.",
                        "  fix the file or define the status, then run `openguild reindex`."
                    )
                );
            }
        }
    }

    // ── 도메인 메서드 ──────────────────────────────────────

    /// DEV-221: 길드 전체 댓글 횡단 검색 — quest + campaign 캐시 UNION.
    ///
    /// DEV-262: `quest comment list` 와 옵션셋/정렬 정책을 통일 — SQL 은 값
    /// 필터(author/since/until/grep/discussion/unresolved)만 적용하고, 정렬
    /// (기본 오래된순 = 대화 흐름, `--reverse` 로 최신순) 과 개수 제한은
    /// `quest comment list` 와 동일하게 **Rust 쪽에서 필터 적용 후** 처리 —
    /// top_only/reply_to 필터가 limit 보다 먼저 걸리게 하기 위함.
    #[allow(clippy::too_many_arguments)]
    fn comments_search(
        &self,
        author: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
        grep: Option<&str>,
        discussion: bool,
        unresolved: bool,
        q: Option<&str>,
    ) -> Result<Vec<GlobalComment>> {
        if let Backend::Http(c) = self {
            let mut query: Vec<(&str, String)> = Vec::new();
            if let Some(value) = author {
                query.push(("author", value.to_string()));
            }
            if let Some(value) = since {
                query.push(("since", value.to_string()));
            }
            if let Some(value) = until {
                query.push(("until", value.to_string()));
            }
            if let Some(value) = grep {
                query.push(("grep", value.to_string()));
            }
            if discussion {
                query.push(("discussion", "true".to_string()));
            }
            if unresolved {
                query.push(("unresolved", "true".to_string()));
            }
            if let Some(value) = q {
                query.push(("q", value.to_string()));
            }
            return c.get_query("/api/comments", &query);
        }
        let Backend::Local(l) = self else {
            unreachable!()
        };
        Self::map_err(
            l.rt.block_on(openguild_core::services::comments::search_global(
                &l.store.index_pool,
                GlobalCommentsFilter {
                    author,
                    since,
                    until,
                    grep,
                    discussion,
                    unresolved,
                    query: q,
                },
            )),
        )
    }

    /// REQ-009: 강화된 검색. HTTP / 로컬 파리티 — 서버 라우트와 core 호출이
    /// 같은 결과를 낸다.
    fn search_enhanced(
        &self,
        query: &str,
        fields: &[openguild_core::ops::search::SearchField],
        limit: Option<usize>,
    ) -> Result<Vec<openguild_core::ops::search::SearchHit>> {
        if let Backend::Http(c) = self {
            let mut q: Vec<(&str, String)> = vec![("q", query.to_string())];
            let joined = fields
                .iter()
                .map(|f| f.as_str())
                .collect::<Vec<_>>()
                .join(",");
            q.push(("in", joined));
            if let Some(n) = limit {
                q.push(("limit", n.to_string()));
            }
            return c.get_query("/api/search", &q);
        }
        let Backend::Local(l) = self else {
            unreachable!()
        };
        Self::map_err(l.rt.block_on(openguild_core::ops::search::search(
            &l.store, query, fields, limit,
        )))
    }

    fn ping(&self) -> Result<String> {
        match self {
            Backend::Http(c) => c.ping(),
            Backend::Local(l) => Ok(format!("local mode ({})", l.guild_path.display())),
        }
    }

    fn list_quests(&self, q: &ListQuery) -> Result<Vec<Quest>> {
        match self {
            Backend::Http(c) => c.list_quests(q),
            Backend::Local(l) => {
                // REQ-010: 첨부 이름 검색은 ops 래퍼(사이드카 사전 스캔) 경유.
                Self::map_err(l.rt.block_on(openguild_core::ops::quests::list_quests(&l.store, q)))
            }
        }
    }

    fn list_deleted_quests(&self) -> Result<Vec<Quest>> {
        match self {
            Backend::Http(c) => c.list_deleted_quests(),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(quest_svc::list_deleted(&l.store.index_pool)))
            }
        }
    }

    fn quest_by_slug(&self, slug: &str) -> Result<QuestDetail> {
        match self {
            Backend::Http(c) => c.quest_by_slug(slug),
            Backend::Local(l) => {
                let mut d = Self::map_err(
                    l.rt.block_on(quest_svc::get_by_slug(&l.store.index_pool, slug)),
                )?;
                // BUG-295: 첨부는 sidecar 파일이 진리원이라 캐시 조회가 안 채운다(DEV-156).
                // GUI·서버는 채우는데 CLI 만 안 채워서 **첨부가 있어도 없다고 답했다** —
                // 에이전트가 붙여 둔 스펙·목업을 못 보고 일하게 된다.
                d.attachments =
                    openguild_core::ops::attachments::list_quest_attachments(&l.store, slug);
                d.version = openguild_core::ops::quests::file_version(&l.store, slug);
                Ok(d)
            }
        }
    }

    fn list_quest_history(
        &self,
        id: i64,
    ) -> Result<Vec<openguild_core::models::QuestHistoryEntry>> {
        match self {
            Backend::Http(c) => c.list_quest_history(id),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(quest_svc::list_history(&l.store.index_pool, id)))
            }
        }
    }

    fn quest_types(&self) -> Result<Vec<QuestType>> {
        match self {
            Backend::Http(c) => c.quest_types(),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(meta_svc::list_quest_types(&l.store.index_pool)))
            }
        }
    }

    fn quest_statuses(&self) -> Result<Vec<QuestStatus>> {
        match self {
            Backend::Http(c) => c.quest_statuses(),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(meta_svc::list_quest_statuses(&l.store.index_pool)))
            }
        }
    }

    // ── mutations: ops::* (파일 + journal + auto block) ──

    fn create_quest(&self, body: CreateQuestRequest) -> Result<Quest> {
        match self {
            Backend::Http(c) => c.create_quest(&body),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::create_quest(&l.store, body)))
            }
        }
    }

    fn update_quest(&self, id: i64, body: UpdateQuestRequest) -> Result<Quest> {
        match self {
            Backend::Http(c) => c.update_quest(id, &body),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::update_quest(&l.store, id, body)))
            }
        }
    }

    fn delete_quest(&self, id: i64, cascade_ids: &[i64]) -> Result<()> {
        match self {
            Backend::Http(c) => c.delete_quest(id, cascade_ids),
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::delete_quest(
                &l.store,
                id,
                cascade_ids,
            ))),
        }
    }

    fn restore_quest(&self, id: i64) -> Result<Quest> {
        match self {
            Backend::Http(c) => c.restore_quest(id),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::restore_quest(&l.store, id)))
            }
        }
    }

    fn change_status(&self, id: i64, status_slug: &str) -> Result<Quest> {
        match self {
            Backend::Http(c) => c.change_status(id, status_slug),
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::change_status(
                &l.store,
                id,
                ChangeStatusRequest {
                    status_slug: status_slug.to_string(),
                },
            ))),
        }
    }

    fn change_type(&self, id: i64, type_prefix: &str) -> Result<Quest> {
        match self {
            Backend::Http(c) => c.change_type(id, type_prefix),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::change_quest_type(
                    &l.store,
                    id,
                    ChangeTypeRequest {
                        new_type_prefix: type_prefix.to_string(),
                    },
                )))
            }
        }
    }

    fn change_parent(&self, id: i64, parent_id: Option<i64>) -> Result<Quest> {
        match self {
            Backend::Http(c) => c.change_parent(id, parent_id),
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::change_parent(
                &l.store,
                id,
                ChangeParentRequest {
                    parent_quest_id: parent_id,
                },
            ))),
        }
    }

    fn add_prerequisite(&self, id: i64, prereq_id: i64) -> Result<()> {
        match self {
            Backend::Http(c) => c.add_prerequisite(id, prereq_id),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::add_prerequisite(
                    &l.store,
                    id,
                    AddPrerequisiteRequest {
                        prerequisite_id: prereq_id,
                    },
                )))
            }
        }
    }

    fn remove_prerequisite(&self, id: i64, prereq_id: i64) -> Result<()> {
        match self {
            Backend::Http(c) => c.remove_prerequisite(id, prereq_id),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::remove_prerequisite(&l.store, id, prereq_id),
            )),
        }
    }

    /// DEV-076: 희망 / 필수 기한.
    fn set_due_dates(
        &self,
        id: i64,
        desired_due: Option<Option<String>>,
        required_due: Option<Option<String>>,
    ) -> Result<Quest> {
        match self {
            Backend::Http(c) => c.set_due_dates(id, desired_due, required_due),
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::set_due_dates(
                &l.store,
                id,
                desired_due,
                required_due,
            ))),
        }
    }

    // ── BUG-231: type / status 관리 — local + remote ──

    fn create_type(
        &self,
        prefix: String,
        color: String,
        description: Option<String>,
    ) -> Result<QuestType> {
        match self {
            Backend::Http(c) => c.post(
                "/api/admin/types",
                &serde_json::json!({
                    "prefix": prefix,
                    "color": color,
                    "description": description,
                }),
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::create_type(
                &l.store,
                prefix,
                color,
                description,
            ))),
        }
    }

    fn update_type(
        &self,
        prefix: String,
        new_prefix: Option<String>,
        color: Option<String>,
        description: Option<Option<String>>,
    ) -> Result<QuestType> {
        match self {
            Backend::Http(c) => {
                let mut body = serde_json::Map::new();
                if let Some(v) = new_prefix {
                    body.insert("new_prefix".into(), serde_json::Value::String(v));
                }
                if let Some(v) = color {
                    body.insert("color".into(), serde_json::Value::String(v));
                }
                // 생략=유지, null=설명 해제라 키 존재 여부를 보존한다.
                if let Some(v) = description {
                    body.insert("description".into(), serde_json::to_value(v)?);
                }
                c.patch(
                    &format!("/api/admin/types/{}", urlenc(&prefix)),
                    &serde_json::Value::Object(body),
                )
            }
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::update_type(
                &l.store,
                prefix,
                new_prefix,
                color,
                description,
            ))),
        }
    }

    fn delete_type(&self, prefix: String) -> Result<()> {
        match self {
            Backend::Http(c) => c.delete_no_body(&format!("/api/admin/types/{}", urlenc(&prefix))),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::delete_type(&l.store, prefix)))
            }
        }
    }

    fn create_status(
        &self,
        name_en: String,
        name_ko: String,
        color: String,
        sort_order: Option<i64>,
    ) -> Result<QuestStatus> {
        match self {
            Backend::Http(c) => c.post(
                "/api/admin/statuses",
                &serde_json::json!({
                    "name_en": name_en,
                    "name_ko": name_ko,
                    "color": color,
                    "sort_order": sort_order,
                }),
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::create_status(
                &l.store, name_en, name_ko, color, sort_order,
            ))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn update_status(
        &self,
        slug: String,
        new_slug: Option<String>,
        name_en: Option<String>,
        name_ko: Option<String>,
        color: Option<String>,
        sort_order: Option<i64>,
    ) -> Result<QuestStatus> {
        match self {
            Backend::Http(c) => c.patch(
                &format!("/api/admin/statuses/{}", urlenc(&slug)),
                &serde_json::json!({
                    "new_slug": new_slug,
                    "name_en": name_en,
                    "name_ko": name_ko,
                    "color": color,
                    "sort_order": sort_order,
                }),
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::update_status(
                &l.store, slug, new_slug, name_en, name_ko, color, sort_order,
                None, // DEV-093: CLI 는 본 패치에서 counts_as_done 미노출.
            ))),
        }
    }

    fn delete_status(&self, slug: String) -> Result<()> {
        match self {
            Backend::Http(c) => c.delete_no_body(&format!("/api/admin/statuses/{}", urlenc(&slug))),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::delete_status(&l.store, slug)))
            }
        }
    }

    // ── Campaign (DEV-011) ───────────────────────────────

    fn campaign_create(
        &self,
        body: openguild_core::models::CreateCampaignRequest,
    ) -> Result<openguild_core::models::CampaignRow> {
        match self {
            Backend::Http(c) => c.campaign_create(&body),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::campaigns::create_campaign(&l.store, body),
            )),
        }
    }

    fn campaign_list(
        &self,
        status: Option<String>,
        query: Option<&str>,
    ) -> Result<Vec<openguild_core::models::CampaignRow>> {
        match self {
            Backend::Http(c) => c.campaign_list(status.as_deref(), query),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::services::campaigns::list_matching(
                    &l.store.index_pool,
                    status.as_deref(),
                    query,
                ),
            )),
        }
    }

    fn campaign_show(&self, slug: &str) -> Result<openguild_core::models::CampaignDetail> {
        match self {
            Backend::Http(c) => c.campaign_show(slug),
            Backend::Local(l) => {
                let mut d = Self::map_err(
                    l.rt.block_on(openguild_core::ops::campaigns::fetch_detail(&l.store, slug)),
                )?;
                // BUG-295: 퀘스트와 같은 이유.
                d.attachments =
                    openguild_core::ops::attachments::list_campaign_attachments(&l.store, slug);
                Ok(d)
            }
        }
    }

    /// DEV-226: 캠페인 변경 이력 — quest history 와 대칭.
    fn campaign_history(
        &self,
        slug: &str,
    ) -> Result<Vec<openguild_core::models::CampaignHistoryEntry>> {
        match self {
            Backend::Http(c) => c.campaign_history(slug),
            Backend::Local(l) => Self::map_err(l.rt.block_on(async {
                let row =
                    openguild_core::services::campaigns::fetch_by_slug(&l.store.index_pool, slug)
                        .await?;
                openguild_core::services::campaigns::list_history(&l.store.index_pool, row.id).await
            })),
        }
    }

    /// DEV-280: 임의 필드 수정 — Http 는 기존 `campaign_update` 를 그대로,
    /// Local 은 slug→id 해석 후 core ops 호출(campaign_set_status 와 같은 흐름).
    fn campaign_update(
        &self,
        slug: &str,
        req: openguild_core::models::UpdateCampaignRequest,
    ) -> Result<openguild_core::models::CampaignRow> {
        match self {
            Backend::Http(c) => c.campaign_update(slug, &req),
            Backend::Local(l) => Self::map_err(l.rt.block_on(async {
                let row =
                    openguild_core::services::campaigns::fetch_by_slug(&l.store.index_pool, slug)
                        .await?;
                openguild_core::ops::campaigns::update_campaign(&l.store, row.id, req).await
            })),
        }
    }

    fn campaign_set_status(
        &self,
        slug: &str,
        new_status: &str,
    ) -> Result<openguild_core::models::CampaignRow> {
        match self {
            Backend::Http(c) => c.campaign_update(
                slug,
                &openguild_core::models::UpdateCampaignRequest {
                    status: Some(new_status.to_string()),
                    ..Default::default()
                },
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(async {
                let row =
                    openguild_core::services::campaigns::fetch_by_slug(&l.store.index_pool, slug)
                        .await?;
                openguild_core::ops::campaigns::update_campaign(
                    &l.store,
                    row.id,
                    openguild_core::models::UpdateCampaignRequest {
                        status: Some(new_status.to_string()),
                        ..Default::default()
                    },
                )
                .await
            })),
        }
    }

    fn campaign_link(&self, campaign_slug: &str, quest_slug: &str) -> Result<()> {
        match self {
            Backend::Http(c) => c.campaign_link(campaign_slug, quest_slug),
            Backend::Local(l) => Self::map_err(l.rt.block_on(async {
                let row = openguild_core::services::campaigns::fetch_by_slug(
                    &l.store.index_pool,
                    campaign_slug,
                )
                .await?;
                openguild_core::ops::campaigns::link_quest_by_slug(&l.store, row.id, quest_slug)
                    .await
            })),
        }
    }

    fn campaign_unlink(&self, campaign_slug: &str, quest_slug: &str) -> Result<()> {
        match self {
            Backend::Http(c) => c.campaign_unlink(campaign_slug, quest_slug),
            Backend::Local(l) => Self::map_err(l.rt.block_on(async {
                let row = openguild_core::services::campaigns::fetch_by_slug(
                    &l.store.index_pool,
                    campaign_slug,
                )
                .await?;
                openguild_core::ops::campaigns::unlink_quest_by_slug(&l.store, row.id, quest_slug)
                    .await
            })),
        }
    }

    fn campaign_delete(&self, slug: &str) -> Result<()> {
        match self {
            Backend::Http(c) => c.campaign_delete(slug),
            Backend::Local(l) => Self::map_err(l.rt.block_on(async {
                let row =
                    openguild_core::services::campaigns::fetch_by_slug(&l.store.index_pool, slug)
                        .await?;
                openguild_core::ops::campaigns::delete_campaign(&l.store, row.id).await
            })),
        }
    }

    fn campaign_checklist_add(
        &self,
        campaign_slug: &str,
        text: &str,
    ) -> Result<openguild_core::models::CampaignChecklistItem> {
        match self {
            Backend::Http(c) => c.campaign_checklist_add(campaign_slug, text),
            Backend::Local(l) => Self::map_err(l.rt.block_on(async {
                let row = openguild_core::services::campaigns::fetch_by_slug(
                    &l.store.index_pool,
                    campaign_slug,
                )
                .await?;
                openguild_core::ops::campaigns::add_checklist_line(&l.store, row.id, text).await
            })),
        }
    }

    fn campaign_checklist_set(
        &self,
        campaign_slug: &str,
        index: usize,
        checked: bool,
    ) -> Result<()> {
        match self {
            Backend::Http(c) => c.campaign_checklist_set(campaign_slug, index, checked),
            Backend::Local(l) => Self::map_err(l.rt.block_on(async {
                let row = openguild_core::services::campaigns::fetch_by_slug(
                    &l.store.index_pool,
                    campaign_slug,
                )
                .await?;
                openguild_core::ops::campaigns::set_checklist_checked_by_index(
                    &l.store, row.id, index, checked,
                )
                .await
            })),
        }
    }

    fn campaign_checklist_rm(&self, campaign_slug: &str, index: usize) -> Result<()> {
        match self {
            Backend::Http(c) => c.campaign_checklist_rm(campaign_slug, index),
            Backend::Local(l) => Self::map_err(l.rt.block_on(async {
                let row = openguild_core::services::campaigns::fetch_by_slug(
                    &l.store.index_pool,
                    campaign_slug,
                )
                .await?;
                openguild_core::ops::campaigns::remove_checklist_by_index(&l.store, row.id, index)
                    .await
            })),
        }
    }

    // ── 태그 정의 (top-level tag 그룹) ──────────────────

    fn tag_defs(&self) -> Result<Vec<openguild_core::models::QuestTagDef>> {
        match self {
            Backend::Http(c) => c.tag_defs(),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(meta_svc::list_quest_tag_defs(&l.store.index_pool)))
            }
        }
    }

    fn tag_def_upsert(
        &self,
        slug: &str,
        color: &str,
        description: &str,
    ) -> Result<openguild_core::models::QuestTagDef> {
        match self {
            Backend::Http(c) => c.tag_def_upsert(slug, color, description),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::meta::upsert_tag_def(
                    &l.store,
                    slug.to_string(),
                    color.to_string(),
                    description.to_string(),
                )))
            }
        }
    }

    fn tag_def_delete(&self, slug: &str) -> Result<()> {
        match self {
            Backend::Http(c) => c.tag_def_delete(slug),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::meta::delete_tag_def(&l.store, slug.to_string()),
            )),
        }
    }

    /// 실사용 중 태그(quest/도서관 frontmatter 캐시) distinct.
    fn tags_in_use(&self) -> Result<Vec<String>> {
        match self {
            Backend::Http(c) => c.get("/api/tags/used"),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(meta_svc::list_tags_in_use(&l.store.index_pool)))
            }
        }
    }

    // ── 백업 / 복원 ──────────────────────────────────────

    // ── BUG-166: rules 도 local + remote(HTTP /api/rules) 둘 다 지원 ──
    //
    // 응답 DTO 는 server `routes/rules.rs` 와 1:1 로 맞춘다.

    /// `GET /api/rules` → `{ entries: [...] }`.
    fn rules_list(&self) -> Result<Vec<openguild_core::repo::rules::RuleEntry>> {
        match self {
            Backend::Http(c) => {
                let resp: RulesListDto = c.get("/api/rules")?;
                Ok(resp.entries)
            }
            Backend::Local(l) => Self::map_err(Ok::<_, openguild_core::error::AppError>(
                openguild_core::ops::rules::list_rules(&l.store)?,
            )),
        }
    }

    /// `GET /api/rules/{slug}` → `{ slug, content: null 가능, ... }`.
    /// 파일 부재는 `content: null` 로 오므로 Option 그대로 전달한다.
    fn rules_get(&self, slug: &str) -> Result<Option<String>> {
        match self {
            Backend::Http(c) => {
                let resp: RuleDto = c.get(&format!("/api/rules/{}", urlenc(slug)))?;
                Ok(resp.content)
            }
            Backend::Local(l) => Self::map_err(Ok::<_, openguild_core::error::AppError>(
                openguild_core::ops::rules::get_rule(&l.store, slug)?,
            )),
        }
    }

    /// DEV-435: [`Self::rules_get`] + 파일 번호 — `rule show --json` 이 `rule set --base-version` 에 넘길 값을 준다.
    fn rules_get_versioned(&self, slug: &str) -> Result<Option<(String, u64)>> {
        match self {
            Backend::Http(c) => {
                let resp: RuleDto = c.get(&format!("/api/rules/{}", urlenc(slug)))?;
                Ok(resp.content.map(|s| (s, resp.version)))
            }
            Backend::Local(l) => {
                let Some(content) =
                    Self::map_err(openguild_core::ops::rules::get_rule(&l.store, slug))?
                else {
                    return Ok(None);
                };
                let v = Self::map_err(openguild_core::ops::rules::rule_version(&l.store, slug))?;
                Ok(Some((content, v)))
            }
        }
    }

    fn rules_set(&self, slug: &str, content: String, base_version: Option<u64>) -> Result<()> {
        match self {
            Backend::Http(c) => {
                let _: RuleDto = c.put(
                    &format!("/api/rules/{}", urlenc(slug)),
                    &serde_json::json!({ "content": content, "base_version": base_version }),
                )?;
                Ok(())
            }
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::rules::set_rule_with(
                    &l.store,
                    slug,
                    content,
                    openguild_core::ops::EditBase {
                        text: None,
                        version: base_version,
                    },
                )))
            }
        }
    }

    fn rules_create(&self, slug: &str, content: String) -> Result<()> {
        match self {
            Backend::Http(c) => {
                let _: RuleDto = c.post(
                    "/api/rules",
                    &serde_json::json!({ "slug": slug, "content": content }),
                )?;
                Ok(())
            }
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::rules::create_rule(&l.store, slug, content),
            )),
        }
    }

    fn rules_delete(&self, slug: &str) -> Result<()> {
        match self {
            Backend::Http(c) => c.delete_no_body(&format!("/api/rules/{}", urlenc(slug))),
            Backend::Local(l) => Self::map_err(
                l.rt.block_on(openguild_core::ops::rules::delete_rule(&l.store, slug)),
            ),
        }
    }

    fn rules_rename(&self, old_slug: &str, new_slug: &str) -> Result<()> {
        match self {
            Backend::Http(c) => {
                let _: RuleDto = c.patch(
                    &format!("/api/rules/{}", urlenc(old_slug)),
                    &serde_json::json!({ "new_slug": new_slug }),
                )?;
                Ok(())
            }
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::rules::rename_rule(&l.store, old_slug, new_slug),
            )),
        }
    }

    /// DEV-290: 규칙 변경 이력(최신→과거). local + remote(HTTP) 둘 다 —
    /// 서버에 `/api/rules/{slug}/history` 라우트가 있으므로(다른 rules CLI 가
    /// 원격 미지원인 건 별개 버그). Local 은 사이드카 직독이라 sync.
    fn rule_history(&self, slug: &str) -> Result<Vec<openguild_core::repo::history::HistoryEntry>> {
        match self {
            Backend::Http(c) => c.get(&format!("/api/rules/{}/history", urlenc(slug))),
            Backend::Local(l) => Self::map_err(openguild_core::ops::rules::history(&l.store, slug)),
        }
    }

    // ── DEV-216: 도서관 — local + remote(HTTP /api/library) 둘 다 지원 ──

    /// BUG-281: `folder` 는 서버/SQL 이 거른다. 예전엔 전부 받아 CLI 에서
    /// `retain` 했는데, 원격 모드에서 그건 도서관 전체를 받아서 버리는 짓이다.
    fn library_list(
        &self,
        folder: Option<&str>,
        tags: &[String],
        query: Option<&str>,
    ) -> Result<Vec<BookDto>> {
        match self {
            // REQ-027 후속: 원격은 폴더까지만 서버가 거르고, 태그는 받아서 여기서 거른다 —
            // 서버 API 를 늘리지 않고도 CLI 동작이 로컬과 같아진다.
            // DEV-451: 쿼리는 서버가 거른다(해석이 코어에 있다).
            Backend::Http(c) => {
                let mut params = Vec::new();
                // 빈 문자열도 뜻이 있다("최상위만") — 그대로 실어 보낸다.
                if let Some(f) = folder {
                    params.push(format!("folder={}", urlenc(f)));
                }
                if let Some(q) = query {
                    params.push(format!("q={}", urlenc(q)));
                }
                let rows: Vec<BookDto> = if params.is_empty() {
                    c.get("/api/library")?
                } else {
                    c.get(&format!("/api/library?{}", params.join("&")))?
                };
                Ok(filter_by_tags(rows, tags))
            }
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::library::list_books_query(&l.store, folder, tags, query),
            ))
            .map(|rows| rows.into_iter().map(BookDto::from).collect()),
        }
    }

    fn library_get(&self, id: &str) -> Result<BookDto> {
        match self {
            Backend::Http(c) => c.get(&format!("/api/library/{id}")),
            Backend::Local(l) => {
                let row = Self::map_err(
                    l.rt.block_on(openguild_core::ops::library::get_book(&l.store, id)),
                )?;
                let mut dto = row.map(BookDto::from).ok_or_else(|| {
                    anyhow!(tf!(
                        "도서관 문서 '{id}' 없음",
                        "library doc '{id}' not found"
                    ))
                })?;
                // BUG-295: 퀘스트와 같은 이유.
                dto.attachments =
                    openguild_core::ops::attachments::list_book_attachments(&l.store, id);
                dto.version = openguild_core::repo::version::read(
                    &l.store.paths.book_path(id),
                    openguild_core::repo::version::Place::Frontmatter,
                );
                Ok(dto)
            }
        }
    }

    /// DEV-290: BOOK 변경 이력(최신→과거). local + remote(HTTP) 둘 다.
    fn library_history(
        &self,
        id: &str,
    ) -> Result<Vec<openguild_core::repo::history::HistoryEntry>> {
        match self {
            Backend::Http(c) => c.get(&format!("/api/library/{id}/history")),
            Backend::Local(l) => Self::map_err(openguild_core::ops::library::history(&l.store, id)),
        }
    }

    fn library_new(&self, title: &str, body: &str, path: &str) -> Result<BookDto> {
        match self {
            Backend::Http(c) => c.post(
                "/api/library",
                &serde_json::json!({ "title": title, "body": body, "path": path }),
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::library::create_book(&l.store, title, body, path),
            ))
            .map(BookDto::from),
        }
    }

    fn library_update(
        &self,
        id: &str,
        title: Option<&str>,
        body: Option<&str>,
        path: Option<&str>,
        base_version: Option<u64>,
    ) -> Result<BookDto> {
        match self {
            Backend::Http(c) => c.patch(
                &format!("/api/library/{id}"),
                &serde_json::json!({ "title": title, "body": body, "path": path, "base_version": base_version }),
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::library::update_book_with(
                &l.store,
                id,
                title,
                body,
                path,
                openguild_core::ops::EditBase { text: None, version: base_version },
            )))
            .map(BookDto::from),
        }
    }

    fn library_delete(&self, id: &str) -> Result<()> {
        match self {
            Backend::Http(c) => c.delete_no_body(&format!("/api/library/{id}")),
            Backend::Local(l) => Self::map_err(
                l.rt.block_on(openguild_core::ops::library::delete_book(&l.store, id)),
            ),
        }
    }

    // ── DEV-239: 도서관 폴더 — local + remote 둘 다 지원 ──

    fn library_folder_list(&self) -> Result<Vec<FolderDto>> {
        match self {
            Backend::Http(c) => c.get("/api/library/folders"),
            Backend::Local(l) => {
                Self::map_err(l.rt.block_on(openguild_core::ops::library::list_folders(&l.store)))
                    .map(|rows| rows.into_iter().map(FolderDto::from).collect())
            }
        }
    }

    fn library_folder_new(&self, path: &str) -> Result<FolderDto> {
        match self {
            Backend::Http(c) => {
                c.post("/api/library/folders", &serde_json::json!({ "path": path }))
            }
            Backend::Local(l) => Self::map_err(
                l.rt.block_on(openguild_core::ops::library::create_folder(&l.store, path)),
            )
            .map(FolderDto::from),
        }
    }

    /// DEV-397: 폴더 옮기기·이름 바꾸기. 바뀐 뒤의 폴더 목록을 돌려준다.
    fn library_folder_move(&self, from: &str, to: &str) -> Result<Vec<FolderDto>> {
        match self {
            Backend::Http(c) => c.patch(
                "/api/library/folders",
                &serde_json::json!({ "from": from, "to": to }),
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::library::move_folder(&l.store, from, to),
            ))
            .map(|rows| rows.into_iter().map(FolderDto::from).collect()),
        }
    }

    /// BUG-300: 돌려주는 값은 **실제로 지웠나**. 이미 없던 폴더는 오류가 아니다(원한 상태가
    /// 이미 참이다) — 다만 "지웠다" 고 말하면 거짓말이라 구분해서 알린다. 원격은 서버가
    /// 204 로만 답하므로 알 수 없어 `true` 로 둔다.
    fn library_folder_delete(&self, path: &str) -> Result<bool> {
        match self {
            Backend::Http(c) => {
                c.delete_no_body_query("/api/library/folders", &[("path", path)])?;
                Ok(true)
            }
            Backend::Local(l) => Self::map_err(
                l.rt.block_on(openguild_core::ops::library::delete_folder(&l.store, path)),
            ),
        }
    }

    // ── DEV-167: 작업 기록 — local + remote(HTTP /api/worklog) 둘 다 지원 ──

    fn worklog_activities(
        &self,
        from: &str,
        to: &str,
    ) -> Result<openguild_core::ops::worklog::WorklogReport> {
        match self {
            Backend::Http(c) => c.get(&format!("/api/worklog?from={from}&to={to}")),
            Backend::Local(l) => Self::map_err(
                l.rt.block_on(openguild_core::ops::worklog::activities(&l.store, from, to)),
            ),
        }
    }

    fn notices_get(&self) -> Result<openguild_core::notices::Inbox> {
        match self {
            Backend::Http(c) => c.get("/api/notices"),
            Backend::Local(l) => openguild_core::notices::inbox(&l.store.paths),
        }
    }

    fn notices_dismiss(&self, at: &str, text: &str) -> Result<()> {
        match self {
            Backend::Http(c) => {
                let _: serde_json::Value = c.post(
                    "/api/notices/dismiss",
                    &serde_json::json!({ "at": at, "text": text }),
                )?;
                Ok(())
            }
            Backend::Local(l) => {
                openguild_core::notices::dismiss(&l.store.paths, at, text).map(|_| ())
            }
        }
    }

    fn notices_clear(&self) -> Result<usize> {
        match self {
            Backend::Http(c) => {
                let v: serde_json::Value = c.post("/api/notices/clear", &serde_json::json!({}))?;
                Ok(v["removed"].as_u64().unwrap_or(0) as usize)
            }
            Backend::Local(l) => openguild_core::notices::clear(&l.store.paths),
        }
    }

    fn notices_seen(&self, at: &str) -> Result<()> {
        match self {
            Backend::Http(c) => {
                let _: serde_json::Value =
                    c.post("/api/notices/seen", &serde_json::json!({ "at": at }))?;
                Ok(())
            }
            Backend::Local(l) => openguild_core::notices::mark_seen(&l.store.paths, at),
        }
    }

    fn worklog_note_get(&self, date: &str) -> Result<Option<String>> {
        match self {
            Backend::Http(c) => {
                #[derive(Deserialize)]
                struct NoteDto {
                    content: Option<String>,
                }
                let n: NoteDto = c.get(&format!("/api/worklog/note/{date}"))?;
                Ok(n.content)
            }
            Backend::Local(l) => Self::map_err(Ok::<_, openguild_core::error::AppError>(
                openguild_core::ops::worklog::get_note(&l.store, date)?,
            )),
        }
    }

    fn worklog_note_set(&self, date: &str, content: String) -> Result<()> {
        match self {
            Backend::Http(c) => {
                let _: serde_json::Value = c.put(
                    &format!("/api/worklog/note/{date}"),
                    &serde_json::json!({ "content": content }),
                )?;
                Ok(())
            }
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::worklog::set_note(&l.store, date, content),
            )),
        }
    }

    // ── DEV-060 / BUG-231: 템플릿 — local + remote ──

    fn templates_list(&self) -> Result<Vec<openguild_core::repo::TemplateFile>> {
        match self {
            Backend::Http(c) => c.get("/api/templates"),
            Backend::Local(l) => openguild_core::repo::list_templates(&l.store.paths),
        }
    }

    fn template_load(&self, name: &str) -> Result<openguild_core::repo::TemplateFile> {
        match self {
            Backend::Http(c) => c.get(&format!("/api/templates/{}", urlenc(name))),
            Backend::Local(l) => {
                let path = l.store.paths.template_path(name);
                if !path.exists() {
                    let available: Vec<String> =
                        openguild_core::repo::list_templates(&l.store.paths)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|t| t.name)
                            .collect();
                    return Err(anyhow!(
                        "템플릿 '{name}' 없음 ({}). 사용 가능: {}",
                        path.display(),
                        if available.is_empty() {
                            "(없음 — .guild/templates/ 에 {name}.md 작성)".to_string()
                        } else {
                            available.join(", ")
                        }
                    ));
                }
                openguild_core::repo::TemplateFile::read(&path)
            }
        }
    }

    /// DEV-158: 템플릿 저장. 반환: 쓰여진 경로.
    fn template_save(
        &self,
        tpl: &openguild_core::repo::TemplateFile,
        force: bool,
    ) -> Result<std::path::PathBuf> {
        match self {
            Backend::Http(c) => {
                let response: SaveTemplateDto =
                    c.post(&format!("/api/templates?force={force}"), tpl)?;
                Ok(response.path.into())
            }
            Backend::Local(l) => openguild_core::repo::save_template(&l.store.paths, tpl, force),
        }
    }

    // ── BUG-231: 첨부 (quest / campaign 공용) — local + remote ──

    fn attachments_list(
        &self,
        scope: CommentScope,
        slug: &str,
    ) -> Result<Vec<openguild_core::models::quest::QuestAttachment>> {
        match self {
            Backend::Http(c) => Ok(match scope {
                CommentScope::Quest => {
                    c.get::<QuestDetail>(&format!("/api/quests/by/{}", urlenc(slug)))?
                        .attachments
                }
                CommentScope::Campaign => {
                    c.get::<openguild_core::models::CampaignDetail>(&format!(
                        "/api/campaigns/{}",
                        urlenc(slug)
                    ))?
                    .attachments
                }
            }),
            Backend::Local(l) => Ok(match scope {
                CommentScope::Quest => {
                    openguild_core::ops::attachments::list_quest_attachments(&l.store, slug)
                }
                CommentScope::Campaign => {
                    openguild_core::ops::attachments::list_campaign_attachments(&l.store, slug)
                }
            }),
        }
    }

    fn attachments_add(
        &self,
        scope: CommentScope,
        slug: &str,
        file: &std::path::Path,
        name: Option<String>,
    ) -> Result<Vec<openguild_core::models::quest::QuestAttachment>> {
        let ext = file.extension().and_then(|s| s.to_str()).unwrap_or("bin");
        let display = name.unwrap_or_else(|| {
            file.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("attachment")
                .to_string()
        });
        match self {
            Backend::Http(c) => {
                let rel = c.upload_attachment_stream(file, ext, &display)?;
                let endpoint = match scope {
                    CommentScope::Quest => format!("/api/quests/by/{}/attachments", urlenc(slug)),
                    CommentScope::Campaign => {
                        format!("/api/campaigns/{}/attachments", urlenc(slug))
                    }
                };
                c.post(
                    &endpoint,
                    &serde_json::json!({ "path": rel, "name": display }),
                )
            }
            Backend::Local(l) => {
                let bytes = std::fs::read(file)
                    .with_context(|| format!("파일 읽기 실패: {}", file.display()))?;
                l.rt.block_on(async {
                    let rel = openguild_core::ops::attachments::save_attachment(
                        &l.store,
                        &bytes,
                        ext,
                        // DEV-324: 저장 파일명에 원본 이름을 남긴다.
                        Some(display.as_str()),
                    )
                    .await?;
                    match scope {
                        CommentScope::Quest => {
                            openguild_core::ops::attachments::add_quest_attachment(
                                &l.store, slug, &rel, &display,
                            )
                            .await
                        }
                        CommentScope::Campaign => {
                            openguild_core::ops::attachments::add_campaign_attachment(
                                &l.store, slug, &rel, &display,
                            )
                            .await
                        }
                    }
                })
                .map_err(|e| anyhow!(e))
            }
        }
    }

    fn attachments_remove(
        &self,
        scope: CommentScope,
        slug: &str,
        path: &str,
    ) -> Result<Vec<openguild_core::models::quest::QuestAttachment>> {
        match self {
            Backend::Http(c) => {
                let endpoint = match scope {
                    CommentScope::Quest => format!("/api/quests/by/{}/attachments", urlenc(slug)),
                    CommentScope::Campaign => {
                        format!("/api/campaigns/{}/attachments", urlenc(slug))
                    }
                };
                c.delete_query(&endpoint, &[("path", path)])
            }
            Backend::Local(l) => {
                l.rt.block_on(async {
                    match scope {
                        CommentScope::Quest => {
                            openguild_core::ops::attachments::remove_quest_attachment(
                                &l.store, slug, path,
                            )
                            .await
                        }
                        CommentScope::Campaign => {
                            openguild_core::ops::attachments::remove_campaign_attachment(
                                &l.store, slug, path,
                            )
                            .await
                        }
                    }
                })
                .map_err(|e| anyhow!(e))
            }
        }
    }

    // ── BUG-231: 도서관 문서 첨부 — local + remote ──

    fn book_attachments_list(
        &self,
        book_id: &str,
    ) -> Result<Vec<openguild_core::models::quest::QuestAttachment>> {
        match self {
            Backend::Http(c) => Ok(c
                .get::<BookDto>(&format!("/api/library/{}", urlenc(book_id)))?
                .attachments),
            Backend::Local(l) => Ok(openguild_core::ops::attachments::list_book_attachments(
                &l.store, book_id,
            )),
        }
    }

    fn book_attachments_add(
        &self,
        book_id: &str,
        file: &std::path::Path,
        name: Option<String>,
    ) -> Result<Vec<openguild_core::models::quest::QuestAttachment>> {
        let ext = file.extension().and_then(|s| s.to_str()).unwrap_or("bin");
        let display = name.unwrap_or_else(|| {
            file.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("attachment")
                .to_string()
        });
        match self {
            Backend::Http(c) => {
                let rel = c.upload_attachment_stream(file, ext, &display)?;
                c.post(
                    &format!("/api/library/{}/attachments", urlenc(book_id)),
                    &serde_json::json!({ "path": rel, "name": display }),
                )
            }
            Backend::Local(l) => {
                let bytes = std::fs::read(file)
                    .with_context(|| format!("파일 읽기 실패: {}", file.display()))?;
                l.rt.block_on(async {
                    let rel = openguild_core::ops::attachments::save_attachment(
                        &l.store,
                        &bytes,
                        ext,
                        // DEV-324: 저장 파일명에 원본 이름을 남긴다.
                        Some(display.as_str()),
                    )
                    .await?;
                    openguild_core::ops::attachments::add_book_attachment(
                        &l.store, book_id, &rel, &display,
                    )
                    .await
                })
                .map_err(|e| anyhow!(e))
            }
        }
    }

    fn book_attachments_remove(
        &self,
        book_id: &str,
        path: &str,
    ) -> Result<Vec<openguild_core::models::quest::QuestAttachment>> {
        match self {
            Backend::Http(c) => c.delete_query(
                &format!("/api/library/{}/attachments", urlenc(book_id)),
                &[("path", path)],
            ),
            Backend::Local(l) => {
                l.rt.block_on(async {
                    openguild_core::ops::attachments::remove_book_attachment(
                        &l.store, book_id, path,
                    )
                    .await
                })
                .map_err(|e| anyhow!(e))
            }
        }
    }

    // ── DEV-100: scope dispatch — quest / campaign 공용 ──

    fn comments_list_scoped(
        &self,
        scope: CommentScope,
        slug: &str,
    ) -> Result<Vec<openguild_core::repo::comments::CommentEntry>> {
        match self {
            Backend::Http(c) => Ok(c
                .get::<CommentsListDto>(&comments_api_base(scope, slug))?
                .entries),
            Backend::Local(l) => {
                Self::map_err(Ok::<_, openguild_core::error::AppError>(match scope {
                    CommentScope::Quest => {
                        openguild_core::ops::comments::list_comment_entries(&l.store, slug)?
                    }
                    CommentScope::Campaign => {
                        openguild_core::ops::campaign_comments::list_entries(&l.store, slug)?
                    }
                }))
            }
        }
    }

    /// DEV-366: `discussion` 은 quest 전용 — 생성과 동시에 토론으로 만든다.
    /// campaign 은 토론 개념이 없어 호출측(`CommentCmd::Add`)에서 미리 막는다.
    fn comments_add_scoped(
        &self,
        scope: CommentScope,
        slug: &str,
        author: String,
        body: String,
        parent_id: Option<u64>,
        discussion: bool,
    ) -> Result<openguild_core::repo::comments::CommentEntry> {
        match self {
            Backend::Http(c) => c.post(
                &comments_api_base(scope, slug),
                &serde_json::json!({
                    "author": author,
                    "body": body,
                    "parent_id": parent_id,
                    "discussion": discussion,
                }),
            ),
            Backend::Local(l) => match scope {
                CommentScope::Quest => Self::map_err(l.rt.block_on(
                    openguild_core::ops::comments::add_comment_entry(
                        &l.store, slug, author, body, parent_id, discussion,
                    ),
                )),
                CommentScope::Campaign => Self::map_err(l.rt.block_on(
                    openguild_core::ops::campaign_comments::add_entry(
                        &l.store, slug, author, body, parent_id,
                    ),
                )),
            },
        }
    }

    // DEV-185/BUG-231: 토론/해결 토글 — discussion은 quest 전용, 원격 지원.
    fn comments_toggle_discussion(
        &self,
        slug: &str,
        id: u64,
    ) -> Result<openguild_core::repo::comments::CommentEntry> {
        match self {
            Backend::Http(c) => c.post(
                &format!("/api/quests/by/{}/comments/{id}/discussion", urlenc(slug)),
                &serde_json::json!({}),
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::comments::toggle_comment_discussion(&l.store, slug, id),
            )),
        }
    }

    fn comments_toggle_resolved(
        &self,
        slug: &str,
        id: u64,
    ) -> Result<openguild_core::repo::comments::CommentEntry> {
        match self {
            Backend::Http(c) => c.post(
                &format!("/api/quests/by/{}/comments/{id}/resolved", urlenc(slug)),
                &serde_json::json!({}),
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::comments::toggle_comment_resolved(&l.store, slug, id),
            )),
        }
    }

    /// DEV-234/BUG-231: 상단 고정(pin) 토글 — quest/campaign, local/remote 공용.
    fn comments_toggle_pinned_scoped(
        &self,
        scope: CommentScope,
        slug: &str,
        id: u64,
    ) -> Result<openguild_core::repo::comments::CommentEntry> {
        match self {
            Backend::Http(c) => c.post(
                &format!("{}/{id}/pinned", comments_api_base(scope, slug)),
                &serde_json::json!({}),
            ),
            Backend::Local(l) => match scope {
                CommentScope::Quest => Self::map_err(l.rt.block_on(
                    openguild_core::ops::comments::toggle_comment_pinned(&l.store, slug, id),
                )),
                CommentScope::Campaign => Self::map_err(l.rt.block_on(
                    openguild_core::ops::campaign_comments::toggle_pinned(&l.store, slug, id),
                )),
            },
        }
    }

    /// DEV-498: 기본 접힘 — `None` 인 칸은 그대로.
    fn comments_fold_scoped(
        &self,
        scope: CommentScope,
        slug: &str,
        id: u64,
        folded: Option<bool>,
        replies_folded: Option<bool>,
    ) -> Result<openguild_core::repo::comments::CommentEntry> {
        match self {
            Backend::Http(c) => c.post(
                &format!("{}/{id}/fold", comments_api_base(scope, slug)),
                &serde_json::json!({ "folded": folded, "replies_folded": replies_folded }),
            ),
            Backend::Local(l) => match scope {
                CommentScope::Quest => Self::map_err(l.rt.block_on(
                    openguild_core::ops::comments::set_comment_fold(
                        &l.store,
                        slug,
                        id,
                        folded,
                        replies_folded,
                    ),
                )),
                CommentScope::Campaign => Self::map_err(l.rt.block_on(
                    openguild_core::ops::campaign_comments::set_fold(
                        &l.store,
                        slug,
                        id,
                        folded,
                        replies_folded,
                    ),
                )),
            },
        }
    }

    fn comments_edit_scoped(
        &self,
        scope: CommentScope,
        slug: &str,
        id: u64,
        body: String,
    ) -> Result<openguild_core::repo::comments::CommentEntry> {
        match self {
            Backend::Http(c) => c.patch(
                &format!("{}/{id}", comments_api_base(scope, slug)),
                &serde_json::json!({ "body": body }),
            ),
            Backend::Local(l) => match scope {
                CommentScope::Quest => Self::map_err(l.rt.block_on(
                    openguild_core::ops::comments::update_comment_entry(&l.store, slug, id, body),
                )),
                CommentScope::Campaign => Self::map_err(l.rt.block_on(
                    openguild_core::ops::campaign_comments::update_entry(&l.store, slug, id, body),
                )),
            },
        }
    }

    /// DEV-199: 이모지 반응 토글 — GUI invoke / HTTP 와 동일한 core 함수 재사용.
    /// BUG-231: 다른 댓글 mutation과 함께 원격 HTTP도 지원.
    fn comments_react_scoped(
        &self,
        scope: CommentScope,
        slug: &str,
        id: u64,
        emoji: &str,
        author: &str,
    ) -> Result<openguild_core::repo::comments::CommentEntry> {
        match self {
            Backend::Http(c) => c.post(
                &format!("{}/{id}/reactions", comments_api_base(scope, slug)),
                &serde_json::json!({ "emoji": emoji, "author": author }),
            ),
            Backend::Local(l) => match scope {
                CommentScope::Quest => Self::map_err(l.rt.block_on(
                    openguild_core::ops::comments::toggle_comment_reaction(
                        &l.store, slug, id, emoji, author,
                    ),
                )),
                CommentScope::Campaign => Self::map_err(l.rt.block_on(
                    openguild_core::ops::campaign_comments::toggle_reaction(
                        &l.store, slug, id, emoji, author,
                    ),
                )),
            },
        }
    }

    fn comments_delete_scoped(&self, scope: CommentScope, slug: &str, id: u64) -> Result<()> {
        match self {
            Backend::Http(c) => {
                c.delete_no_body(&format!("{}/{id}", comments_api_base(scope, slug)))
            }
            Backend::Local(l) => match scope {
                CommentScope::Quest => Self::map_err(l.rt.block_on(
                    openguild_core::ops::comments::delete_comment_entry(&l.store, slug, id),
                )),
                CommentScope::Campaign => Self::map_err(l.rt.block_on(
                    openguild_core::ops::campaign_comments::delete_entry(&l.store, slug, id),
                )),
            },
        }
    }

    /// DEV-497: 답글까지 — 지운 id 를 지운 순서대로.
    fn comments_delete_thread_scoped(
        &self,
        scope: CommentScope,
        slug: &str,
        id: u64,
    ) -> Result<Vec<u64>> {
        match self {
            Backend::Http(c) => {
                // 서버는 204 만 준다 — 지우기 전에 목록으로 순서를 계산해 둔다.
                let before = self.comments_list_scoped(scope, slug)?;
                let order = openguild_core::services::comments::thread_delete_order(&before, id);
                c.delete_no_body_query(
                    &format!("{}/{id}", comments_api_base(scope, slug)),
                    &[("replies", "true")],
                )?;
                Ok(order)
            }
            Backend::Local(l) => match scope {
                CommentScope::Quest => Self::map_err(l.rt.block_on(
                    openguild_core::ops::comments::delete_comment_thread(&l.store, slug, id),
                )),
                CommentScope::Campaign => Self::map_err(l.rt.block_on(
                    openguild_core::ops::campaign_comments::delete_thread(&l.store, slug, id),
                )),
            },
        }
    }

    fn memo_get_scoped(&self, scope: CommentScope, slug: &str) -> Result<Option<String>> {
        match self {
            Backend::Http(c) => Ok(c.get::<ContentDto>(&memo_api_path(scope, slug))?.content),
            Backend::Local(l) => {
                Self::map_err(Ok::<_, openguild_core::error::AppError>(match scope {
                    CommentScope::Quest => openguild_core::ops::comments::get_memo(&l.store, slug)?,
                    CommentScope::Campaign => {
                        openguild_core::ops::campaign_comments::get_memo(&l.store, slug)?
                    }
                }))
            }
        }
    }

    fn memo_set_scoped(&self, scope: CommentScope, slug: &str, content: String) -> Result<()> {
        match self {
            Backend::Http(c) => {
                let _: ContentDto = c.put(
                    &memo_api_path(scope, slug),
                    &serde_json::json!({ "content": content }),
                )?;
                Ok(())
            }
            Backend::Local(l) => match scope {
                CommentScope::Quest => Self::map_err(l.rt.block_on(
                    openguild_core::ops::comments::set_memo(&l.store, slug, content),
                )),
                CommentScope::Campaign => Self::map_err(l.rt.block_on(
                    openguild_core::ops::campaign_comments::set_memo(&l.store, slug, content),
                )),
            },
        }
    }
    /// DEV-449: 받은 이름을 형광펜 키로. 다른 명령처럼 찾아서 **앱이 적는 표기**(`DEV-001` · `BOOK-001`)로
    /// 바꾼다 — 받은 그대로(`dev-1`) 찾으면 칠한 것이 있어도 "없음" 이 된다. 없는 대상도 여기서 오류가
    /// 난다 — 오타를 "형광펜 없음" 으로 답하지 않는다.
    fn highlight_target(&self, scope: HighlightScope, id: &str) -> Result<String> {
        Ok(match scope {
            HighlightScope::Quest => format!("quest:{}", self.quest_by_slug(id)?.quest.quest_id),
            HighlightScope::Campaign => {
                format!(
                    "campaign:{}",
                    self.campaign_show(id)?.campaign.campaign_slug
                )
            }
            HighlightScope::Rule => {
                self.rules_get(id)?
                    .ok_or_else(|| anyhow!(tf!("규칙 '{id}' 없음", "rule '{id}' not found")))?;
                format!("rule:{id}")
            }
            HighlightScope::Library => format!("library:{}", self.library_get(id)?.book_id),
        })
    }

    /// DEV-449: 칠할 부분의 마크다운 원문 — 화면이 그리는 것과 같은 값(퀘스트 · 캠페인 본문, 메모, 댓글 본문,
    /// 규칙 · 도서관 본문). `target` 은 [`Self::highlight_target`] 가 바꾼 키다.
    fn highlight_source(&self, scope: HighlightScope, target: &str, part: &str) -> Result<String> {
        let id = target.split_once(':').map_or(target, |(_, id)| id);
        let comment = part.strip_prefix("comment:");
        match (scope, part, comment) {
            (HighlightScope::Quest, "body", _) => Ok(self
                .quest_by_slug(id)?
                .quest
                .description
                .unwrap_or_default()),
            (HighlightScope::Campaign, "body", _) => Ok(self
                .campaign_show(id)?
                .campaign
                .description
                .unwrap_or_default()),
            (HighlightScope::Rule, "body", _) => Ok(self.rules_get(id)?.unwrap_or_default()),
            (HighlightScope::Library, "body", _) => Ok(self.library_get(id)?.body),
            (HighlightScope::Quest | HighlightScope::Campaign, "memo", _) => {
                let s = if matches!(scope, HighlightScope::Quest) {
                    CommentScope::Quest
                } else {
                    CommentScope::Campaign
                };
                self.memo_get_scoped(s, id)?
                    .filter(|m| !m.trim().is_empty())
                    .ok_or_else(|| anyhow!(tf!("{id} 에 메모가 없습니다", "{id} has no memo")))
            }
            (HighlightScope::Quest | HighlightScope::Campaign, _, Some(n)) => {
                let s = if matches!(scope, HighlightScope::Quest) {
                    CommentScope::Quest
                } else {
                    CommentScope::Campaign
                };
                let n: u64 = n.parse().map_err(|_| {
                    anyhow!(tf!(
                        "댓글 번호가 아닙니다: {part}",
                        "not a comment number: {part}"
                    ))
                })?;
                self.comments_list_scoped(s, id)?
                    .into_iter()
                    .find(|e| e.id == n)
                    .map(|e| e.body)
                    .ok_or_else(|| {
                        anyhow!(tf!(
                            "{id} 에 댓글 #{n} 이 없습니다",
                            "{id} has no comment #{n}"
                        ))
                    })
            }
            _ => bail!(tf!(
                "이 대상에서는 칠할 수 없는 부분입니다: {part} (규칙 · 도서관은 body 만, 퀘스트 · 캠페인은 body · memo · comment:N)",
                "can't highlight this part here: {part} (rules/library: body only; quests/campaigns: body, memo, comment:N)"
            )),
        }
    }

    fn highlight_add(
        &self,
        target: &str,
        part: &str,
        q: openguild_core::highlight_text::Quote,
    ) -> Result<openguild_core::repo::highlights::Highlight> {
        match self {
            Backend::Http(c) => c.post(
                &format!("/api/highlights?target={}", urlenc(target)),
                &serde_json::json!({ "part": part, "exact": q.exact, "prefix": q.prefix, "suffix": q.suffix }),
            ),
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::highlights::add_highlight(
                &l.store,
                target,
                openguild_core::ops::highlights::NewHighlight {
                    part: part.to_string(),
                    exact: q.exact,
                    prefix: q.prefix,
                    suffix: q.suffix,
                },
            ))),
        }
    }

    /// BUG-412: 지우기와 칠하기를 한 번에 — 겹친 형광펜을 합칠 때.
    fn highlight_edit(
        &self,
        target: &str,
        part: &str,
        remove: Vec<String>,
        q: openguild_core::highlight_text::Quote,
    ) -> Result<openguild_core::repo::highlights::Highlight> {
        if remove.is_empty() {
            return self.highlight_add(target, part, q);
        }
        let mut added: Vec<openguild_core::repo::highlights::Highlight> = match self {
            Backend::Http(c) => c.post(
                &format!("/api/highlights/edit?target={}", urlenc(target)),
                &serde_json::json!({
                    "remove": remove,
                    "add": [{ "part": part, "exact": q.exact, "prefix": q.prefix, "suffix": q.suffix }],
                }),
            )?,
            Backend::Local(l) => Self::map_err(l.rt.block_on(openguild_core::ops::highlights::edit_highlights(
                &l.store,
                target,
                openguild_core::ops::highlights::EditHighlights {
                    remove,
                    add: vec![openguild_core::ops::highlights::NewHighlight {
                        part: part.to_string(),
                        exact: q.exact,
                        prefix: q.prefix,
                        suffix: q.suffix,
                    }],
                },
            )))?,
        };
        Ok(added.remove(0))
    }

    fn highlight_remove(&self, target: &str, hl_id: &str) -> Result<bool> {
        match self {
            Backend::Http(c) => {
                let v: serde_json::Value = c.delete_query(
                    &format!("/api/highlights/{}", urlenc(hl_id)),
                    &[("target", target)],
                )?;
                Ok(v.get("removed").and_then(|b| b.as_bool()).unwrap_or(false))
            }
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::highlights::remove_highlight(&l.store, target, hl_id),
            )),
        }
    }

    /// DEV-501: `kind` 은 quest · campaign · rule · book.
    fn backlinks(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Vec<openguild_core::ops::backlinks::Backlink>> {
        match self {
            Backend::Http(c) => c.get(&format!("/api/backlinks/{kind}/{}", urlenc(id))),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::backlinks::list_backlinks(&l.store.index_pool, kind, id),
            )),
        }
    }

    fn highlight_list(
        &self,
        target: &str,
    ) -> Result<Vec<openguild_core::repo::highlights::Highlight>> {
        match self {
            Backend::Http(c) => c.get(&format!("/api/highlights?target={}", urlenc(target))),
            Backend::Local(l) => Self::map_err(l.rt.block_on(
                openguild_core::ops::highlights::list_highlights(&l.store, target),
            )),
        }
    }

    // DEV-068: tag — frontmatter 에서 read, ops::set_quest_tags 로 write.
    fn tag_list(&self, slug: &str) -> Result<Vec<String>> {
        match self {
            Backend::Http(c) => Ok(c
                .get::<QuestDetail>(&format!("/api/quests/by/{}", urlenc(slug)))?
                .tags),
            Backend::Local(l) => {
                Self::map_err(openguild_core::ops::quests::list_quest_tags(&l.store, slug))
            }
        }
    }

    /// BUG-287: 붙이기·떼기 — 목록을 읽어 합친 뒤 전체를 보내면, 읽고 쓰는 사이 다른
    /// 프로세스가 붙인 태그가 지워진다(12개 동시 추가에 1개 생존). 서버/코어가 잠금
    /// 안에서 **지금** 목록에 적용한다.
    fn tag_edit(&self, slug: &str, edit: openguild_core::ops::TagEdit) -> Result<Vec<String>> {
        let id = self.id_of(slug)?;
        match self {
            Backend::Http(c) => {
                let q: Quest = c.post(&format!("/api/quests/{id}/tags"), &edit)?;
                Ok(q.tags)
            }
            Backend::Local(l) => {
                let q = Self::map_err(l.rt.block_on(
                    openguild_core::ops::quests::edit_quest_tags(&l.store, id, edit),
                ))?;
                Ok(q.tags)
            }
        }
    }

    fn tag_set(&self, slug: &str, tags: Vec<String>) -> Result<()> {
        match self {
            Backend::Http(c) => {
                let id = self.id_of(slug)?;
                let _: Quest = c.patch(
                    &format!("/api/quests/{id}/tags"),
                    &serde_json::json!({ "tags": tags }),
                )?;
                Ok(())
            }
            Backend::Local(l) => {
                let id = self.id_of(slug)?;
                Self::map_err(
                    l.rt.block_on(openguild_core::ops::set_quest_tags(&l.store, id, tags)),
                )?;
                Ok(())
            }
        }
    }

    /// DEV-333: 도서관 문서 태그 조회. 진리원은 frontmatter — 로컬은 코어 조회,
    /// 원격은 문서 GET 응답의 tags.
    fn library_tag_list(&self, id: &str) -> Result<Vec<String>> {
        match self {
            Backend::Http(_) => Ok(self.library_get(id)?.tags),
            Backend::Local(l) => {
                let row = Self::map_err(
                    l.rt.block_on(openguild_core::ops::library::get_book(&l.store, id)),
                )?
                .ok_or_else(|| anyhow!(tf!("문서 없음: {id}", "document not found: {id}")))?;
                Ok(row.tags)
            }
        }
    }

    /// BUG-287: 붙이기·떼기 — `tag_edit` 과 같은 이유.
    fn library_tag_edit(
        &self,
        id: &str,
        edit: openguild_core::ops::TagEdit,
    ) -> Result<Vec<String>> {
        match self {
            Backend::Http(c) => {
                let dto: BookDto = c.post(&format!("/api/library/{}/tags", urlenc(id)), &edit)?;
                Ok(dto.tags)
            }
            Backend::Local(l) => {
                let row = Self::map_err(l.rt.block_on(
                    openguild_core::ops::library::edit_book_tags(&l.store, id, edit),
                ))?;
                Ok(row.tags)
            }
        }
    }

    fn library_tag_set(&self, id: &str, tags: Vec<String>) -> Result<Vec<String>> {
        match self {
            Backend::Http(c) => {
                let dto: BookDto = c.patch(
                    &format!("/api/library/{}/tags", urlenc(id)),
                    &serde_json::json!({ "tags": tags }),
                )?;
                Ok(dto.tags)
            }
            Backend::Local(l) => {
                let row = Self::map_err(l.rt.block_on(
                    openguild_core::ops::library::set_book_tags(&l.store, id, tags),
                ))?;
                Ok(row.tags)
            }
        }
    }

    /// DEV-333: 규칙 태그. 규칙은 DB 캐시 없이 파일 직독이라 조회도 파일 기준.
    fn rule_tag_list(&self, slug: &str) -> Result<Vec<String>> {
        match self {
            Backend::Http(c) => {
                let e: RuleEntryDto = c.get(&format!("/api/rules/{}", urlenc(slug)))?;
                Ok(e.tags)
            }
            Backend::Local(l) => {
                let entries = Self::map_err(openguild_core::ops::rules::list_rules(&l.store))?;
                entries
                    .into_iter()
                    .find(|e| e.slug == slug)
                    .map(|e| e.tags)
                    .ok_or_else(|| anyhow!(tf!("규칙 없음: {slug}", "rule not found: {slug}")))
            }
        }
    }

    /// BUG-287: 붙이기·떼기 — `tag_edit` 과 같은 이유.
    fn rule_tag_edit(&self, slug: &str, edit: openguild_core::ops::TagEdit) -> Result<Vec<String>> {
        match self {
            Backend::Http(c) => {
                let e: RuleEntryDto =
                    c.post(&format!("/api/rules/{}/tags", urlenc(slug)), &edit)?;
                Ok(e.tags)
            }
            Backend::Local(l) => {
                let e = Self::map_err(l.rt.block_on(openguild_core::ops::rules::edit_rule_tags(
                    &l.store, slug, edit,
                )))?;
                Ok(e.tags)
            }
        }
    }

    fn rule_tag_set(&self, slug: &str, tags: Vec<String>) -> Result<Vec<String>> {
        match self {
            Backend::Http(c) => {
                let e: RuleEntryDto = c.put(
                    &format!("/api/rules/{}/tags", urlenc(slug)),
                    &serde_json::json!({ "tags": tags }),
                )?;
                Ok(e.tags)
            }
            Backend::Local(l) => {
                let e = Self::map_err(l.rt.block_on(openguild_core::ops::rules::set_rule_tags(
                    &l.store, slug, tags,
                )))?;
                Ok(e.tags)
            }
        }
    }

    fn create_backup(&self) -> Result<openguild_core::snapshot::SnapshotInfo> {
        match self {
            Backend::Http(c) => c.create_snapshot(),
            Backend::Local(l) => {
                l.rt.block_on(openguild_core::snapshot::create_snapshot(&l.store))
            }
        }
    }

    /// BUG-389: 로컬이면 밖에서 바뀐 파일을 캐시에 옮긴다. 실패해도 명령은 돈다 — 쓰기는 문서 잠금에서 다시 맞춘다.
    fn sync_with_files(&self) {
        if let Backend::Local(l) = self
            && let Err(e) =
                l.rt.block_on(openguild_core::incremental::sync_if_changed(&l.store))
        {
            eprintln!(
                "{}",
                tf!(
                    "⚠ 파일과 캐시를 맞추지 못했습니다: {e:#}",
                    "⚠ could not sync the cache with files: {e:#}"
                )
            );
        }
    }

    /// DEV-095: 파일 → index.db 풀 reindex.
    fn reindex(&self) -> Result<openguild_core::reindex::ReindexReport> {
        match self {
            Backend::Http(c) => c
                .post::<_, ReindexHttpDto>("/api/admin/reindex", &serde_json::json!({}))
                .map(Into::into),
            Backend::Local(l) => {
                l.rt.block_on(openguild_core::reindex::reindex(&l.store))
                    .map_err(|e| anyhow!(e))
            }
        }
    }

    /// DEV-159: index.db ↔ 파일 drift 검사.
    fn check_drift(&self) -> Result<openguild_core::drift::DriftReport> {
        match self {
            Backend::Http(c) => c.get("/api/admin/drift"),
            Backend::Local(l) => {
                l.rt.block_on(openguild_core::drift::detect_drift(&l.store))
                    .map_err(|e| anyhow!(e))
            }
        }
    }

    /// DEV-162: index.db VACUUM.
    fn vacuum(&self) -> Result<openguild_core::maintenance::VacuumReport> {
        match self {
            Backend::Http(c) => c.post("/api/admin/vacuum", &serde_json::json!({})),
            Backend::Local(l) => {
                l.rt.block_on(openguild_core::maintenance::vacuum(&l.store))
                    .map_err(|e| anyhow!(e))
            }
        }
    }

    /// DEV-162: journal.db 최근 op tail.
    fn journal_tail(&self, count: i64) -> Result<Option<openguild_core::maintenance::JournalTail>> {
        match self {
            Backend::Http(c) => c
                .get(&format!("/api/admin/journal?count={count}"))
                .map(Some),
            Backend::Local(l) => {
                l.rt.block_on(openguild_core::maintenance::journal_tail(
                    &l.store.paths,
                    count,
                ))
                .map_err(|e| anyhow!(e))
            }
        }
    }

    /// DEV-434: 주인 없는 옆 파일.
    fn orphan_sidecars(&self) -> Result<Vec<String>> {
        match self {
            Backend::Http(c) => c.get("/api/admin/sidecars"),
            Backend::Local(l) => Ok(openguild_core::drift::orphan_sidecars(&l.store.paths)),
        }
    }

    /// DEV-164: counter 정합 검사 / 보정.
    fn check_counters(&self, fix: bool) -> Result<openguild_core::ops::counter::CombinedReport> {
        match self {
            Backend::Http(c) => c.post("/api/admin/counters", &serde_json::json!({ "fix": fix })),
            Backend::Local(l) => {
                l.rt.block_on(openguild_core::ops::check_and_fix_counters(&l.store, fix))
                    .map_err(|e| anyhow!(e))
            }
        }
    }

    /// DEV-164: legacy guild.db → 파일 진리원 일회성 이전. Local 전용.
    /// guild_path 의 quests/ 가 이미 차 있으면(이미 이전됨) 에러.
    fn migrate_to_files(&self) -> Result<openguild_core::migrate::MigrationReport> {
        match self {
            Backend::Http(_) => Err(anyhow!(tf!(
                "원격 모드에선 미지원 — 오프라인(로컬)에서 실행",
                "not supported in remote mode — run offline (locally)"
            ))),
            Backend::Local(l) => {
                let quests_dir = l.guild_path.join(".guild").join("quests");
                let has_md = std::fs::read_dir(&quests_dir)
                    .ok()
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|e| e.path().extension().and_then(|s| s.to_str()) == Some("md"));
                if has_md {
                    return Err(anyhow!(tf!(
                        ".guild/quests/ 에 이미 quest 파일이 있습니다 — 마이그레이션은 한 번만. \
                         덮어쓰려면 quests/ 를 비운 뒤 재시도.",
                        ".guild/quests/ already has quest files — migration only runs once. \
                         To overwrite, empty quests/ and retry."
                    )));
                }
                l.rt.block_on(openguild_core::migrate::migrate_to_files(&l.guild_path))
                    .map_err(|e| anyhow!(e))
            }
        }
    }

    /// DEV-164: 길드 메타 + index.db/snapshot/journal 요약.
    fn info(&self) -> Result<CliInfo> {
        match self {
            Backend::Http(c) => {
                let response: InfoHttpDto = c.get("/api/admin/info")?;
                Ok(CliInfo {
                    path: response.path,
                    guild: response.guild,
                    summary: response.summary,
                    snapshots: response.snapshots,
                    journal_total: response.journal_total,
                })
            }
            Backend::Local(l) => l.rt.block_on(async {
                let guild = openguild_core::guild_file::load(&l.guild_path.to_string_lossy())?;
                let summary = openguild_core::maintenance::index_summary(&l.store).await?;
                let snapshots = openguild_core::snapshot::list_snapshots(&l.store.paths)?;
                let journal_total = openguild_core::maintenance::journal_tail(&l.store.paths, 0)
                    .await?
                    .map(|t| t.total)
                    .unwrap_or(0);
                Ok(CliInfo {
                    path: l.guild_path.clone(),
                    guild,
                    summary,
                    snapshots,
                    journal_total,
                })
            }),
        }
    }

    fn list_backups(&self) -> Result<Vec<openguild_core::snapshot::SnapshotInfo>> {
        match self {
            Backend::Http(c) => c.list_snapshots(),
            Backend::Local(l) => openguild_core::snapshot::list_snapshots(&l.store.paths),
        }
    }

    /// DEV-175: 특정 백업 삭제.
    fn delete_backup(&self, timestamp: &str) -> Result<()> {
        match self {
            Backend::Http(c) => c.delete_snapshot(timestamp),
            Backend::Local(l) => {
                openguild_core::snapshot::delete_snapshot(&l.store.paths, timestamp)
            }
        }
    }

    fn restore_backup(&self, to: Option<String>) -> Result<openguild_core::snapshot::SnapshotInfo> {
        match self {
            Backend::Http(c) => c.restore_snapshot(to),
            Backend::Local(l) => {
                let snapshots = openguild_core::snapshot::list_snapshots(&l.store.paths)?;
                let target = if let Some(ts) = to {
                    snapshots
                        .iter()
                        .find(|s| s.timestamp == ts)
                        .cloned()
                        .ok_or_else(|| {
                            anyhow!(tf!("snapshot 없음: {ts}", "no such snapshot: {ts}"))
                        })?
                } else {
                    snapshots.last().cloned().ok_or_else(|| {
                        anyhow!(tf!(
                            "사용 가능한 snapshot 이 없습니다",
                            "no snapshots available"
                        ))
                    })?
                };
                l.rt.block_on(openguild_core::snapshot::restore_snapshot(
                    &l.store, &target,
                ))?;
                Ok(target)
            }
        }
    }

    /// DEV-022: 시점 복원 — 최신 snapshot 복원 후 journal 을 `target_ts`(포함)까지
    /// replay. journal 은 최신 snapshot 이후만 보유하므로 replay 기준은 항상 최신.
    fn restore_to_point(&self, target_ts: &str) -> Result<openguild_core::replay::ReplayReport> {
        match self {
            Backend::Http(c) => c.restore_to_point(target_ts),
            Backend::Local(l) => {
                let snapshots = openguild_core::snapshot::list_snapshots(&l.store.paths)?;
                let latest = snapshots.last().cloned().ok_or_else(|| {
                    anyhow!(tf!(
                        "사용 가능한 snapshot 이 없습니다 (replay 는 최신 snapshot 기준)",
                        "no snapshots available (replay is based on the latest snapshot)"
                    ))
                })?;
                let report =
                    l.rt.block_on(openguild_core::replay::replay_to(
                        &l.store, &latest, target_ts,
                    ))
                    .map_err(|e| anyhow!(tf!("replay 실패: {e}", "replay failed: {e}")))?;
                Ok(report)
            }
        }
    }

    // ── 슬러그 → ID 헬퍼 ─────────────────────────────────

    fn id_of(&self, slug: &str) -> Result<i64> {
        Ok(self.quest_by_slug(slug)?.quest.id)
    }

    /// DEV-048 + BUG-018: 상태 인자(이름 / slug / id) → status_slug.
    /// API 는 slug 전용이지만 사용자 입력은 name_en / name_ko / slug / id 모두 OK.
    fn resolve_status_slug(&self, input: &str) -> Result<String> {
        let statuses = self.quest_statuses()?;
        // 1. 직접 slug 일치 (공백/하이픈 → 언더스코어 정규화).
        let want = input.to_lowercase().replace([' ', '-'], "_");
        if let Some(s) = statuses.iter().find(|s| s.slug == want) {
            return Ok(s.slug.clone());
        }
        // 2. id 일치.
        if let Ok(n) = input.parse::<i64>()
            && let Some(s) = statuses.iter().find(|s| s.id == n)
        {
            return Ok(s.slug.clone());
        }
        // 3. name_en (대소문자 무시).
        let want_lower = input.to_lowercase();
        if let Some(s) = statuses
            .iter()
            .find(|s| s.name_en.to_lowercase() == want_lower)
        {
            return Ok(s.slug.clone());
        }
        // 4. name_ko (정확 일치).
        if let Some(s) = statuses.iter().find(|s| s.name_ko == input) {
            return Ok(s.slug.clone());
        }
        Err(anyhow!(
            "unknown status '{input}'. available: {}",
            statuses
                .iter()
                .map(|s| format!("{} ({})", s.name_en, s.slug))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }

    fn resolve_type_id(&self, prefix: &str) -> Result<i64> {
        let types = self.quest_types()?;
        match_type_id(prefix, &types).ok_or_else(|| {
            anyhow!(
                "unknown type '{prefix}'. available: {}",
                types
                    .iter()
                    .map(|t| t.prefix.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
    }
}

// ─────────────────────────── 순수 매칭 헬퍼 ───────────────────────────

/// 상태 이름(name_en, 대소문자/공백 무시) 또는 ID → status_id.
/// DEV-048 이후 production 경로는 `resolve_status_slug` 사용 — 본 helper 는
/// 매칭 알고리즘 unit-test 용으로만 유지.
#[allow(dead_code)]
fn match_status_id(input: &str, statuses: &[QuestStatus]) -> Option<i64> {
    if let Ok(n) = input.parse::<i64>() {
        return Some(n);
    }
    let want = input.to_lowercase();
    statuses
        .iter()
        .find(|s| {
            let en = s.name_en.to_lowercase();
            en == want || en.replace(' ', "_") == want || en.replace(' ', "-") == want
        })
        .map(|s| s.id)
}

/// `Vec<String>` (clap 다중 값) → `Some("a,b,c")` 또는 빈 Vec 이면 None.
/// REQ-005 / BUG-251: `--table` 과 `--json` 은 상호배타 — **모든** 목록 명령이
/// 같은 에러를 낸다.
///
/// clap 의 `conflicts_with` 로 선언할 수 없다. `json` 은 전역 인자라 서브커맨드
/// 스코프에서 못 찾고, **debug 빌드에서만** 도는 assertion 이 터진다. 릴리즈
/// 빌드로 검증하면 조용히 통과해서 CI(debug)에서만 드러난다 — 실제로 그렇게
/// 한 번 겪었다.
fn ensure_table_json_exclusive(table: bool, json: bool) -> Result<()> {
    if table && json {
        return Err(anyhow!(tf!(
            "--table 은 --json 과 함께 쓸 수 없습니다",
            "--table cannot be used together with --json"
        )));
    }
    Ok(())
}

fn vec_to_csv(v: Vec<String>) -> Option<String> {
    if v.is_empty() {
        None
    } else {
        Some(v.join(","))
    }
}

/// `ListQuery` → `?type=DEV,BUG&status=open&urgency=2&...` urlencoded querystring.
/// 모든 필드 미지정이면 빈 문자열 반환.
fn list_query_to_querystring(q: &ListQuery) -> String {
    // BUG-370: 필드를 **빠짐없이 분해**한다 — 필드가 늘면 여기서 컴파일이 깨진다. 예전에는 하나씩
    // 옮겨 적다가 태그 · 검색 범위를 빠뜨려, 원격 모드만 조용히 거르지 않고 전부를 냈다.
    let ListQuery {
        r#type,
        status,
        urgency,
        created_after,
        created_before,
        updated_after,
        updated_before,
        commented_after,
        commented_before,
        has_prereq,
        no_prereq,
        has_child,
        no_child,
        search,
        title_only,
        search_comments,
        search_attachments,
        tag,
        child_of,
        no_parent,
        q: query,
        sort,
        reverse,
        limit,
        offset,
        slim,
    } = q;
    let mut parts: Vec<String> = Vec::new();
    // 순서는 예전 그대로(시험이 문자열을 본다) — 새로 실은 것은 원래 자리 근처에.
    for (key, v) in [
        ("type", r#type),
        ("status", status),
        ("urgency", urgency),
        ("created_after", created_after),
        ("created_before", created_before),
        ("updated_after", updated_after),
        ("updated_before", updated_before),
        ("commented_after", commented_after),
        ("commented_before", commented_before),
        ("child_of", child_of),
    ] {
        if let Some(v) = v {
            parts.push(format!("{key}={}", urlencode(v)));
        }
    }
    for (key, on) in [
        ("no_parent", no_parent),
        ("has_prereq", has_prereq),
        ("no_prereq", no_prereq),
        ("has_child", has_child),
        ("no_child", no_child),
    ] {
        if *on {
            parts.push(format!("{key}=true"));
        }
    }
    if let Some(v) = search {
        parts.push(format!("search={}", urlencode(v)));
    }
    for (key, on) in [
        ("title_only", title_only),
        ("search_comments", search_comments),
        ("search_attachments", search_attachments),
    ] {
        if *on {
            parts.push(format!("{key}=true"));
        }
    }
    for (key, v) in [("tag", tag), ("q", query), ("sort", sort)] {
        if let Some(v) = v {
            parts.push(format!("{key}={}", urlencode(v)));
        }
    }
    if *reverse {
        parts.push("reverse=true".into());
    }
    if let Some(l) = limit {
        parts.push(format!("limit={l}"));
    }
    if let Some(o) = offset {
        parts.push(format!("offset={o}"));
    }
    // BUG-210: CLI 는 본문을 출력/검색에 쓰므로 보통 false 지만, 필드가 생기면
    // 여기도 같이 실어야 원격 모드가 로컬 모드와 어긋나지 않는다.
    if *slim {
        parts.push("slim=true".into());
    }
    parts.join("&")
}

/// 최소 URL encoding — `quest list` 옵션은 ASCII / 일부 한글 정도. 영문/숫자/`-_.~`
/// 제외하고 모두 percent-encode. reqwest 의 url builder 쓰는 게 정석이지만 deps
/// 추가 피하려 직접 구현.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// 타입 prefix (대소문자 무시) → type_id.
fn match_type_id(prefix: &str, types: &[QuestType]) -> Option<i64> {
    let want = prefix.to_uppercase();
    types
        .iter()
        .find(|t| t.prefix.to_uppercase() == want)
        .map(|t| t.id)
}

// ─────────────────────────── 출력 ───────────────────────────

use std::io::IsTerminal;

/// 색깔 적용 여부 — TTY + NO_COLOR 미설정일 때만.
/// NO_COLOR 컨벤션: https://no-color.org/
fn use_color() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    std::io::stdout().is_terminal()
}

fn hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

/// DEV-060: `quest new` 의 템플릿 merge — 명시 옵션 > 템플릿 값 > 기본.
///
/// 반환: (type_prefix, title, description, urgency, template_tags).
/// type / title 은 양쪽 모두 없으면 에러. urgency 기본 3.
#[allow(clippy::type_complexity)]
fn merge_new_quest_inputs(
    type_prefix: Option<String>,
    title: Option<String>,
    description: Option<String>,
    urgency: Option<i64>,
    tpl: Option<&openguild_core::repo::TemplateFile>,
) -> Result<(String, String, Option<String>, i64, Vec<String>)> {
    let type_prefix = type_prefix
        .or_else(|| tpl.and_then(|t| t.frontmatter.type_prefix.clone()))
        .ok_or_else(|| {
            anyhow!(tf!(
                "--type 필요 (또는 type 을 정의한 --template 지정)",
                "--type is required (or specify --template with a type defined)"
            ))
        })?;
    let title = title
        .or_else(|| tpl.and_then(|t| t.frontmatter.title.clone()))
        .ok_or_else(|| {
            anyhow!(tf!(
                "--title 필요 (또는 title 을 정의한 --template 지정)",
                "--title is required (or specify --template with a title defined)"
            ))
        })?;
    let description = description.or_else(|| tpl.map(|t| t.body.clone()).filter(|b| !b.is_empty()));
    let urgency = urgency
        .or_else(|| tpl.and_then(|t| t.frontmatter.urgency))
        .unwrap_or(3);
    let tags = tpl.map(|t| t.frontmatter.tags.clone()).unwrap_or_default();
    Ok((type_prefix, title, description, urgency, tags))
}

/// DEV-100: 댓글 / 메모 명령의 대상 — quest 또는 campaign.
#[derive(Clone, Copy, PartialEq)]
enum CommentScope {
    Quest,
    Campaign,
}

impl CommentScope {
    fn noun(self) -> &'static str {
        match self {
            CommentScope::Quest => "quest",
            CommentScope::Campaign => "campaign",
        }
    }
}

/// DEV-449: 형광펜의 대상 — 앱이 적는 키의 앞부분(`quest:` · `campaign:` · `rule:` · `library:`).
#[derive(Clone, Copy)]
enum HighlightScope {
    Quest,
    Campaign,
    Rule,
    Library,
}

fn comments_api_base(scope: CommentScope, slug: &str) -> String {
    match scope {
        CommentScope::Quest => format!("/api/quests/by/{}/comments", urlenc(slug)),
        CommentScope::Campaign => format!("/api/campaigns/{}/comments", urlenc(slug)),
    }
}

fn memo_api_path(scope: CommentScope, slug: &str) -> String {
    match scope {
        CommentScope::Quest => format!("/api/quests/by/{}/memo", urlenc(slug)),
        CommentScope::Campaign => format!("/api/campaigns/{}/memo", urlenc(slug)),
    }
}

/// DEV-170: quest / campaign 첨부(섹션) 명령.
#[derive(Subcommand)]
enum AttachCmd {
    #[command(about = tf!("첨부 목록 (이름 / 경로).", "Attachment list (name / path)."))]
    List { slug: String },
    #[command(about = tf!("로컬 파일을 업로드(.guild/attachments)해 첨부 섹션에 추가.", "Upload a local file (into .guild/attachments) and add it to the attachments section."))]
    Add {
        slug: String,
        #[arg(help = tf!("첨부할 로컬 파일 경로.", "Local file path to attach."))]
        file: std::path::PathBuf,
        #[arg(long, help = tf!("표시 이름 (미지정 시 원본 파일명).", "Display name (defaults to the original filename)."))]
        name: Option<String>,
    },
    #[command(name = "remove", about = tf!("첨부 제거. 다른 곳에서 참조 안 하면 실제 파일 + blob 도 삭제(orphan 정리).", "Remove an attachment. Also deletes the underlying file + blob if unreferenced elsewhere (orphan cleanup)."))]
    Rm {
        slug: String,
        #[arg(help = tf!("제거할 첨부의 경로 (list 의 경로 값).", "Path of the attachment to remove (the path value from `list`)."))]
        path: String,
    },
}

/// DEV-170: quest / campaign 첨부 명령 공용 핸들러.
fn run_attach_cmd(c: &Backend, scope: CommentScope, sub: AttachCmd, json: bool) -> Result<()> {
    match sub {
        AttachCmd::List { slug } => {
            let list = c.attachments_list(scope, &slug)?;
            if json {
                json_println!(serde_json::json!({
                    "attachments": list.iter()
                        .map(|a| serde_json::json!({ "name": a.name, "path": a.path }))
                        .collect::<Vec<_>>(),
                }));
            } else if list.is_empty() {
                println!("{}", tf!("(첨부 없음)", "(no attachments)"));
            } else {
                for a in &list {
                    println!("- {}  ({})", a.name, a.path);
                }
            }
        }
        AttachCmd::Add { slug, file, name } => {
            let list = c.attachments_add(scope, &slug, &file, name)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "count": list.len() }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 첨부 추가 — 총 {} 개",
                        "✓ attachment added — {} total",
                        list.len()
                    )
                );
                if let Some(a) = list.last() {
                    println!("  {}  ({})", a.name, a.path);
                }
            }
        }
        AttachCmd::Rm { slug, path } => {
            // BUG-085: core remove 는 매칭 없으면 조용히 no-op 인데 갱신 리스트만
            // 돌려줘서, 없는 경로를 넘겨도 "✓ 첨부 제거" 가 떴다. 제거 전에 목록에
            // 실제로 있는지 확인하고, 없으면 명확히 에러.
            let before = c.attachments_list(scope, &slug)?;
            if !before.iter().any(|a| a.path == path) {
                return Err(anyhow!(tf!(
                    "그런 첨부 없음: {path}\n  `attach list {slug}` 로 경로를 확인하세요",
                    "no such attachment: {path}\n  check the path with `attach list {slug}`"
                )));
            }
            let list = c.attachments_remove(scope, &slug, &path)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "count": list.len() }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 첨부 제거 — 남은 {} 개",
                        "✓ attachment removed — {} remaining",
                        list.len()
                    )
                );
            }
        }
    }
    Ok(())
}

/// quest / campaign 댓글 명령 공용 핸들러 (DEV-100).
/// `--depth` 값 파서 — 숫자 또는 `all`(무제한).
fn parse_comment_depth(s: &str) -> Result<usize, String> {
    if s.eq_ignore_ascii_case("all") {
        return Ok(usize::MAX);
    }
    s.parse::<usize>().map_err(|_| {
        tf!(
            "'{s}' — 숫자 또는 'all' 이어야 합니다",
            "'{s}' — must be a number or 'all'"
        )
    })
}

/// BUG-150: 도서관 문서 첨부 명령 핸들러 — `run_attach_cmd` 와 동일 구조지만
/// scope 없이 book_id 하나만 다룬다(도서관 첨부는 quest/campaign 첨부와 달리
/// 대상 종류가 하나뿐).
fn run_book_attach_cmd(c: &Backend, sub: AttachCmd, json: bool) -> Result<()> {
    match sub {
        AttachCmd::List { slug: book_id } => {
            let list = c.book_attachments_list(&book_id)?;
            if json {
                json_println!(serde_json::json!({
                    "attachments": list.iter()
                        .map(|a| serde_json::json!({ "name": a.name, "path": a.path }))
                        .collect::<Vec<_>>(),
                }));
            } else if list.is_empty() {
                println!("{}", tf!("(첨부 없음)", "(no attachments)"));
            } else {
                for a in &list {
                    println!("- {}  ({})", a.name, a.path);
                }
            }
        }
        AttachCmd::Add {
            slug: book_id,
            file,
            name,
        } => {
            let list = c.book_attachments_add(&book_id, &file, name)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "count": list.len() }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 첨부 추가 — 총 {} 개",
                        "✓ attachment added — {} total",
                        list.len()
                    )
                );
                if let Some(a) = list.last() {
                    println!("  {}  ({})", a.name, a.path);
                }
            }
        }
        AttachCmd::Rm {
            slug: book_id,
            path,
        } => {
            let before = c.book_attachments_list(&book_id)?;
            if !before.iter().any(|a| a.path == path) {
                return Err(anyhow!(tf!(
                    "그런 첨부 없음: {path}\n  `library attach list {book_id}` 로 경로를 확인하세요",
                    "no such attachment: {path}\n  check the path with `library attach list {book_id}`"
                )));
            }
            let list = c.book_attachments_remove(&book_id, &path)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "count": list.len() }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 첨부 제거 — 남은 {} 개",
                        "✓ attachment removed — {} remaining",
                        list.len()
                    )
                );
            }
        }
    }
    Ok(())
}

/// 댓글 대상(quest/campaign)이 실존하는지 — 미존재 slug 가 "(댓글 없음)" 으로
/// 침묵 통과하지 않게. 댓글이 0건일 때만 호출(정상 경로 비용 없음).
fn ensure_scope_target_exists(c: &Backend, scope: CommentScope, slug: &str) -> Result<()> {
    match scope {
        CommentScope::Quest => {
            c.quest_by_slug(slug).map_err(|_| {
                anyhow!(tf!(
                    "퀘스트 '{slug}' 가 존재하지 않습니다",
                    "quest '{slug}' does not exist"
                ))
            })?;
        }
        CommentScope::Campaign => {
            c.campaign_show(slug).map_err(|_| {
                anyhow!(tf!(
                    "캠페인 '{slug}' 가 존재하지 않습니다",
                    "campaign '{slug}' does not exist"
                ))
            })?;
        }
    }
    Ok(())
}

/// 댓글 메타 배지 — 📌(고정) / ● 미해결 토론 / ✓ 해결됨. list/show/comments
/// 세 출력이 동일 규칙을 쓰도록 단일화.
fn comment_badges(pinned: bool, discussion: bool, resolved: bool) -> String {
    let mut out = String::new();
    if pinned {
        out.push_str(" 📌");
    }
    if discussion {
        out.push_str(&if resolved {
            tf!(" ✓해결", " ✓resolved")
        } else {
            tf!(" ●미해결", " ●unresolved")
        });
    }
    out
}

/// 반응 집계 표시 — `[👍2 ✅1]` (없으면 빈 문자열). list 의 DEV-199 포맷을
/// show / comments 횡단에서도 재사용.
fn reactions_summary(reactions: &[String]) -> String {
    if reactions.is_empty() {
        return String::new();
    }
    use openguild_core::repo::comments::split_reaction;
    let agg = reactions
        .iter()
        .map(|r| {
            let (em, a) = split_reaction(r);
            format!("{em}{}", a.len().max(1))
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("  [{agg}]")
}

fn run_comment_cmd(c: &Backend, scope: CommentScope, sub: CommentCmd, json: bool) -> Result<()> {
    match sub {
        CommentCmd::List {
            slug,
            author,
            since,
            until,
            top_only,
            reply_to,
            grep,
            discussion,
            unresolved,
            reverse,
            limit,
            tree,
            summary,
        } => {
            let mut entries = c.comments_list_scoped(scope, &slug)?;
            // DEV-250: 미존재 slug 가 "(댓글 없음)" 으로 침묵 통과하면
            // 오타를 들고 계속 진행하게 됨(특히 agent) — 빈 결과일 때만
            // 실존 확인(정상 경로 비용 0).
            if entries.is_empty() {
                ensure_scope_target_exists(c, scope, &slug)?;
            }
            // DEV-110/262: 필터 — 모두 AND. 전역 `comments` 와 옵션셋 통일.
            if let Some(a) = &author {
                entries.retain(|e| e.author.eq_ignore_ascii_case(a));
            }
            if let Some(s) = &since {
                // ISO 문자열 prefix 비교 — entry ts 는 RFC 3339 (+09:00 류
                // 단일 TZ 운용 전제). date 만 입력 시 그 날 00:00 기준.
                let threshold = openguild_core::time::normalize_filter_ts(s);
                entries.retain(|e| e.ts.as_str() >= threshold.as_str());
            }
            if let Some(u) = &until {
                let threshold = openguild_core::time::normalize_filter_ts(u);
                entries.retain(|e| e.ts.as_str() <= threshold.as_str());
            }
            if discussion {
                entries.retain(|e| e.discussion);
            }
            if unresolved {
                entries.retain(|e| e.discussion && !e.resolved);
            }
            if top_only {
                entries.retain(|e| e.parent_id.is_none());
            }
            if let Some(p) = reply_to {
                entries.retain(|e| e.parent_id == Some(p));
            }
            if let Some(g) = &grep {
                // BUG-404: 다른 검색과 같이 띄어쓰기 · 대소문자를 가리지 않는다.
                entries.retain(|e| openguild_core::loose::contains(&e.body, g));
            }
            // DEV-221: 최신순 + 개수 제한 (필터 적용 후).
            if reverse {
                entries.reverse();
            }
            if let Some(n) = limit {
                entries.truncate(n);
            }
            if json {
                json_println!(serde_json::json!({
                    "entries": entries.iter().map(|e| serde_json::json!({
                        "id": e.id,
                        "ts": e.ts,
                        "author": e.author,
                        "parent_id": e.parent_id,
                        "body_len": e.body.len(),
                        // DEV-250: 메타도 agent 가 파싱 가능하게.
                        "pinned": e.pinned,
                        "discussion": e.discussion,
                        "resolved": e.resolved,
                        "reactions": e.reactions,
                    })).collect::<Vec<_>>(),
                }));
            } else if entries.is_empty() {
                println!("{}", tf!("(댓글 없음)", "(no comments)"));
            } else {
                // 헤더 렌더 — flat/tree 공용. DEV-250: 📌/토론 배지 추가.
                // DEV-262: 기본은 본문 전체 출력(전역 `comments` 와 통일),
                // --summary 시에만 첫 줄 60자 요약.
                let render = |e: &openguild_core::repo::comments::CommentEntry, prefix: &str| {
                    let reply = e.parent_id.map(|p| format!(" ↩ #{p}")).unwrap_or_default();
                    let author = if e.author.is_empty() {
                        tf!("(이름 없음)", "(no name)")
                    } else {
                        e.author.clone()
                    };
                    let ts = if e.ts.is_empty() {
                        tf!("(시각 미상)", "(unknown time)")
                    } else {
                        e.ts.clone()
                    };
                    let badges = comment_badges(e.pinned, e.discussion, e.resolved);
                    // DEV-199: 반응 집계 표시 — 👍2 ✅1 형태.
                    let reacts = reactions_summary(&e.reactions);
                    println!("{prefix}#{}  {}  {}{}{}", e.id, ts, author, reply, badges);
                    if summary {
                        let s: String = e
                            .body
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(60)
                            .collect();
                        println!("{prefix}  {s}{reacts}");
                    } else {
                        for line in e.body.lines() {
                            println!("{prefix}  {line}");
                        }
                        if !reacts.is_empty() {
                            println!("{prefix}  {}", reacts.trim_start());
                        }
                    }
                };
                if tree {
                    // DEV-250: parent_id 들여쓰기 트리 (대화 흐름 순).
                    // 필터로 부모가 결과에서 빠진 답글은 root 로 표시.
                    use std::collections::{HashMap, HashSet};
                    let ids: HashSet<u64> = entries.iter().map(|e| e.id).collect();
                    let mut children: HashMap<u64, Vec<&_>> = HashMap::new();
                    let mut roots: Vec<&_> = Vec::new();
                    for e in &entries {
                        match e.parent_id {
                            Some(p) if ids.contains(&p) => children.entry(p).or_default().push(e),
                            _ => roots.push(e),
                        }
                    }
                    fn walk<'a>(
                        e: &'a openguild_core::repo::comments::CommentEntry,
                        depth: usize,
                        children: &HashMap<
                            u64,
                            Vec<&'a openguild_core::repo::comments::CommentEntry>,
                        >,
                        render: &impl Fn(&openguild_core::repo::comments::CommentEntry, &str),
                    ) {
                        let prefix = if depth == 0 {
                            String::new()
                        } else {
                            format!("{}└─ ", "   ".repeat(depth - 1))
                        };
                        render(e, &prefix);
                        for kid in children.get(&e.id).into_iter().flatten() {
                            walk(kid, depth + 1, children, render);
                        }
                    }
                    for r in roots {
                        walk(r, 0, &children, &render);
                    }
                } else {
                    for e in &entries {
                        render(e, "");
                    }
                }
            }
        }
        CommentCmd::Show {
            slug,
            id,
            depth,
            with_parents,
            all,
        } => {
            let entries = c.comments_list_scoped(scope, &slug)?;
            // DEV-250: 미존재 slug 침묵 통과 방지 (list 와 동일).
            if entries.is_empty() {
                ensure_scope_target_exists(c, scope, &slug)?;
            }
            // DEV-262: --id 없을 때 전체 출력은 과함 — 전역 `comments` 와
            // 동일하게 기본 최근 20개만, --all 로 전체 해제.
            const DEFAULT_SHOW_LIMIT: usize = 20;
            let selected: Vec<_> = match id {
                Some(target) => {
                    select_thread(entries, target, depth, with_parents).ok_or_else(|| {
                        anyhow::anyhow!(
                            "{}",
                            tf!(
                                "entry #{target} 없음 ({} {slug})",
                                "entry #{target} not found ({} {slug})",
                                scope.noun()
                            )
                        )
                    })?
                }
                None if all || entries.len() <= DEFAULT_SHOW_LIMIT => entries,
                None => {
                    let start = entries.len() - DEFAULT_SHOW_LIMIT;
                    entries.into_iter().skip(start).collect()
                }
            };
            if json {
                json_println!(serde_json::json!({
                    "entries": selected.iter().map(|e| serde_json::json!({
                        "id": e.id,
                        "ts": e.ts,
                        "author": e.author,
                        "parent_id": e.parent_id,
                        "body": e.body,
                        // DEV-250: 메타도 agent 가 파싱 가능하게.
                        "pinned": e.pinned,
                        "discussion": e.discussion,
                        "resolved": e.resolved,
                        "reactions": e.reactions,
                    })).collect::<Vec<_>>(),
                }));
            } else if selected.is_empty() {
                println!("{}", tf!("(댓글 없음)", "(no comments)"));
            } else {
                for (i, e) in selected.iter().enumerate() {
                    if i > 0 {
                        println!("\n---\n");
                    }
                    let reply = e
                        .parent_id
                        .map(|p| format!(" (↩ #{p})"))
                        .unwrap_or_default();
                    let author = if e.author.is_empty() {
                        tf!("(이름 없음)", "(no name)")
                    } else {
                        e.author.clone()
                    };
                    // DEV-250: 📌/토론 배지 + 반응 집계를 헤더에.
                    let badges = comment_badges(e.pinned, e.discussion, e.resolved);
                    let reacts = reactions_summary(&e.reactions);
                    println!(
                        "#{}  {}  {}{}{}{}",
                        e.id, e.ts, author, reply, badges, reacts
                    );
                    println!();
                    print!("{}", e.body);
                    if !e.body.ends_with('\n') {
                        println!();
                    }
                }
            }
        }
        CommentCmd::Add {
            slug,
            author,
            parent_id,
            file,
            discussion,
        } => {
            // DEV-361: 본문을 읽기 전에 scope 를 먼저 막는다 — stdin 을
            // 소비한 뒤 실패하면 사용자가 입력을 잃는다.
            if discussion && scope != CommentScope::Quest {
                anyhow::bail!(tf!(
                    "--discussion 은 quest 댓글 전용입니다.",
                    "--discussion is only available for quest comments."
                ));
            }
            let body = read_content(file.as_deref())?;
            // DEV-366: 생성 요청에 discussion 을 실어 **한 번에** 만든다.
            let mut entry = c.comments_add_scoped(
                scope,
                &slug,
                author.unwrap_or_default(),
                body,
                parent_id,
                discussion,
            )?;
            // 구버전 서버는 `discussion` 필드를 모르고 무시한다 — 그러면
            // 평댓글이 돌아온다. 응답을 믿고, 어긋날 때만 토글로 보정한다.
            // (예전의 2단계로 되돌아가는 셈이지만 구버전 상대로만 그렇다.)
            if discussion && !entry.discussion {
                entry = c.comments_toggle_discussion(&slug, entry.id)?;
            }
            if json {
                json_println!(serde_json::json!({
                    "ok": true,
                    "id": entry.id,
                    "ts": entry.ts,
                    "parent_id": entry.parent_id,
                    // DEV-361: --discussion 결과를 호출측이 확인할 수 있게 함께 낸다.
                    "discussion": entry.discussion,
                }));
            } else {
                let reply = entry
                    .parent_id
                    .map(|p| format!(" ↩ #{p}"))
                    .unwrap_or_default();
                let kind = if entry.discussion {
                    tf!(" · 토론", " · discussion")
                } else {
                    String::new()
                };
                println!(
                    "{}",
                    tf!(
                        "✓ 댓글 추가: #{} ({}{}{})",
                        "✓ comment added: #{} ({}{}{})",
                        entry.id,
                        entry.ts,
                        reply,
                        kind
                    )
                );
            }
        }
        CommentCmd::Edit { slug, id, file } => {
            let body = read_content(file.as_deref())?;
            let entry = c.comments_edit_scoped(scope, &slug, id, body)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "id": entry.id }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 댓글 #{} 본문 갱신됨",
                        "✓ comment #{} body updated",
                        entry.id
                    )
                );
            }
        }
        CommentCmd::Rm {
            slug,
            id,
            force,
            with_replies,
        } => {
            let prompt = if with_replies {
                tf!(
                    "댓글 #{id} ({} {slug}) 과 그 밑의 답글을 모두 삭제할까요? (y/N) ",
                    "Delete comment #{id} ({} {slug}) and every reply under it? (y/N) ",
                    scope.noun()
                )
            } else {
                tf!(
                    "댓글 #{id} ({} {slug}) 을 삭제할까요? (y/N) ",
                    "Delete comment #{id} ({} {slug})? (y/N) ",
                    scope.noun()
                )
            };
            if !force && !confirm_delete(&prompt, "--force")? {
                println!("{}", tf!("(취소)", "(cancelled)"));
                return Ok(());
            }
            if with_replies {
                let deleted = c.comments_delete_thread_scoped(scope, &slug, id)?;
                if json {
                    json_println!(serde_json::json!({ "ok": true, "id": id, "deleted": deleted }));
                } else {
                    println!(
                        "{}",
                        tf!(
                            "✓ 댓글 #{id} 과 답글 {}개 삭제됨",
                            "✓ comment #{id} and {} replies deleted",
                            deleted.len().saturating_sub(1)
                        )
                    );
                }
            } else {
                c.comments_delete_scoped(scope, &slug, id)?;
                if json {
                    json_println!(serde_json::json!({ "ok": true, "id": id }));
                } else {
                    println!("{}", tf!("✓ 댓글 #{id} 삭제됨", "✓ comment #{id} deleted"));
                }
            }
        }
        CommentCmd::React {
            slug,
            id,
            emoji,
            author,
        } => {
            let entry = c.comments_react_scoped(scope, &slug, id, &emoji, &author)?;
            // 토글 결과 요약 — 현재 entry 의 반응 집계 표시.
            use openguild_core::repo::comments::split_reaction;
            let now_on = entry.reactions.iter().any(|r| {
                let (e, authors) = split_reaction(r);
                e == emoji && authors.iter().any(|a| a == &author)
            });
            let agg = entry
                .reactions
                .iter()
                .map(|r| {
                    let (e, authors) = split_reaction(r);
                    format!("{e}{}", authors.len().max(1))
                })
                .collect::<Vec<_>>()
                .join(" ");
            if json {
                json_println!(serde_json::json!({
                    "ok": true,
                    "id": entry.id,
                    "emoji": emoji,
                    "on": now_on,
                    "reactions": entry.reactions,
                }));
            } else {
                let action = if now_on {
                    tf!("추가", "added")
                } else {
                    tf!("제거", "removed")
                };
                let agg_label = if agg.is_empty() {
                    tf!("없음", "none")
                } else {
                    agg
                };
                println!(
                    "{}",
                    tf!(
                        "✓ #{} {emoji} {} (현재: {})",
                        "✓ #{} {emoji} {} (now: {})",
                        entry.id,
                        action,
                        agg_label
                    )
                );
            }
        }
        CommentCmd::Discussion { slug, id } => {
            if scope != CommentScope::Quest {
                anyhow::bail!(tf!(
                    "토론(discussion) 토글은 quest 댓글 전용입니다.",
                    "discussion toggle is only available for quest comments."
                ));
            }
            let e = c.comments_toggle_discussion(&slug, id)?;
            if json {
                json_println!(
                    serde_json::json!({ "ok": true, "id": id, "discussion": e.discussion, "resolved": e.resolved })
                );
            } else {
                let state = if e.discussion {
                    tf!("표시", "marked")
                } else {
                    tf!("해제", "unmarked")
                };
                println!(
                    "{}",
                    tf!(
                        "✓ 댓글 #{id} 토론 {}",
                        "✓ comment #{id} discussion {}",
                        state
                    )
                );
            }
        }
        CommentCmd::Resolved { slug, id } => {
            if scope != CommentScope::Quest {
                anyhow::bail!(tf!(
                    "resolved 토글은 quest 댓글 전용입니다.",
                    "resolved toggle is only available for quest comments."
                ));
            }
            let e = c.comments_toggle_resolved(&slug, id)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "id": id, "resolved": e.resolved }));
            } else {
                let state = if e.resolved {
                    tf!("해결됨", "resolved")
                } else {
                    tf!("미해결", "unresolved")
                };
                println!("{}", tf!("✓ 댓글 #{id} {}", "✓ comment #{id} {}", state));
            }
        }
        CommentCmd::Fold {
            slug,
            id,
            replies,
            off,
        } => {
            let on = !off;
            let (folded, replies_folded) = if replies {
                (None, Some(on))
            } else {
                (Some(on), None)
            };
            let e = c.comments_fold_scoped(scope, &slug, id, folded, replies_folded)?;
            if json {
                json_println!(serde_json::json!({
                    "ok": true,
                    "id": id,
                    "folded": e.folded,
                    "replies_folded": e.replies_folded,
                }));
            } else {
                let what = match (replies, on) {
                    (false, true) => tf!("본문 기본 접힘", "body folded by default"),
                    (false, false) => {
                        tf!("본문 기본 접힘 풀림", "body no longer folded by default")
                    }
                    (true, true) => tf!("답글 기본 접힘", "replies folded by default"),
                    (true, false) => {
                        tf!("답글 기본 접힘 풀림", "replies no longer folded by default")
                    }
                };
                println!("{}", tf!("✓ 댓글 #{id} {}", "✓ comment #{id} {}", what));
            }
        }
        CommentCmd::Pinned { slug, id } => {
            let e = c.comments_toggle_pinned_scoped(scope, &slug, id)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "id": id, "pinned": e.pinned }));
            } else {
                let state = if e.pinned {
                    tf!("고정됨", "pinned")
                } else {
                    tf!("고정 해제", "unpinned")
                };
                println!("{}", tf!("✓ 댓글 #{id} {}", "✓ comment #{id} {}", state));
            }
        }
    }
    Ok(())
}

/// quest / campaign 메모 명령 공용 핸들러 (DEV-100).
fn run_memo_cmd(c: &Backend, scope: CommentScope, sub: MemoCmd, json: bool) -> Result<()> {
    match sub {
        MemoCmd::Show { slug } => {
            let content = c.memo_get_scoped(scope, &slug)?;
            if json {
                json_println!(serde_json::json!({ "slug": slug, "content": content }));
            } else if let Some(s) = content {
                if s.is_empty() {
                    println!("{}", tf!("(메모 비어있음)", "(memo is empty)"));
                } else {
                    print!("{s}");
                    if !s.ends_with('\n') {
                        println!();
                    }
                }
            } else {
                println!("{}", tf!("(메모 없음)", "(no memo)"));
            }
        }
        MemoCmd::Set { slug, file } => {
            let content = read_content(file.as_deref())?;
            c.memo_set_scoped(scope, &slug, content)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "slug": slug }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 메모 저장됨 ({} {slug})",
                        "✓ memo saved ({} {slug})",
                        scope.noun()
                    )
                );
            }
        }
        MemoCmd::Clear { slug } => {
            c.memo_set_scoped(scope, &slug, String::new())?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "slug": slug }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 메모 비움 ({} {slug})",
                        "✓ memo cleared ({} {slug})",
                        scope.noun()
                    )
                );
            }
        }
    }
    Ok(())
}

/// DEV-449: 형광펜 명령 공용 핸들러 — 퀘스트 · 캠페인 · 규칙 · 도서관.
/// DEV-501: 이 문서를 참고하는 문서 — 앱의 "이 문서를 참고하는 문서" 와 같은 목록(색인 `doc_links`).
fn run_backlinks(c: &Backend, scope: HighlightScope, id: &str, json: bool) -> Result<()> {
    // 문서 이름을 푸는 일은 형광펜과 같다(번호 · slug · 이름 → 진짜 id).
    let target = c.highlight_target(scope, id)?;
    let (kind, doc) = target.split_once(':').unwrap_or(("", &target));
    let kind = if kind == "library" { "book" } else { kind };
    let list = c.backlinks(kind, doc)?;
    if json {
        json_println!(list);
    } else if list.is_empty() {
        println!(
            "{}",
            tf!("(참고하는 문서 없음)", "(no documents reference this)")
        );
    } else {
        for b in &list {
            let label = match b.kind.as_str() {
                "quest" => tf!("퀘스트", "quest"),
                "campaign" => tf!("캠페인", "campaign"),
                "rule" => tf!("규칙", "rule"),
                _ => tf!("도서관", "library"),
            };
            if b.title == b.id {
                println!("{label}  {}", b.id);
            } else {
                println!("{label}  {}  {}", b.id, b.title);
            }
        }
    }
    Ok(())
}

fn run_highlight_cmd(
    c: &Backend,
    scope: HighlightScope,
    sub: HighlightCmd,
    json: bool,
) -> Result<()> {
    match sub {
        HighlightCmd::List { id } => {
            let target = c.highlight_target(scope, &id)?;
            let list = c.highlight_list(&target)?;
            if json {
                json_println!(list);
            } else if list.is_empty() {
                println!("{}", tf!("(형광펜 없음)", "(no highlights)"));
            } else {
                for h in &list {
                    println!(
                        "{}  {}  {}",
                        highlight_part_label(&h.part),
                        h.created_at,
                        h.id
                    );
                    for line in h.exact.lines() {
                        println!("  {line}");
                    }
                }
            }
        }
        HighlightCmd::Add {
            id,
            text,
            part,
            nth,
        } => {
            let target = c.highlight_target(scope, &id)?;
            let source = c.highlight_source(scope, &target, &part)?;
            let q = openguild_core::highlight_text::quote(&source, &text, nth)?;
            // BUG-412: 이미 칠한 곳과 겹치거나 맞닿으면 하나로 합친다 — 겹쳐 쌓이면 여러 번 지워야 없어진다.
            let same_part: Vec<_> = c
                .highlight_list(&target)?
                .into_iter()
                .filter(|h| h.part == part)
                .collect();
            let quotes: Vec<_> = same_part
                .iter()
                .map(|h| openguild_core::highlight_text::Quote {
                    exact: h.exact.clone(),
                    prefix: h.prefix.clone(),
                    suffix: h.suffix.clone(),
                })
                .collect();
            let (merged, inside) = openguild_core::highlight_text::merge(&source, &q, &quotes);
            let (h, fresh) = match inside.as_slice() {
                // 칠한 곳 하나 안에 다 들어 있다 — 화면은 그대로이니 있는 것을 돌려준다.
                [i] if quotes[*i].exact == merged.exact => (same_part[*i].clone(), false),
                _ => {
                    let remove = inside.iter().map(|&i| same_part[i].id.clone()).collect();
                    (c.highlight_edit(&target, &part, remove, merged)?, true)
                }
            };
            if json {
                json_println!(h);
            } else {
                let what = if fresh {
                    tf!("✓ 칠함", "✓ highlighted")
                } else {
                    tf!("이미 칠해져 있음", "already highlighted")
                };
                println!("{what}  {}  {}", highlight_part_label(&h.part), h.id);
                for line in h.exact.lines() {
                    println!("  {line}");
                }
            }
        }
        HighlightCmd::Remove { id, highlight_id } => {
            let target = c.highlight_target(scope, &id)?;
            if !c.highlight_remove(&target, &highlight_id)? {
                bail!(tf!(
                    "형광펜 {highlight_id} 이 {id} 에 없습니다 — `highlight list` 로 확인하세요",
                    "no highlight {highlight_id} on {id} — check `highlight list`"
                ));
            }
            if json {
                json_println!(serde_json::json!({ "ok": true, "removed": highlight_id }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 형광펜 지움 ({highlight_id})",
                        "✓ highlight removed ({highlight_id})"
                    )
                );
            }
        }
    }
    Ok(())
}

/// `body` · `memo` · `comment:N` → 읽는 이름.
fn highlight_part_label(part: &str) -> String {
    match part {
        "body" => tf!("본문", "body"),
        "memo" => tf!("메모", "memo"),
        _ => match part.strip_prefix("comment:") {
            Some(n) => tf!("댓글 #{n}", "comment #{n}"),
            None => part.to_string(),
        },
    }
}

/// ANSI 24-bit truecolor — `#RRGGBB` → "\x1b[38;2;r;g;bm{text}\x1b[0m".
/// 비-TTY / NO_COLOR 일 땐 plain 반환.
fn colorize(text: &str, hex: &str) -> String {
    if !use_color() {
        return text.to_string();
    }
    let Some((r, g, b)) = hex_rgb(hex) else {
        return text.to_string();
    };
    format!("\x1b[38;2;{r};{g};{b}m{text}\x1b[0m")
}

/// 관계 라벨 색 — 요약(`quest show`)과 전체(`--full`)가 **같은 팔레트**를 써야
/// 한다. 같은 관계가 화면마다 다른 색이면 눈이 다시 읽어야 한다. GUI
/// QuestBoard 의 다중-선택 하이라이트 팔레트와도 일치.
const REL_COLOR_PARENT: &str = "#7ee787";
const REL_COLOR_SUB: &str = "#3dc9b0";
const REL_COLOR_PREREQ: &str = "#a371f7";
const REL_COLOR_SUCC: &str = "#f0883e";

/// urgency 등급별 색 — GUI 의 URGENCY_COLOR 와 동일.
fn urgency_color(urgency: i64) -> &'static str {
    match urgency {
        1 => "#E94F4F", // Critical
        2 => "#F5A623", // High
        3 => "#F5D623", // Medium
        _ => "#8B95A1", // Low (4 또는 그 외)
    }
}

/// 기본 포맷 — 제목 한 줄만. list / status / parent 등에서 사용.
/// description 은 안 보임 (자세히는 `quest show <slug>`).
fn print_quest(q: &Quest, json: bool) {
    if json {
        println!("{}", json_str(q));
        return;
    }
    print_quest_line(q);
}

/// BUG-011 후속: 상태 변경 명령이 no-op (현재 상태와 동일) 일 때 사용자에게
/// 명시적으로 알림. 정상 변경이면 기존 동작 그대로.
///
/// 대상: `quest status` / `quest start` / `quest done` / `quest reopen` —
/// 모두 같은 패턴이라 한 곳에 묶음.
/// BUG-366: 삭제 확인 (y/N). `true` 면 지운다.
///
/// **답이 아예 없으면(입력 끝 — 터미널 없이 부른 AI · 스크립트 · 훅) 오류로 끝낸다.** 예전엔
/// 그것도 "취소" 로 보고 exit 0 이라, 부르는 쪽은 지운 줄 알았다. 사람이 `N` 을 누른 것은
/// 그대로 취소(exit 0) — `rm -i` 와 같다. 파이프로 `y` 를 넣는 스크립트(`yes | …`)는 그대로 된다.
fn confirm_delete(question: &str, flag: &str) -> Result<bool> {
    let mut answer = String::new();
    confirm_delete_from(question, flag, &mut std::io::stdin().lock(), &mut answer)
}

fn confirm_delete_from(
    question: &str,
    flag: &str,
    input: &mut impl std::io::BufRead,
    buf: &mut String,
) -> Result<bool> {
    use std::io::Write;
    eprint!("{question}");
    std::io::stderr().flush().ok();
    if input.read_line(buf)? == 0 {
        eprintln!();
        return Err(anyhow!(tf!(
            "확인할 답이 없어 지우지 않았습니다 — 터미널 없이 부를 때는 {flag} 를 붙이세요",
            "nothing was deleted: no answer to the confirmation — pass {flag} when there is no terminal"
        )));
    }
    Ok(matches!(
        buf.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn change_status_with_noop_notice(
    c: &Backend,
    slug: &str,
    status_input: &str,
    json: bool,
) -> Result<()> {
    let detail = c.quest_by_slug(slug)?;
    // DEV-048: slug 전용 API → resolve to slug.
    let target_slug = c.resolve_status_slug(status_input)?;

    if detail.quest.status_slug == target_slug {
        // 이미 그 상태. backend 호출 생략.
        if json {
            eprintln!(
                r#"{{"noop":true,"reason":"already in status","status_slug":{:?},"status":{:?}}}"#,
                target_slug, detail.quest.status_name_en
            );
            println!("{}", json_str(&detail.quest));
        } else {
            println!(
                "{}",
                tf!(
                    "(이미 {} 상태입니다 — 변경 없음)",
                    "(already in {} status — no change)",
                    colorize(&detail.quest.status_name_en, &detail.quest.status_color)
                )
            );
            print_quest_line(&detail.quest);
        }
        return Ok(());
    }

    let q = c.change_status(detail.quest.id, &target_slug)?;
    print_quest(&q, json);
    Ok(())
}

/// new / update 직후 — description 변경 결과를 사용자가 즉시 확인할 수 있도록
/// 전체 multi-line 표시.
fn print_quest_full(q: &Quest, json: bool) {
    if json {
        println!("{}", json_str(q));
        return;
    }
    print_quest_line(q);
    if let Some(d) = &q.description
        && !d.is_empty()
    {
        for line in d.lines() {
            println!("           {line}");
        }
    }
}

/// 한 줄 출력 공통 — 색깔 적용 시 truecolor 사용.
/// `DEV-005 [Testing] title (urgency 3)` 형태, 각 부분 색 분리.
fn print_quest_line(q: &Quest) {
    let id = colorize(&format!("{:<10}", q.quest_id), &q.type_color);
    let status_label = format!("[{}]", q.status_name_en);
    let status = colorize(&status_label, &q.status_color);
    let urg_color = urgency_color(q.urgency);
    let urgency = colorize(&format!("(urgency {})", q.urgency), urg_color);
    println!("{id} {status} {} {urgency}", q.title);
}

// ─────────────────────────── Campaign handler (DEV-011) ───────────────────────────

fn handle_campaign(c: &Backend, json: bool, sub: CampaignCmd) -> Result<()> {
    use openguild_core::models::{CampaignDetail, CampaignRow, CreateCampaignRequest};

    fn print_row(r: &CampaignRow, json: bool) {
        if json {
            println!("{}", json_str(r));
            return;
        }
        let period = match (&r.started_at, &r.ended_at) {
            (Some(s), Some(e)) if !s.is_empty() && !e.is_empty() => format!(" [{s} ~ {e}]"),
            (Some(s), _) if !s.is_empty() => format!(" [{s} ~]"),
            (_, Some(e)) if !e.is_empty() => format!(" [~ {e}]"),
            _ => String::new(),
        };
        println!("{}  [{}] {}{}", r.campaign_slug, r.status, r.title, period);
    }

    fn print_detail(d: &CampaignDetail, json: bool) {
        if json {
            println!("{}", json_str(d));
            return;
        }
        print_row(&d.campaign, false);
        if !d.linked_quests.is_empty() {
            println!("  linked quests:");
            for q in &d.linked_quests {
                println!("    - {} [{}] {}", q.quest_id, q.status_name_en, q.title);
            }
        }
        if !d.checklists.is_empty() {
            println!("  checklist:");
            for (i, item) in d.checklists.iter().enumerate() {
                let mark = if item.checked { "[x]" } else { "[ ]" };
                println!("    {}. {} {}", i + 1, mark, item.text);
            }
        }
        print_attachments(&d.attachments, "  ");
    }

    match sub {
        // DEV-100: 댓글 / 메모 — quest 와 공용 핸들러 (campaign scope).
        CampaignCmd::Comment { sub } => run_comment_cmd(c, CommentScope::Campaign, sub, json)?,
        CampaignCmd::Attach { sub } => run_attach_cmd(c, CommentScope::Campaign, sub, json)?,
        CampaignCmd::Memo { sub } => run_memo_cmd(c, CommentScope::Campaign, sub, json)?,
        CampaignCmd::Backlinks { id } => run_backlinks(c, HighlightScope::Campaign, &id, json)?,
        CampaignCmd::Highlight { sub } => {
            run_highlight_cmd(c, HighlightScope::Campaign, sub, json)?
        }
        CampaignCmd::New {
            title,
            started_at,
            ended_at,
        } => {
            let row = c.campaign_create(CreateCampaignRequest {
                title,
                description: None,
                started_at,
                ended_at,
            })?;
            print_row(&row, json);
        }
        // DEV-280: 제목 / 본문 / 기간 수정. 아무 필드도 안 주면 no-op 이 되어
        // "고쳤다고 착각"하기 쉬우므로 거부한다.
        CampaignCmd::Update {
            slug,
            title,
            description,
            description_file,
            started_at,
            ended_at,
        } => {
            let description = resolve_description_input(description, description_file)?;
            if title.is_none()
                && description.is_none()
                && started_at.is_none()
                && ended_at.is_none()
            {
                return Err(anyhow!(tf!(
                    "수정할 항목이 없음 — --title / --description(-file) / --start / --end 중 하나는 필요",
                    "nothing to update — one of --title / --description(-file) / --start / --end is required"
                )));
            }
            let row = c.campaign_update(
                &slug,
                openguild_core::models::UpdateCampaignRequest {
                    title,
                    description,
                    started_at,
                    ended_at,
                    ..Default::default()
                },
            )?;
            print_row(&row, json);
        }
        CampaignCmd::List {
            status,
            table,
            query,
        } => {
            // 잘못된 --status 값은 silent fail 방지 — active | done 만 허용.
            if let Some(s) = &status
                && s != "active"
                && s != "done"
            {
                return Err(anyhow!(
                    "invalid --status '{s}' (expected 'active' or 'done')"
                ));
            }
            let rows = c.campaign_list(status, query.as_deref())?;
            ensure_table_json_exclusive(table, json)?;
            if json {
                println!("{}", json_str(&rows));
            } else if table {
                let cells: Vec<Vec<TableCell>> = rows
                    .iter()
                    .map(|r| {
                        vec![
                            (r.campaign_slug.clone(), None),
                            (r.status.clone(), None),
                            (r.started_at.clone().unwrap_or_default(), None),
                            (r.ended_at.clone().unwrap_or_default(), None),
                            (r.title.clone(), None),
                        ]
                    })
                    .collect();
                render_table(
                    &["ID", "STATUS", "START", "END", "TITLE"],
                    &[false, false, false, false],
                    &cells,
                    "campaigns",
                );
            } else if rows.is_empty() {
                println!("(no campaigns)");
            } else {
                for r in &rows {
                    print_row(r, false);
                }
            }
        }
        CampaignCmd::Show { slug } => {
            let d = c.campaign_show(&slug)?;
            print_detail(&d, json);
        }
        CampaignCmd::History { slug } => {
            let history = c.campaign_history(&slug)?;
            if json {
                println!("{}", json_str(&history));
            } else if history.is_empty() {
                println!("{}", tf!("(이력 없음)", "(no history)"));
            } else {
                for h in &history {
                    let old = h.old_value.as_deref().unwrap_or("∅");
                    let new = h.new_value.as_deref().unwrap_or("∅");
                    let rel =
                        openguild_core::time::format_relative(&h.ts).unwrap_or_else(|| "—".into());
                    // DEV-463: 체크리스트 · '모두 완료' 순간은 이름표와 값 하나.
                    let label = match h.op.as_str() {
                        "checklist_add" => Some(tf!("체크리스트 추가", "checklist item added")),
                        "checklist_check" => Some(tf!("체크", "checked")),
                        "checklist_uncheck" => Some(tf!("체크 해제", "unchecked")),
                        "checklist_remove" => {
                            Some(tf!("체크리스트 삭제", "checklist item removed"))
                        }
                        "checklist_all_done" => {
                            Some(tf!("체크리스트 모두 완료", "checklist complete"))
                        }
                        "quests_all_done" => {
                            Some(tf!("연결 퀘스트 모두 완료", "all linked quests done"))
                        }
                        _ => None,
                    };
                    match label {
                        Some(l) => {
                            let v = h
                                .new_value
                                .as_deref()
                                .or(h.old_value.as_deref())
                                .unwrap_or("");
                            println!("{}  {:<10} {l}: {v}", h.ts, rel);
                        }
                        None => println!("{}  {:<10} {} → {}", h.ts, rel, old, new),
                    }
                }
                println!("-- {} entries", history.len());
            }
        }
        CampaignCmd::Start { slug } => {
            let r = c.campaign_set_status(&slug, "active")?;
            print_row(&r, json);
        }
        CampaignCmd::End { slug } => {
            let r = c.campaign_set_status(&slug, "done")?;
            print_row(&r, json);
        }
        CampaignCmd::Link {
            campaign_slug,
            quest_slug,
        } => {
            c.campaign_link(&campaign_slug, &quest_slug)?;
            if json {
                json_println!(serde_json::json!({
                    "ok": true,
                    "linked": { "campaign": campaign_slug, "quest": quest_slug }
                }));
            } else {
                println!("✓ linked: {campaign_slug} ← {quest_slug}");
            }
        }
        CampaignCmd::Unlink {
            campaign_slug,
            quest_slug,
        } => {
            c.campaign_unlink(&campaign_slug, &quest_slug)?;
            if json {
                json_println!(serde_json::json!({
                    "ok": true,
                    "unlinked": { "campaign": campaign_slug, "quest": quest_slug }
                }));
            } else {
                println!("✓ unlinked: {campaign_slug} ↛ {quest_slug}");
            }
        }
        CampaignCmd::Delete { slug, yes } => {
            if !yes {
                return Err(anyhow!(tf!(
                    "삭제하려면 --yes 를 명시하세요 (안전장치). 예: campaign delete {slug} --yes",
                    "specify --yes to delete (safety guard). e.g. campaign delete {slug} --yes"
                )));
            }
            c.campaign_delete(&slug)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "deleted": slug }));
            } else {
                println!("✓ deleted: {slug}");
            }
        }
        CampaignCmd::Checklist { sub } => match sub {
            CampaignChecklistCmd::Add {
                campaign_slug,
                text,
            } => {
                let item = c.campaign_checklist_add(&campaign_slug, &text)?;
                if json {
                    println!("{}", json_str(&item));
                } else {
                    println!(
                        "✓ added [{}] {}: {}",
                        item.order_idx + 1,
                        campaign_slug,
                        item.text
                    );
                }
            }
            CampaignChecklistCmd::Check {
                campaign_slug,
                index,
            } => {
                c.campaign_checklist_set(&campaign_slug, index, true)?;
                if json {
                    json_println!(
                        serde_json::json!({ "ok": true, "checked": index, "campaign": campaign_slug })
                    );
                } else {
                    println!("✓ [{index}] {campaign_slug} checked");
                }
            }
            CampaignChecklistCmd::Uncheck {
                campaign_slug,
                index,
            } => {
                c.campaign_checklist_set(&campaign_slug, index, false)?;
                if json {
                    json_println!(
                        serde_json::json!({ "ok": true, "unchecked": index, "campaign": campaign_slug })
                    );
                } else {
                    println!("✓ [{index}] {campaign_slug} unchecked");
                }
            }
            CampaignChecklistCmd::Rm {
                campaign_slug,
                index,
            } => {
                c.campaign_checklist_rm(&campaign_slug, index)?;
                if json {
                    json_println!(
                        serde_json::json!({ "ok": true, "removed": index, "campaign": campaign_slug })
                    );
                } else {
                    println!("✓ [{index}] {campaign_slug} removed");
                }
            }
        },
    }
    Ok(())
}

fn print_quest_list(quests: &[Quest], json: bool) {
    if json {
        println!("{}", json_str(&quests));
        return;
    }
    if quests.is_empty() {
        println!("(no quests)");
        return;
    }
    for q in quests {
        print_quest(q, false);
    }
}

/// 테이블 셀 — (표시 텍스트, 색 hex). 색은 패딩 **후** 적용해 ANSI 코드가
/// 폭 계산을 깨지 않게 한다.
type TableCell = (String, Option<String>);

/// 테이블 셀 폭 맞춤 — 터미널에서 차지하는 **칸 수** 기준으로 오른쪽에 공백을 채운다.
///
/// BUG-326: 열을 맞출 때 `chars().count()`(글자 수)를 쓰면 한글·한자·일본어에서 어긋난다 —
/// 그 글자들은 문자 1개지만 터미널에서 **두 칸**을 먹기 때문이다. `긴명령`(3자)은 9칸,
/// `시험플러그인`(6자)은 12칸이라, 글자 수로 맞추면 3칸 밀린다. 영문만 쓰면 글자 수 = 칸 수라
/// 안 보인다. 러스트의 폭 지정자(`{s:<w$}`)도 글자 수로 채우므로 같이 못 쓴다.
///
/// 이미 폭을 넘는 문자열은 자르지 않고 그대로 둔다 — 잘라 봐야 읽을 수 없다.
fn pad_to_width(s: &str, w: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    format!("{s}{}", " ".repeat(w.saturating_sub(s.width())))
}

/// 여러 칸 중 가장 넓은 것의 칸 수.
fn max_width<'a>(cells: impl Iterator<Item = &'a str>) -> usize {
    use unicode_width::UnicodeWidthStr;
    cells.map(|c| c.width()).max().unwrap_or(0)
}

/// 공용 테이블 렌더 — 헤더 + 컬럼 폭 정렬 + 행수 footer. 마지막 컬럼은 패딩하지 않는다
/// (제목처럼 긴 글이 온다). 폭은 **터미널 칸 수**로 센다 — BUG-353: 상태 이름(`테스트 중`)처럼
/// 한글이 앞 컬럼에도 온다.
/// `right_align[i]` = 해당 컬럼 우측 정렬(숫자용).
fn render_table(headers: &[&str], right_align: &[bool], rows: &[Vec<TableCell>], noun: &str) {
    if rows.is_empty() {
        println!("(no {noun})");
        return;
    }
    for line in table_lines(headers, right_align, rows) {
        println!("{line}");
    }
    println!("-- {} {noun}", rows.len());
}

/// [`render_table`] 의 몸통 — 머리글 · 가로줄 · 행. 시험할 수 있게 글로 돌려준다.
fn table_lines(headers: &[&str], right_align: &[bool], rows: &[Vec<TableCell>]) -> Vec<String> {
    use unicode_width::UnicodeWidthStr;
    let ncols = headers.len();
    // 마지막 컬럼 제외 폭 계산.
    let widths: Vec<usize> = (0..ncols.saturating_sub(1))
        .map(|i| {
            max_width(
                rows.iter()
                    .map(|r| r.get(i).map(|(t, _)| t.as_str()).unwrap_or(""))
                    .chain(std::iter::once(headers[i])),
            )
        })
        .collect();
    let pad = |text: &str, i: usize| -> String {
        if i + 1 == ncols {
            return text.to_string(); // 마지막 컬럼 — 패딩 없음.
        }
        let w = widths[i];
        if right_align.get(i).copied().unwrap_or(false) {
            format!("{}{text}", " ".repeat(w.saturating_sub(text.width())))
        } else {
            pad_to_width(text, w)
        }
    };
    let header_line = headers
        .iter()
        .enumerate()
        .map(|(i, h)| pad(h, i))
        .collect::<Vec<_>>()
        .join("  ");
    let rule = "─".repeat(header_line.width().max(10));
    let mut out = vec![header_line, rule];
    for row in rows {
        let line = row
            .iter()
            .enumerate()
            .map(|(i, (text, color))| {
                let padded = pad(text, i);
                match color {
                    Some(c) if !c.is_empty() => colorize(&padded, c),
                    _ => padded,
                }
            })
            .collect::<Vec<_>>()
            .join("  ");
        out.push(line);
    }
    out
}

/// DEV-211: 사람용 정렬 표 — 색은 line 렌더와 동일 규칙(type 색 ID / status
/// 색 / urgency 색). 제목은 한글 가변폭이라 마지막 컬럼.
fn print_quest_table(quests: &[Quest]) {
    let rows: Vec<Vec<TableCell>> = quests
        .iter()
        .map(|q| {
            vec![
                (q.quest_id.clone(), Some(q.type_color.clone())),
                (q.status_name_en.clone(), Some(q.status_color.clone())),
                (
                    q.urgency.to_string(),
                    Some(urgency_color(q.urgency).to_string()),
                ),
                (q.title.clone(), None),
            ]
        })
        .collect();
    render_table(
        &["ID", "STATUS", "URG", "TITLE"],
        &[false, false, true],
        &rows,
        "quests",
    );
}

/// DEV-065 (CLI tree mode): 부모 → 자식 들여쓰기로 한 화면에 트리 출력.
/// 결과 안의 quest 가 부모 link 자식인데 부모가 결과 안에 없으면 (필터 등)
/// root 로 표시.
fn print_quest_tree(quests: &[Quest]) {
    use std::collections::HashMap;
    if quests.is_empty() {
        println!("(no quests)");
        return;
    }
    // id → quest 매핑 (참조).
    let by_id: HashMap<i64, &Quest> = quests.iter().map(|q| (q.id, q)).collect();
    // id → 자식들 (직계).
    let mut children: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut roots: Vec<i64> = Vec::new();
    for q in quests {
        match q.parent_quest_id {
            Some(pid) if by_id.contains_key(&pid) => {
                children.entry(pid).or_default().push(q.id);
            }
            _ => roots.push(q.id),
        }
    }
    // 자식 정렬 — slug 알파벳 순으로 일관.
    for v in children.values_mut() {
        v.sort_by(|a, b| {
            let qa = by_id.get(a).map(|q| q.quest_id.as_str()).unwrap_or("");
            let qb = by_id.get(b).map(|q| q.quest_id.as_str()).unwrap_or("");
            qa.cmp(qb)
        });
    }
    roots.sort_by(|a, b| {
        let qa = by_id.get(a).map(|q| q.quest_id.as_str()).unwrap_or("");
        let qb = by_id.get(b).map(|q| q.quest_id.as_str()).unwrap_or("");
        qa.cmp(qb)
    });
    fn walk(
        id: i64,
        depth: usize,
        by_id: &HashMap<i64, &Quest>,
        children: &HashMap<i64, Vec<i64>>,
    ) {
        let Some(q) = by_id.get(&id) else { return };
        let prefix = if depth == 0 {
            String::new()
        } else {
            format!("{}└─ ", "   ".repeat(depth - 1))
        };
        print!("{prefix}");
        print_quest(q, false);
        if let Some(kids) = children.get(&id) {
            for &kid in kids {
                walk(kid, depth + 1, by_id, children);
            }
        }
    }
    for r in roots {
        walk(r, 0, &by_id, &children);
    }
}

/// DEV-347: `quest show` 의 기본 출력 — 요약.
///
/// 예전 기본은 본문·관계·태그·기한까지 전부 쏟아내 목록에서 하나 찍어볼 때
/// 읽기 어려웠다(admin 지적). 여기서는 **id / title / status / urgency** 와
/// 관계 요약 한 줄만 준다. 관계 요약을 남긴 이유: 관계가 있는지조차 안 보이면
/// 결국 `--full` 을 다시 치게 되기 때문. 전체는 `--full`.
fn print_quest_summary(d: &QuestDetail, json: bool) {
    if json {
        println!("{}", json_str(d));
        return;
    }
    for line in quest_summary_lines(d) {
        println!("{line}");
    }
}

/// BUG-295 후속: 요약 화면의 줄들. 찍는 것과 만드는 것을 나눠 둬야 **무엇이 나오는지**를
/// 시험할 수 있다(첨부가 목록으로 새어 나오던 것이 이 퀘스트의 되돌아온 이유다).
fn quest_summary_lines(d: &QuestDetail) -> Vec<String> {
    let q = &d.quest;
    let mut out = vec![format!(
        "{}  {}",
        colorize(&q.quest_id, &q.type_color),
        q.title
    )];
    // BUG-295 후속(admin): 첨부가 붙으면서 라벨 폭이 제일 긴 `attachments` 에 맞춰야
    // 콜론이 한 줄로 선다. 라벨은 한 곳에서 만든다.
    let row = |label: &str, value: String| format!("  {label:<11} : {value}");
    out.push(row(
        "status",
        format!(
            "{} ({})",
            colorize(&q.status_name_en, &q.status_color),
            q.status_name_ko
        ),
    ));
    out.push(row(
        "urgency",
        colorize(&q.urgency.to_string(), urgency_color(q.urgency)),
    ));
    // DEV-435: 고칠 때 `--base-version` 으로 돌려보낸다.
    if d.version > 0 {
        out.push(row("version", d.version.to_string()));
    }
    // 관계 요약 — 있는 것만. 부모는 slug, 나머지는 개수.
    //
    // 라벨 색은 `--full`(print_quest_detail)의 섹션 라벨과 **같은 팔레트**를 쓴다
    // (parent 초록 / sub 청록 / prereq 보라 / succ 주황). 요약과 전체에서 같은
    // 관계가 다른 색으로 보이면 눈이 다시 읽어야 한다.
    let mut rel: Vec<String> = Vec::new();
    if let Some(p) = &d.parent {
        rel.push(format!(
            "{} {}",
            colorize("parent", REL_COLOR_PARENT),
            colorize(&p.quest_id, &p.type_color)
        ));
    }
    if !d.children.is_empty() {
        rel.push(format!(
            "{} {}",
            colorize("children", REL_COLOR_SUB),
            d.children.len()
        ));
    }
    if !d.prerequisites.is_empty() {
        rel.push(format!(
            "{} {}",
            colorize("prereq", REL_COLOR_PREREQ),
            d.prerequisites.len()
        ));
    }
    if !d.successors.is_empty() {
        rel.push(format!(
            "{} {}",
            colorize("succ", REL_COLOR_SUCC),
            d.successors.len()
        ));
    }
    if !rel.is_empty() {
        out.push(row("relations", rel.join("  ·  ")));
    }
    // BUG-295: 첨부가 있으면 **요약에서도** 말한다. 여기서 안 보이면 붙여 둔 스펙·목업이
    // 없는 것처럼 일하게 된다(`--full` 을 늘 붙이지는 않는다).
    //
    // 후속(admin): 요약에서는 **개수만**. 이름·경로까지 늘어놓으면 세 줄짜리 요약이
    // 첨부 목록에 묻힌다 — 목록이 필요하면 `--full` 이나 `quest attach list` 가 있다.
    if !d.attachments.is_empty() {
        out.push(row("attachments", d.attachments.len().to_string()));
    }
    out
}

/// BUG-295: 첨부 목록 한 덩이. 없으면 아무것도 안 찍는다(빈 섹션을 만들지 않는다).
/// **전체 보기(`--full`)와 도서관·캠페인 상세에만** 쓴다 — 요약은 개수만 낸다.
fn print_attachments(list: &[openguild_core::models::quest::QuestAttachment], indent: &str) {
    for line in attachment_lines(list, indent) {
        println!("{line}");
    }
}

fn attachment_lines(
    list: &[openguild_core::models::quest::QuestAttachment],
    indent: &str,
) -> Vec<String> {
    if list.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!("{indent}attachments ({}):", list.len())];
    for a in list {
        out.push(format!("{indent}  - {}  ({})", a.name, a.path));
    }
    out
}

fn print_quest_detail(d: &QuestDetail, json: bool) {
    if json {
        println!("{}", json_str(d));
        return;
    }
    let q = &d.quest;
    // DEV-046: 헤더 quest_id 에 type.color.
    println!("{}  {}", colorize(&q.quest_id, &q.type_color), q.title);
    // status name 에 status.color.
    println!(
        "  status   : {} ({})",
        colorize(&q.status_name_en, &q.status_color),
        q.status_name_ko
    );
    // urgency 숫자에 urgency_color.
    println!(
        "  urgency  : {}",
        colorize(&q.urgency.to_string(), urgency_color(q.urgency))
    );
    // DEV-043: 기본 출력에 생성일 / 변경일 표시. (시각은 색 X — 정보)
    println!("  created  : {}", q.created_at);
    println!("  updated  : {}", q.updated_at);
    // DEV-435: 고칠 때 `--base-version` 으로 돌려보내면 그사이 바뀐 것을 덮지 않는다.
    if d.version > 0 {
        println!("  version  : {}", d.version);
    }
    // DEV-047: parent 표기 slug + 색 (이전엔 raw id 만 노출).
    // 섹션 라벨 색은 gui QuestBoard 의 다중-선택 하이라이트 팔레트와 일치
    // (parent=#7ee787 초록 / sub=#3dc9b0 청록 / pre=#a371f7 보라).
    if let Some(parent) = &d.parent {
        println!(
            "  {} : {} [{}] {}",
            colorize("parent", REL_COLOR_PARENT),
            colorize(&parent.quest_id, &parent.type_color),
            colorize(&parent.status_name_en, &parent.status_color),
            parent.title
        );
    } else if let Some(p) = q.parent_quest_id {
        // parent_quest_id 는 있는데 detail.parent 가 None — soft-deleted 부모 등 비정상 case 대비 fallback.
        println!(
            "  {} : id={p} {}",
            colorize("parent", REL_COLOR_PARENT),
            tf!("(불러올 수 없음)", "(could not be loaded)")
        );
    }
    if let Some(desc) = &q.description
        && !desc.is_empty()
    {
        println!("  description:");
        for line in desc.lines() {
            println!("    {line}");
        }
    }
    if !d.children.is_empty() {
        println!(
            "  {} ({}):",
            colorize("children", REL_COLOR_SUB),
            d.children.len()
        );
        for s in &d.children {
            println!(
                "    - {} [{}] {}",
                colorize(&s.quest_id, &s.type_color),
                colorize(&s.status_name_en, &s.status_color),
                s.title
            );
        }
    }
    if !d.prerequisites.is_empty() {
        println!(
            "  {} ({}):",
            colorize("prerequisites", REL_COLOR_PREREQ),
            d.prerequisites.len()
        );
        for p in &d.prerequisites {
            println!(
                "    - {} [{}] {}",
                colorize(&p.quest_id, &p.type_color),
                colorize(&p.status_name_en, &p.status_color),
                p.title
            );
        }
    }
    // DEV-291: 후속(successors) — 이 퀘스트를 선행으로 가지는 퀘스트들.
    //
    // 파생 전용이라 프론트매터에도 auto-block 에도 없어서, CLI 로는 **무엇이
    // 나를 선행으로 잡고 있는지 볼 방법이 아예 없었다**. BUG-165 로 GUI 에는
    // 반대방향 해제가 생겼지만 CLI 는 `quest prereq remove <후속> <자기>` 를
    // 쓰려 해도 그 <후속> 을 찾을 수가 없었다. QuestDetail 은 이미 채우고
    // 있었으므로 출력만 추가한다.
    //
    // 색은 선행(#a371f7 보라)과 짝이 되도록 주황 계열로 — 방향이 반대임을
    // 한눈에 구분.
    if !d.successors.is_empty() {
        println!(
            "  {} ({}):",
            colorize("successors", REL_COLOR_SUCC),
            d.successors.len()
        );
        for s in &d.successors {
            println!(
                "    - {} [{}] {}",
                colorize(&s.quest_id, &s.type_color),
                colorize(&s.status_name_en, &s.status_color),
                s.title
            );
        }
        // 반대방향 해제 힌트 — 이 명령을 찾기 어렵다는 게 DEV-291 의 출발점.
        println!(
            "    {}",
            tf!(
                "(해제: openguild quest prereq remove <후속> {})",
                "(detach: openguild quest prereq remove <successor> {})",
                q.quest_id
            )
        );
    }
    print_attachments(&d.attachments, "  ");
}

/// DEV-043: `quest show --field <name>` — 단일 필드 raw 값 출력 (pipe 친화).
/// 모르는 필드명이면 Err.
fn quest_field_value(d: &QuestDetail, field: &str) -> Result<String> {
    let q = &d.quest;
    let v = match field {
        "id" | "slug" => q.quest_id.clone(),
        "title" => q.title.clone(),
        "status" | "status_name_en" => q.status_name_en.clone(),
        "status_ko" | "status_name_ko" => q.status_name_ko.clone(),
        "status_slug" => {
            // DEV-042 의 slug 매핑은 QuestStatus 메타에 있음. 여기선 name_en →
            // slug 동일 규칙 (LOWER + space→_) 으로 간이 도출. 호출자가 정확한
            // slug 필요하면 statuses endpoint 별도 호출 권장.
            q.status_name_en.to_lowercase().replace([' ', '-'], "_")
        }
        "urgency" => q.urgency.to_string(),
        "description" | "body" => q.description.clone().unwrap_or_default(),
        "type" | "type_prefix" => q.type_prefix.clone(),
        // 내부 번호가 아니라 다른 명령에 그대로 넘길 수 있는 번호(DEV-012)를 낸다.
        "parent" => d
            .parent
            .as_ref()
            .map(|p| p.quest_id.clone())
            .unwrap_or_default(),
        "created_at" | "created" => q.created_at.clone(),
        "updated_at" | "updated" => q.updated_at.clone(),
        // DEV-291: 관계 slug 목록 — 스크립트로 반대방향 해제를 돌릴 수 있게
        // 한 줄에 하나씩(파이프 친화, 빈 관계면 빈 출력).
        "successors" => d
            .successors
            .iter()
            .map(|r| r.quest_id.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        "prerequisites" | "prereqs" => d
            .prerequisites
            .iter()
            .map(|r| r.quest_id.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        "children" => d
            .children
            .iter()
            .map(|r| r.quest_id.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        // DEV-435: `quest update --base-version` 에 넣을 번호.
        "version" => d.version.to_string(),
        other => {
            return Err(anyhow!(
                "unknown field '{other}'. available: id title status status_ko status_slug \
                 urgency description type parent children prerequisites successors \
                 created_at updated_at version"
            ));
        }
    };
    Ok(v)
}

// ─── DEV-177: 정비 명령 핸들러 (reindex 는 top-level + index rebuild 양쪽에서 재사용) ───

fn run_reindex_cmd(c: &Backend, json: bool) -> Result<()> {
    let report = c.reindex()?;
    if json {
        json_println!(serde_json::json!({
            "ok": true,
            "types": report.types_loaded,
            "statuses": report.statuses_loaded,
            "quests": report.quests_loaded,
            "dependencies": report.dependencies_loaded,
            "campaigns": report.campaigns_loaded,
            "comments": report.comments_loaded,
            "memos": report.memos_loaded,
            "tags": report.tags_loaded,
            "positions": report.positions_restored,
            "skipped": report.skipped.len(),
        }));
    } else {
        println!("{}", tf!("✓ index.db 재구축 완료", "✓ index.db rebuilt"));
        for line in report.summary_lines() {
            println!("  {line}");
        }
        if !report.skipped.is_empty() {
            println!();
            println!(
                "{}",
                tf!(
                    "⚠ {} 개 파일 skip 됨 (파싱 / 무결성 실패):",
                    "⚠ {} file(s) skipped (parse / integrity failure):",
                    report.skipped.len()
                )
            );
            for (path, reason) in &report.skipped {
                println!("  - {path}");
                println!("    → {reason}");
            }
        }
    }
    Ok(())
}

fn run_check_drift_cmd(c: &Backend, resync: bool, json: bool) -> Result<()> {
    let report = c.check_drift()?;
    if json {
        if resync && !report.is_clean() {
            c.reindex()?;
        }
        json_println!(serde_json::json!({
            "clean": report.is_clean(),
            "resynced": resync && !report.is_clean(),
            "report": report,
        }));
    } else if report.is_clean() {
        println!(
            "{}",
            tf!(
                "✓ index.db 가 파일과 일치 (drift 없음)",
                "✓ index.db matches files (no drift)"
            )
        );
    } else {
        println!("{}", tf!("⚠ drift 발견:", "⚠ drift found:"));
        let sections = [
            (
                tf!(
                    "파일은 있는데 index 에 없음",
                    "file exists but missing from index"
                ),
                &report.missing_in_index,
            ),
            (
                tf!("index 에 있는데 파일이 없음", "in index but file missing"),
                &report.stale_in_index,
            ),
            (
                tf!("파일 mtime > index.db mtime", "file mtime > index.db mtime"),
                &report.fresh_files,
            ),
            (
                tf!(
                    "댓글 · 메모 · 정의 파일이 더 새것",
                    "comment, memo or definition files are newer"
                ),
                &report.fresh_siblings,
            ),
        ];
        for (label, items) in sections {
            if !items.is_empty() {
                println!();
                println!("  {label} ({}):", items.len());
                for s in items {
                    println!("    - {s}");
                }
            }
        }
        println!();
        if resync {
            println!("{}", tf!("▸ reindex 실행 중...", "▸ running reindex..."));
            c.reindex()?;
            println!("{}", tf!("✓ resync 완료", "✓ resync complete"));
        } else {
            println!(
                "{}",
                tf!(
                    "(--resync 로 자동 reindex 가능)",
                    "(use --resync to auto-reindex)"
                )
            );
        }
    }
    Ok(())
}

/// DEV-434: 주인 없는 댓글 · 메모 · 첨부 파일. 붙이지는 않는다 — 옛 이름이 다른 문서에 다시 쓰였을 수 있다.
fn run_check_sidecars_cmd(c: &Backend, json: bool) -> Result<()> {
    let found = c.orphan_sidecars()?;
    if json {
        json_println!(serde_json::json!({ "ok": true, "orphans": found }));
        return Ok(());
    }
    if found.is_empty() {
        println!("{}", tf!("✓ 주인 없는 파일 없음", "✓ no orphaned files"));
        return Ok(());
    }
    println!(
        "{}",
        tf!(
            "주인 없는 파일 {}개 — 문서(`이름.md`)가 없어 화면에 안 보입니다:",
            "{} orphaned file(s) — their document (`name.md`) is missing, so they are not shown:",
            found.len()
        )
    );
    for f in &found {
        println!("  {f}");
    }
    println!();
    println!(
        "{}",
        tf!(
            "자동으로 붙이지 않습니다. 퀘스트 타입을 바꾼 적이 있다면 새 이름의 문서를 찾아\n(`openguild quest history <새 이름>` 에 옛 이름이 나옵니다) 파일 이름을 새 이름으로 바꾸세요.",
            "Not attached automatically. If a quest's type was changed, find its new name\n(`openguild quest history <new name>` shows the old one) and rename the file to match."
        )
    );
    Ok(())
}

fn run_check_counters_cmd(c: &Backend, fix: bool, json: bool) -> Result<()> {
    let report = c.check_counters(fix)?;
    if json {
        json_println!(serde_json::json!({
            "ok": true,
            "types_checked": report.file_report.types_checked,
            "file_issues": report.file_report.issues.len(),
            "sql_drift": report.sql_drift.len(),
            "fixed": fix,
        }));
    } else {
        println!("{}", tf!("✓ counter 검증 완료", "✓ counter check complete"));
        println!(
            "{}",
            tf!(
                "  검사된 type 수 : {}",
                "  types checked  : {}",
                report.file_report.types_checked
            )
        );
        println!(
            "{}",
            tf!(
                "  발견 이슈     : {} (file) + {} (SQL)",
                "  issues found   : {} (file) + {} (SQL)",
                report.file_report.issues.len(),
                report.sql_drift.len()
            )
        );
        for issue in &report.file_report.issues {
            println!();
            if issue.prefix == openguild_core::counter::CAMPAIGN_COUNTER {
                println!("  • campaign [file drift]:");
            } else {
                println!("  • type {} [file drift]:", issue.prefix);
            }
            println!(
                "{}",
                tf!(
                    "    저장된 last_number   : {}",
                    "    stored last_number   : {}",
                    issue.stored_last_number
                )
            );
            println!(
                "{}",
                tf!(
                    "    실제 가장 큰 번호    : {}",
                    "    actual max number    : {}",
                    issue.actual_max_number
                )
            );
            if fix {
                println!(
                    "{}",
                    tf!(
                        "    → {} 으로 보정됨 (file + SQL)",
                        "    → corrected to {} (file + SQL)",
                        issue.corrected_to
                    )
                );
            } else {
                println!(
                    "{}",
                    tf!(
                        "    (--fix 로 자동 보정 가능)",
                        "    (use --fix to auto-correct)"
                    )
                );
            }
        }
        for drift in &report.sql_drift {
            println!();
            println!("  • type {} [SQL drift]:", drift.prefix);
            println!("    file last_number     : {}", drift.file_last_number);
            println!("    SQL  last_number     : {}", drift.sql_last_number);
            if fix {
                println!(
                    "{}",
                    tf!(
                        "    → {} 으로 보정됨 (SQL ← file)",
                        "    → corrected to {} (SQL ← file)",
                        drift.synced_to
                    )
                );
            } else {
                println!(
                    "{}",
                    tf!(
                        "    (--fix 로 자동 보정 가능)",
                        "    (use --fix to auto-correct)"
                    )
                );
            }
        }
    }
    Ok(())
}

fn run_vacuum_cmd(c: &Backend, json: bool) -> Result<()> {
    let r = c.vacuum()?;
    if json {
        json_println!(serde_json::json!({
            "ok": true,
            "before_bytes": r.before_bytes,
            "after_bytes": r.after_bytes,
            "saved_bytes": r.saved(),
        }));
    } else {
        println!("{}", tf!("✓ VACUUM 완료", "✓ VACUUM complete"));
        println!("  before : {} bytes", r.before_bytes);
        println!("  after  : {} bytes", r.after_bytes);
        if r.saved() > 0 && r.before_bytes > 0 {
            println!(
                "  saved  : {} bytes ({:.1}%)",
                r.saved(),
                (r.saved() as f64 / r.before_bytes as f64) * 100.0
            );
        } else {
            println!(
                "{}",
                tf!(
                    "  saved  : 0 bytes (이미 dense)",
                    "  saved  : 0 bytes (already dense)"
                )
            );
        }
    }
    Ok(())
}

fn run_journal_tail_cmd(c: &Backend, count: i64, json: bool) -> Result<()> {
    let tail = c.journal_tail(count)?;
    match tail {
        None => {
            if json {
                json_println!(serde_json::json!({ "exists": false, "rows": [] }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "(journal.db 없음 — 아직 mutation 안 됐거나 snapshot 직후)",
                        "(no journal.db — no mutations yet, or just after a snapshot)"
                    )
                );
            }
        }
        Some(t) => {
            if json {
                json_println!(serde_json::json!({
                    "exists": true,
                    "total": t.total,
                    "rows": t.rows.iter().map(|o| serde_json::json!({
                        "id": o.id, "ts": o.ts, "op": o.op,
                        "args": o.args, "result": o.result,
                    })).collect::<Vec<_>>(),
                }));
            } else {
                println!(
                    "journal.db: {} row(s) total — showing last {}",
                    t.total,
                    t.rows.len()
                );
                println!();
                let trunc = |s: &str| -> String {
                    if s.chars().count() > 100 {
                        format!("{}…", s.chars().take(100).collect::<String>())
                    } else {
                        s.to_string()
                    }
                };
                for o in &t.rows {
                    println!("#{:>6}  {}  {}", o.id, o.ts, o.op);
                    println!("         args   : {}", trunc(&o.args));
                    if let Some(r) = &o.result {
                        println!("         result : {}", trunc(r));
                    }
                    println!();
                }
            }
        }
    }
    Ok(())
}

// ─────────────────────────── 명령 처리 ───────────────────────────

/// DEV-227 후속(BUG-110): `type`/`status` 는 canonical 단수형이라 sub 필수로
/// 바꿨는데, clap alias(`types`/`statuses`)는 같은 파싱 트리를 공유해 alias
/// 로 불러도 sub 필수가 그대로 적용됨 — 원래 alias 를 유지한 취지(기존
/// 스크립트가 bare `openguild types` 로 list 를 기대하던 관행 안 깨기)가
/// 무색해짐. clap 파싱 이후엔 어떤 이름(canonical/alias)으로 불렀는지 구분이
/// 안 되므로, raw argv 단계에서 legacy plural bare 호출만 `list` 를 끼워
/// 넣어 예전처럼 동작하게 한다. canonical `type`/`status` 는 여전히 sub 필수.
fn rewrite_legacy_plural_bare_invocation(args: Vec<String>) -> Vec<String> {
    const LEGACY_PLURALS: &[&str] = &["types", "statuses"];
    let mut i = 1; // args[0] = 실행 파일 경로.
    let cmd_idx = loop {
        let Some(a) = args.get(i) else { break None };
        if a == "--json" {
            i += 1;
        } else if a == "--remote" || a == "--guild" {
            i += 2; // flag + value
        } else if a.starts_with("--") {
            i += 1;
        } else {
            break Some(i);
        }
    };
    if let Some(idx) = cmd_idx
        && LEGACY_PLURALS.contains(&args[idx].as_str())
        && args.len() == idx + 1
    {
        let mut out = args;
        out.push("list".to_string());
        return out;
    }
    args
}

// ─────────────────── DEV-378: 플러그인 (CLI) ───────────────────

/// 길드를 연 뒤 이 컴포넌트에서 돌 것들을 꽂는다.
///
/// **비대화형에서는 동의를 못 물으므로 안 돈다**(admin 기본값). 스크립트나
/// CI 에서 조용히 남의 코드가 도는 것보다 안 도는 쪽이 낫다. 대신 왜 안
/// 돌았는지는 남긴다 — 아무 말 없이 안 도는 것이 제일 나쁘다.
fn install_plugins_for_cli(c: &Backend, json: bool) {
    let Backend::Local(l) = c else {
        // 원격 모드에서 도는 것은 서버 쪽 플러그인이다(scope: server).
        return;
    };
    let loaded = l.store.install_plugins(
        openguild_core::plugins::Scope::Cli,
        std::sync::Arc::new(openguild_core::plugins::delivery::Outbound::new()),
    );
    report_loaded(&loaded, json);
}

/// 적재 결과 중 사람이 알아야 할 것(못 읽은 정의, 아직 허용 안 한 플러그인)을 stderr 로.
fn report_loaded(loaded: &openguild_core::plugins::Loaded, json: bool) {
    if json {
        return; // 기계 출력 오염 방지
    }
    for (name, why) in &loaded.errors {
        eprintln!(
            "{}",
            tf!(
                "⚠ 플러그인 '{}' 를 못 읽었습니다: {}",
                "⚠ could not load plugin '{}': {}",
                name,
                why
            )
        );
    }
    if !loaded.needs_consent.is_empty() {
        eprintln!(
            "{}",
            tf!(
                "⚠ 아직 허용하지 않은 플러그인 {} 개 — 지금은 돌지 않습니다:",
                "⚠ {} plugin(s) not allowed yet — they are not running:",
                loaded.needs_consent.len()
            )
        );
        for p in &loaded.needs_consent {
            eprintln!(
                "  - {} ({})",
                p.def.name,
                openguild_core::plugins::summary::marks_line(
                    p,
                    openguild_core::plugins::Scope::Cli
                )
            );
        }
        eprintln!(
            "{}",
            tf!(
                "  `openguild plugin allow <이름>` 으로 내용을 확인하고 허용하세요.",
                "  Review and allow with `openguild plugin allow <name>`."
            )
        );
    }
}

// ─────────────────── DEV-489: 이벤트 (CLI) ───────────────────

/// 구독할 수 있는 이벤트 목록. 바뀐 일(`names::ALL`) 다음에 들어감 · 커스텀.
fn print_event_list(json: bool) {
    use openguild_core::events::names as ev;
    let names = ev::ALL;
    // DEV-405: 이벤트마다 대상 종류와 `with` 로 받을 수 있는 것 — 외우지 않고 여기서 본다.
    let with_of = |n: &str| {
        openguild_core::plugins::related::available_for(
            &[n.to_string()],
            openguild_core::events::Phase::Post,
        )
    };
    let custom = format!("{}{}", ev::CUSTOM_PREFIX, tf!("이름", "<name>"));
    if json {
        let mut all: Vec<&str> = names.to_vec();
        all.extend(ev::LIFECYCLE);
        let mut details: Vec<serde_json::Value> = names
            .iter()
            .map(|n| {
                serde_json::json!({
                    "name": n,
                    "subject": openguild_core::events::subject_kinds_of(n),
                    "pre": ev::emits_pre(n),
                    "with": with_of(n),
                })
            })
            .collect();
        for n in ev::LIFECYCLE {
            details.push(serde_json::json!({
                "name": n, "subject": [], "pre": false, "with": [],
                "fields": openguild_core::events::payload_roots_of(n),
            }));
        }
        json_println!(serde_json::json!({
            "events": all,
            "details": details,
            "custom": { "pattern": "custom.<name>", "fields": ["data"], "fire": "openguild event fire custom.<name>" },
        }));
        return;
    }
    for n in names {
        let pre = if ev::emits_pre(n) { "  (pre)" } else { "" };
        let with = with_of(n);
        if with.is_empty() {
            println!("{n}{pre}");
        } else {
            println!("{n}{pre}  with: {}", with.join(", "));
        }
    }
    println!(
        "{}",
        tf!(
            "-- {} 종. `quest.*` / `*.created` / `*` 와일드카드, `pre:` 접두사로 관찰 pre 구독.",
            "-- {} names. Wildcards `quest.*` / `*.created` / `*`; prefix `pre:` for observational pre.",
            names.len()
        )
    );
    println!();
    println!(
        "{}",
        tf!(
            "guild.entered  — 앱 · 웹이 길드에 들어갈 때마다(`e.via`: app / web). CLI 는 내지 않는다.",
            "guild.entered  — each time the app or the web UI enters the guild (`e.via`: app / web). The CLI does not raise it."
        )
    );
    println!(
        "{}",
        tf!(
            "{custom}  — 커스텀 이벤트. `openguild event fire {custom} [--data JSON]` 으로만 난다(`e.data`).",
            "{custom}  — a custom event. Raised only by `openguild event fire {custom} [--data JSON]` (`e.data`)."
        )
    );
    println!(
        "{}",
        tf!(
            "-- 이 둘은 바뀐 일이 아니라 `*` · `*.동사` 에 안 걸린다. 이름(`custom.*` 까지)으로 구독한다.",
            "-- These two are not changes: `*` and `*.verb` do not catch them. Subscribe by name (`custom.*` works)."
        )
    );
}

/// `event fire` 가 플러그인의 notify 를 모은다 — 끝난 뒤 표준 출력으로(에이전트가 읽게). `ask()` 는 터미널에.
#[derive(Default)]
struct CollectNotices(std::sync::Mutex<Vec<(String, String)>>);

impl openguild_core::plugins::guild::Notifier for CollectNotices {
    fn notify(&self, plugin: &str, text: &str) -> std::result::Result<(), String> {
        if let Ok(mut v) = self.0.lock() {
            v.push((plugin.to_string(), text.to_string()));
        }
        Ok(())
    }

    fn ask(
        &self,
        plugin: &str,
        text: &str,
        options: &openguild_core::plugins::guild::AskOptions,
        client: Option<&str>,
    ) -> std::result::Result<bool, String> {
        openguild_core::plugins::guild::Terminal.ask(plugin, text, options, client)
    }
}

fn handle_event(c: &Backend, json: bool, sub: EventCmd) -> Result<()> {
    let (name, data, timeout) = match sub {
        EventCmd::List => {
            print_event_list(json);
            return Ok(());
        }
        EventCmd::Fire {
            name,
            data,
            timeout,
        } => (name, data, timeout),
    };
    let data: serde_json::Value = match data {
        Some(d) => serde_json::from_str(&d)
            .with_context(|| tf!("--data 가 JSON 이 아닙니다: {d}", "--data is not JSON: {d}"))?,
        None => serde_json::Value::Null,
    };
    // (받았나, 다 끝났나, 알림 (플러그인, 글), 문제)
    let (listened, finished, notices, problems): (bool, bool, Vec<(String, String)>, Vec<String>) =
        match c {
            Backend::Local(l) => {
                let collect = std::sync::Arc::new(CollectNotices::default());
                let loaded = l.store.install_plugins_with(
                    openguild_core::plugins::Scope::Cli,
                    std::sync::Arc::new(openguild_core::plugins::delivery::Outbound::new()),
                    collect.clone(),
                );
                report_loaded(&loaded, json);
                let fired = openguild_core::events::fire::fire_custom(
                    &l.store,
                    &name,
                    data,
                    openguild_core::events::origin::current(),
                    std::time::Duration::from_secs(timeout),
                )?;
                let notices = collect.0.lock().map(|v| v.clone()).unwrap_or_default();
                (fired.listened, fired.finished, notices, fired.problems)
            }
            Backend::Http(h) => {
                // DEV-490: 서버가 그 줄들을 기다린 뒤 알림을 돌려준다 — 기다리는 시간보다 넉넉히 받는다.
                let r: serde_json::Value = h.post_waiting(
                    "/api/events/fire",
                    &serde_json::json!({ "name": name, "data": data, "timeout": timeout }),
                    std::time::Duration::from_secs(timeout + 15),
                )?;
                let notices = r["notices"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|n| {
                                (
                                    n["plugin"].as_str().unwrap_or_default().to_string(),
                                    n["text"].as_str().unwrap_or_default().to_string(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let problems = r["problems"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|p| p.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                (
                    r["listened"] == true,
                    r["finished"] == true,
                    notices,
                    problems,
                )
            }
        };
    if json {
        json_println!(serde_json::json!({
            "event": name,
            "listened": listened,
            "finished": finished,
            "notices": notices.iter().map(|(p, t)| serde_json::json!({ "plugin": p, "text": t })).collect::<Vec<_>>(),
            "problems": problems,
        }));
    } else {
        for (p, t) in &notices {
            println!("{p}: {t}");
        }
        if !listened {
            eprintln!(
                "{}",
                tf!(
                    "아무 플러그인도 `{name}` 을 받지 않았습니다 — 구독(`post = [\"{name}\"]`)과 허용(`openguild plugin list`)을 확인하세요.",
                    "No plugin took `{name}` — check the subscription (`post = [\"{name}\"]`) and consent (`openguild plugin list`)."
                )
            );
        }
        for p in &problems {
            eprintln!("⚠ {p}");
        }
        if !finished {
            eprintln!(
                "{}",
                tf!(
                    "⚠ {timeout}초 안에 다 끝나지 않았습니다 — 남은 줄은 버립니다.",
                    "⚠ not finished within {timeout}s — the rest is dropped."
                )
            );
        }
    }
    if !problems.is_empty() || !finished {
        std::process::exit(1);
    }
    Ok(())
}

/// DEV-411: 검사 결과를 찍고, 오류가 하나라도 있으면 **0 이 아닌 값으로 끝난다** — 스크립트와
/// 에이전트가 성공/실패로 읽을 수 있어야 한다.
fn print_check(reports: &[openguild_core::plugins::check::Report], json: bool) -> Result<()> {
    if json {
        json_println!(serde_json::json!({
            "ok": reports.iter().all(|r| r.ok()),
            "plugins": reports,
        }));
    } else if reports.is_empty() {
        println!(
            "{}",
            tf!("(검사할 플러그인이 없습니다)", "(no plugins to check)")
        );
    } else {
        for r in reports {
            println!("{} {}  {}", if r.ok() { "✓" } else { "✗" }, r.name, r.dir);
            for line in &r.lines {
                println!("    {line}");
            }
            for w in &r.warnings {
                println!("    ! {w}");
            }
            for e in &r.errors {
                println!("    ✗ {e}");
            }
        }
    }
    if reports.iter().any(|r| !r.ok()) {
        std::process::exit(1);
    }
    Ok(())
}

/// DEV-412: 폴더 하나를 적재해 시험을 돌린다 — 길드 없이(동의도 안 본다).
fn run_plugin_tests(
    dir: &std::path::Path,
    guild: Option<&std::path::Path>,
) -> std::result::Result<Vec<openguild_core::plugins::testing::TestResult>, String> {
    let def = openguild_core::plugins::read_def(&dir.join(openguild_core::plugins::MANIFEST))
        .map_err(|e| e.to_string())?;
    let (compiled, script_src, imports) =
        openguild_core::plugins::compile_script_at(dir, &def).map_err(|e| e.to_string())?;
    if let Some(s) = &compiled {
        s.set_guild(guild.unwrap_or(dir));
    }
    let p = openguild_core::plugins::Plugin {
        def,
        imports,
        dir: dir.to_path_buf(),
        guild_root: guild.unwrap_or(dir).to_path_buf(),
        compiled,
        script_src,
        folder: Default::default(),
        source: None,
        runtime: None,
    };
    openguild_core::plugins::testing::run_tests(&p)
}

/// 시험 결과를 찍는다. 실패가 하나라도 있으면 **0 이 아닌 값으로 끝난다**.
fn print_tests(
    all: &[(
        std::path::PathBuf,
        std::result::Result<Vec<openguild_core::plugins::testing::TestResult>, String>,
    )],
    json: bool,
) -> Result<()> {
    let bad = |r: &std::result::Result<
        Vec<openguild_core::plugins::testing::TestResult>,
        String,
    >| match r {
        Err(_) => true,
        Ok(t) => t.iter().any(|t| t.failure.is_some()),
    };
    if json {
        json_println!(serde_json::json!({
            "ok": !all.iter().any(|(_, r)| bad(r)),
            "plugins": all.iter().map(|(dir, r)| match r {
                Ok(tests) => serde_json::json!({ "dir": dir.display().to_string(), "tests": tests }),
                Err(e) => serde_json::json!({ "dir": dir.display().to_string(), "error": e }),
            }).collect::<Vec<_>>(),
        }));
    } else {
        let mut ran = 0;
        for (dir, r) in all {
            match r {
                Err(e) => println!("✗ {}  {e}", dir.display()),
                Ok(tests) => {
                    if tests.is_empty() {
                        continue;
                    }
                    println!("{}", dir.display());
                    for t in tests {
                        ran += 1;
                        match &t.failure {
                            None => println!("  ✓ {}", t.name),
                            Some(why) => println!("  ✗ {}  {why}", t.name),
                        }
                    }
                }
            }
        }
        if ran == 0 && !all.iter().any(|(_, r)| r.is_err()) {
            println!(
                "{}",
                tf!(
                    "(시험이 없습니다 — 플러그인 폴더에 `이름.test.rhai` 를 만들고 `fn test_...()` 를 적으세요)",
                    "(no tests — add `name.test.rhai` to the plugin folder with `fn test_...()` functions)"
                )
            );
        }
    }
    if all.iter().any(|(_, r)| bad(r)) {
        std::process::exit(1);
    }
    Ok(())
}

fn handle_plugin(c: &Backend, json: bool, sub: PluginCmd) -> Result<()> {
    use openguild_core::plugins::{MANIFEST, Scope, consent, load_all};

    if let PluginCmd::Events = sub {
        // DEV-489: `event list` 로 옮겼다 — 0.7.0 에서 없앤다.
        eprintln!(
            "{}",
            tf!(
                "⚠ `openguild plugin events` 는 곧 없어집니다(0.7.0) — `openguild event list` 를 쓰세요.",
                "⚠ `openguild plugin events` is deprecated and goes away in 0.7.0 — use `openguild event list`."
            )
        );
        print_event_list(json);
        return Ok(());
    }

    // DEV-394: 도는 서버가 플러그인을 다시 읽는다. CLI 자신은 실행마다 새로 읽으므로 로컬에서는
    // 할 일이 없다 — 조용히 넘기지 않고 그 사실을 말한다.
    if let PluginCmd::Reload = sub {
        let Backend::Http(h) = c else {
            println!(
                "{}",
                tf!(
                    "CLI 는 실행할 때마다 플러그인을 새로 읽습니다 — 다시 읽을 것이 없습니다. 도는 서버에는 `--remote <주소>` 로, 데스크톱 앱은 관리 → 플러그인 의 [다시 읽기] 로.",
                    "The CLI reads plugins afresh on every run — nothing to reload. For a running server use `--remote <url>`; in the desktop app, Admin → Plugins → [Reload]."
                )
            );
            return Ok(());
        };
        let st: serde_json::Value = h.post("/api/plugins/reload", &serde_json::json!({}))?;
        if json {
            json_println!(st);
            return Ok(());
        }
        let list = st["plugins"].as_array().cloned().unwrap_or_default();
        let pick = |f: &dyn Fn(&serde_json::Value) -> bool| -> Vec<String> {
            list.iter()
                .filter(|p| f(p))
                .filter_map(|p| p["name"].as_str().map(str::to_string))
                .collect()
        };
        let running = pick(&|p| p["granted"] == true && p["runs_here"] == true);
        let pending = pick(&|p| p["granted"] != true);
        println!(
            "{}",
            tf!(
                "✓ 서버가 플러그인을 다시 읽었습니다 — 도는 것 {}개: {}",
                "✓ the server reloaded its plugins — {} running: {}",
                running.len(),
                running.join(", ")
            )
        );
        if !pending.is_empty() {
            println!(
                "{}",
                tf!(
                    "  동의 대기(안 돎): {} — 서버 기계에서 `openguild plugin allow <이름>`",
                    "  awaiting consent (not running): {} — `openguild plugin allow <name>` on the server's machine",
                    pending.join(", ")
                )
            );
        }
        for e in st["errors"].as_array().cloned().unwrap_or_default() {
            println!(
                "  ✗ {} — {}",
                e[0].as_str().unwrap_or(""),
                e[1].as_str().unwrap_or("")
            );
        }
        return Ok(());
    }

    // DEV-411: 편집기 스키마는 길드가 없어도 낸다 — 플러그인을 쓰는 자리가 꼭 길드 안은 아니다.
    if let PluginCmd::Schema { out } = &sub {
        let text = openguild_core::plugins::schema::schema_text();
        match out {
            Some(path) => {
                std::fs::write(path, format!("{text}\n"))?;
                println!(
                    "{}",
                    tf!(
                        "✓ 스키마를 적었습니다: {} — plugin.toml 첫 줄에 `#:schema <이 파일까지의 상대 경로>` 를 적으면 편집기가 집어 듭니다.",
                        "✓ wrote the schema: {} — put `#:schema <relative path to it>` on the first line of plugin.toml and your editor will pick it up.",
                        path
                    )
                );
            }
            None => println!("{text}"),
        }
        return Ok(());
    }
    // 폴더를 지목했으면 길드도 필요 없다 — 에이전트가 만든 폴더를 그 자리에서 본다.
    if let PluginCmd::Check { path: Some(path) } = &sub {
        let r = openguild_core::plugins::check::check_dir(std::path::Path::new(path), None);
        return print_check(&[r], json);
    }
    if let PluginCmd::Test { path: Some(path) } = &sub {
        let dir = std::path::Path::new(path);
        return print_tests(&[(dir.to_path_buf(), run_plugin_tests(dir, None))], json);
    }

    let Backend::Local(l) = c else {
        return Err(anyhow!(tf!(
            "플러그인 관리는 로컬 길드에서만 가능합니다 — 동의는 이 기계에 남습니다(--remote 불가).",
            "Plugin management works only on a local guild — consent is stored on this machine (not with --remote)."
        )));
    };
    let root = &l.guild_path;
    let loaded = load_all(root);

    match sub {
        PluginCmd::Events | PluginCmd::Reload | PluginCmd::Schema { .. } => {
            unreachable!("handled above")
        }
        PluginCmd::Check { path: _ } => {
            // 폴더를 안 줬을 때 — 이 길드가 읽는 것 전부.
            return print_check(&openguild_core::plugins::check::check_guild(root), json);
        }
        PluginCmd::Test { path: _ } => {
            // 동의 여부와 상관없이 시험한다 — 시험은 아무것도 내보내지 않는다.
            let every: Vec<_> = loaded
                .active
                .iter()
                .chain(loaded.needs_consent.iter())
                .map(|p| {
                    (
                        p.dir.clone(),
                        openguild_core::plugins::testing::run_tests(p).map_err(|e| e.to_string()),
                    )
                })
                .collect();
            return print_tests(&every, json);
        }
        PluginCmd::Source { sub } => {
            use openguild_core::plugins::sources;
            match sub {
                PluginSourceCmd::Add { path, name } => {
                    let chosen = Backend::map_err(sources::add_source(
                        root,
                        std::path::Path::new(&path),
                        name.as_deref(),
                    ))?;
                    let found = sources::list()
                        .into_iter()
                        .find(|s| s.name == chosen)
                        .map(|s| s.plugins.len())
                        .unwrap_or(0);
                    if json {
                        json_println!(
                            serde_json::json!({ "ok": true, "source": chosen, "plugins": found })
                        );
                    } else {
                        println!(
                            "{}",
                            tf!(
                                "✓ 소스 등록: {} (플러그인 {}개) — `openguild plugin available` 로 보고 `plugin add <이름>` 으로 씁니다",
                                "✓ source added: {} ({} plugins) — see `openguild plugin available`, then `plugin add <name>`",
                                chosen,
                                found
                            )
                        );
                    }
                }
                PluginSourceCmd::List => {
                    let list = sources::list();
                    if json {
                        json_println!(serde_json::json!({
                            "sources": list.iter().map(|s| serde_json::json!({
                                "name": s.name,
                                "path": s.path.display().to_string(),
                                "plugins": s.plugins.iter().map(|p| &p.name).collect::<Vec<_>>(),
                                "problem": s.problem,
                            })).collect::<Vec<_>>()
                        }));
                        return Ok(());
                    }
                    if list.is_empty() {
                        println!(
                            "{}",
                            tf!(
                                "(등록된 소스 없음 — `openguild plugin source add <폴더>`)",
                                "(no sources — `openguild plugin source add <folder>`)"
                            )
                        );
                        return Ok(());
                    }
                    for s in list {
                        match &s.problem {
                            Some(why) => println!("✗ {}  {}  {why}", s.name, s.path.display()),
                            None => println!(
                                "  {}  {}  ({})",
                                s.name,
                                s.path.display(),
                                s.plugins.len()
                            ),
                        }
                    }
                }
                PluginSourceCmd::Remove { name } => {
                    Backend::map_err(sources::remove_source(&name))?;
                    if json {
                        json_println!(serde_json::json!({ "ok": true, "removed": name }));
                    } else {
                        println!(
                            "{}",
                            tf!(
                                "✓ 소스 해제: {} — 그 소스에서 쓰던 것도 빠졌습니다(파일은 그대로)",
                                "✓ source removed: {} — anything used from it left too (files untouched)",
                                name
                            )
                        );
                    }
                }
            }
        }
        PluginCmd::Available => {
            use openguild_core::plugins::sources;
            let used = sources::used_in(root);
            let list = sources::list();
            if json {
                json_println!(serde_json::json!({
                    "available": list.iter().flat_map(|s| s.plugins.iter().map(|p| {
                        serde_json::json!({
                            "name": p.name,
                            "folder": p.folder,
                            "source": s.name,
                            "dir": p.path.display().to_string(),
                            "used": used.iter().any(|u| u.source == s.name && u.folder == p.folder),
                        })
                    })).collect::<Vec<_>>()
                }));
                return Ok(());
            }
            let mut any = false;
            for s in &list {
                for p in &s.plugins {
                    any = true;
                    let in_use = used
                        .iter()
                        .any(|u| u.source == s.name && u.folder == p.folder);
                    println!("{} {}@{}", if in_use { "✓" } else { "·" }, p.name, s.name);
                }
            }
            if !any {
                println!(
                    "{}",
                    tf!(
                        "(소스에 플러그인이 없습니다 — `openguild plugin source add <폴더>`)",
                        "(no plugins in any source — `openguild plugin source add <folder>`)"
                    )
                );
            }
        }
        PluginCmd::Add { target } => {
            use openguild_core::plugins::sources;
            // 폴더 경로를 주면 소스 등록까지 한 번에 — 하나짜리 플러그인을 붙이는 흔한 경우다.
            // DEV-400: "하나면 쓰고 여럿이면 고르게" 는 데스크톱 화면과 같은 판단이라 코어가 갖는다.
            // BUG-325: **경로처럼 생겼는데 없는 폴더**는 "소스에 없는 플러그인" 이 아니다.
            // 아래 이름 갈래로 떨어지면 엉뚱한 안내(`plugin available` 로 확인하세요)를 받는다.
            let looks_like_path = target.contains(std::path::MAIN_SEPARATOR)
                || target.contains('/')
                || target.starts_with('.')
                || target.starts_with('~');
            if looks_like_path && !std::path::Path::new(&target).is_dir() {
                return Err(anyhow::anyhow!(tf!(
                    "그런 폴더가 없습니다: {}",
                    "no such folder: {}",
                    target
                )));
            }
            let (source, folder) = if std::path::Path::new(&target).is_dir() {
                let dir = std::path::Path::new(&target);
                match Backend::map_err(sources::add_folder(root, dir))? {
                    sources::AddOutcome::Used { source, folder, .. } => (source, folder),
                    sources::AddOutcome::Registered { source, plugins } => {
                        // 여러 개면 무엇을 쓸지 사람이 고른다 — 통째로 켜지 않는다.
                        if json {
                            json_println!(serde_json::json!({
                                "ok": true, "source": source, "plugins": plugins, "added": null
                            }));
                        } else {
                            println!(
                                "{}",
                                tf!(
                                    "✓ 소스 등록: {} (플러그인 {}개) — `openguild plugin add <이름>` 으로 고르세요",
                                    "✓ source added: {} ({} plugins) — pick with `openguild plugin add <name>`",
                                    source,
                                    plugins
                                )
                            );
                        }
                        return Ok(());
                    }
                }
            } else if let Some((name, src)) = target.split_once('@') {
                // `이름@소스` — 그 소스 안에서 이름으로 찾는다(폴더 이름과 다를 수 있다).
                let folder = sources::find_by_name(name)
                    .into_iter()
                    .find(|(s, _)| s == src)
                    .map(|(_, f)| f)
                    .ok_or_else(|| {
                        anyhow!(tf!(
                            "소스 {}에 없는 플러그인입니다: {}",
                            "not in source {}: {}",
                            src,
                            name
                        ))
                    })?;
                (src.to_string(), folder)
            } else {
                // 이름만 주면 소스들에서 찾는다. 여럿이면 `@소스` 로 고르게 한다.
                let hits = sources::find_by_name(&target);
                match hits.len() {
                    0 => {
                        return Err(anyhow!(tf!(
                            "소스에 없는 플러그인입니다: {} (`openguild plugin available` 로 확인)",
                            "not in any source: {} (see `openguild plugin available`)",
                            target
                        )));
                    }
                    1 => hits[0].clone(),
                    _ => {
                        return Err(anyhow!(tf!(
                            "여러 소스에 같은 이름이 있습니다: {} — `{}@소스` 로 지정하세요",
                            "several sources offer that name: {} — say `{}@source`",
                            target,
                            target
                        )));
                    }
                }
            };
            Backend::map_err(sources::use_plugin(root, &source, &folder))?;
            // 사람이 부르는 이름은 폴더가 아니라 정의의 `name` 이다 — 안내도 그 이름으로.
            let name = sources::list()
                .into_iter()
                .find(|s| s.name == source)
                .and_then(|s| s.plugins.into_iter().find(|p| p.folder == folder))
                .map(|p| p.name)
                .unwrap_or_else(|| folder.clone());
            if json {
                json_println!(serde_json::json!({
                    "ok": true, "added": name, "folder": folder, "source": source
                }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 이 길드에서 씁니다: {}@{} — 돌리려면 `openguild plugin allow {}` 가 필요합니다",
                        "✓ in use in this guild: {}@{} — run `openguild plugin allow {}` to actually run it",
                        name,
                        source,
                        name
                    )
                );
            }
        }
        PluginCmd::Remove { name } => {
            Backend::map_err(openguild_core::plugins::sources::stop_using(root, &name))?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "removed": name }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 이 길드에서 안 씁니다: {} (파일은 그대로)",
                        "✓ no longer used in this guild: {} (files untouched)",
                        name
                    )
                );
            }
        }
        PluginCmd::List => {
            if json {
                json_println!(serde_json::json!({
                    "active": loaded.active.iter().map(|p| serde_json::json!({
                        "name": p.def.name,
                        "description": p.def.description,
                        "on": p.def.subscriptions(),
                        "scope": p.def.scope,
                        // DEV-403: 한 플러그인이 여러 동작과 여러 줄을 갖는다.
                        "actions": p.def.all_actions().iter()
                            .map(|(n, a)| serde_json::json!({ "name": n, "kind": a.kind() }))
                            .collect::<Vec<_>>(),
                        "handlers": p.def.handlers.iter().enumerate()
                            .map(|(i, h)| h.label(i))
                            .collect::<Vec<_>>(),
                        "scripts": p.def.scripts,
                        // DEV-399: 길드 것과 소스 것이 한 목록에 섞인다 — 출처를 싣는다.
                        "source": p.source,
                        "dir": p.dir.display().to_string(),
                        // 조회 명령이므로 **경로만** 만든다 — 목록을 보는 것만으로
                        // 폴더가 생기면 안 된다.
                        "data_dir": p.def.has_run()
                            .then(|| openguild_core::plugins::data_dir_path(&p.guild_root, &p.def.name)
                                .ok().map(|d| d.display().to_string()))
                            .flatten(),
                    })).collect::<Vec<_>>(),
                    // REQ-020: 예전엔 이름만 실었다. 설명이 제일 필요한 쪽이
                    // **아직 동의 안 한** 플러그인이라, 여기만 이름뿐이면
                    // 정작 판단할 때 설명이 없다.
                    "needs_consent": loaded.needs_consent.iter().map(|p| serde_json::json!({
                        "name": p.def.name,
                        "description": p.def.description,
                    })).collect::<Vec<_>>(),
                    "errors": loaded.errors.iter()
                        .map(|(n, e)| serde_json::json!({ "name": n, "error": e }))
                        .collect::<Vec<_>>(),
                }));
                return Ok(());
            }
            if loaded.active.is_empty()
                && loaded.needs_consent.is_empty()
                && loaded.errors.is_empty()
            {
                println!(
                    "{}",
                    tf!(
                        "(플러그인 없음 — .guild/plugins/{{이름}}/plugin.toml 로 정의합니다)",
                        "(no plugins — define one at .guild/plugins/{{name}}/plugin.toml)"
                    )
                );
                return Ok(());
            }
            // DEV-410: 예전엔 `이벤트 → post,run` 한 줄이었다. 이제는 줄마다 조건·함수가
            // 달라서 그 한 줄이 "quest.status_changed → " 처럼 오른쪽이 비기도 했다.
            // 머리줄은 **가장 센 것**을, 그 아래는 줄 하나씩을 적는다.
            let describe = |p: &openguild_core::plugins::Plugin| {
                if let Some(d) = &p.def.description {
                    println!("    {d}");
                }
                for (i, line) in openguild_core::plugins::summary::handler_lines(p, Scope::Cli)
                    .iter()
                    .enumerate()
                {
                    println!("    {}. {line}", i + 1);
                }
            };
            // BUG-326: **자리를 맞춘다.** 이름 길이가 제각각이라 한 줄로 이어 붙이면
            // 눈이 세로로 못 내려간다(admin: `--json` 이 더 보기 좋다). 상태는 맨 앞
            // 기호 하나로 — 괄호로 뒤에 붙이면 줄마다 끝나는 자리가 달라진다.
            //
            //   ✓ 돈다   · 동의 대기   ✗ 정의 오류
            let rows: Vec<(char, &_)> = loaded
                .active
                .iter()
                .map(|p| ('✓', p))
                .chain(loaded.needs_consent.iter().map(|p| ('·', p)))
                .collect();
            let cells: Vec<_> = rows
                .iter()
                .map(|(_, p)| openguild_core::plugins::summary::list_row(p, Scope::Cli))
                .collect();
            // BUG-326: 폭은 글자 수가 아니라 터미널 칸 수로 센다 — `pad_to_width` 주석 참고.
            // 같은 문제가 `render_table` 에도 있다 — [[BUG-353]].
            let width = |f: fn(&openguild_core::plugins::summary::ListRow) -> &String| {
                max_width(cells.iter().map(|r| f(r).as_str()))
            };
            let (w_name, w_scope) = (width(|r| &r.name), width(|r| &r.scope));
            let pad = pad_to_width;
            // 기호만 있고 설명이 없으면 `·` 가 무슨 뜻인지 모른다 — 있을 때만 한 줄.
            if !loaded.needs_consent.is_empty() {
                println!(
                    "{}",
                    tf!(
                        "✓ 돎   · 동의 대기(안 돎) — `openguild plugin allow <이름>`",
                        "✓ running   · awaiting consent (not running) — `openguild plugin allow <name>`"
                    )
                );
            }
            for ((mark, p), r) in rows.iter().zip(&cells) {
                println!(
                    "{mark} {}  {}  {}{}",
                    pad(&r.name, w_name),
                    pad(&r.scope, w_scope),
                    r.marks,
                    // DEV-399: 길드 밖에서 온 것은 어디서 왔는지 보여야 한다.
                    p.source
                        .as_deref()
                        .map(|s| format!("  ({s})"))
                        .unwrap_or_default()
                );
                // REQ-020: 설명은 다음 줄에 들여쓴다.
                describe(p);
            }
            for (name, why) in &loaded.errors {
                println!("✗ {name}  {why}");
            }
        }
        PluginCmd::Allow {
            name: None,
            all: _,
            yes,
        } => {
            let every: Vec<_> = loaded
                .active
                .iter()
                .chain(loaded.needs_consent.iter())
                .collect();
            if !yes {
                // **보지 않은 것에 동의할 수는 없다.** DEV-410: 예전엔 동작 JSON 을 그대로 찍었다.
                // 여럿을 한 번에 볼 때 필요한 것은 "가장 센 것" 이다 — 막을 수 있나, 길드에
                // 무엇을 시키나, 어디로 나가나.
                for p in &every {
                    println!(
                        "{}",
                        openguild_core::plugins::summary::one_liner(p, Scope::Cli)
                    );
                }
                println!(
                    "\n{}",
                    tf!(
                        "위 {} 개를 이 기계에서 돌리는 데 동의하면 `--yes` 를 붙여 다시 실행하세요. 하나씩 보려면 `openguild plugin allow <이름>`.",
                        "If you consent to running the {} above on this machine, re-run with `--yes`. To inspect one: `openguild plugin allow <name>`.",
                        every.len()
                    )
                );
                return Ok(());
            }
            Backend::map_err(consent::grant_all(root, &every))?;
            let names: Vec<&str> = every.iter().map(|p| p.def.name.as_str()).collect();
            if json {
                json_println!(serde_json::json!({ "ok": true, "allowed": names }));
            } else {
                println!(
                    "{}",
                    tf!("✓ 전체 허용: {}", "✓ allowed all: {}", names.join(", "))
                );
            }
        }
        PluginCmd::Allow {
            name: Some(name),
            all: _,
            yes,
        } => {
            let all: Vec<_> = loaded
                .active
                .iter()
                .chain(loaded.needs_consent.iter())
                .collect();
            let Some(p) = all.into_iter().find(|p| p.def.name == name) else {
                return Err(anyhow!(tf!(
                    "그런 플러그인 없음: {} (`openguild plugin list` 로 확인)",
                    "no such plugin: {} (check with `openguild plugin list`)",
                    name
                )));
            };
            if !yes {
                // **보지 않은 것에 동의할 수는 없다.** DEV-410: 먼저 사람 말 요약을 보이고,
                // 그 아래에 정의 원문과 스크립트를 그대로 둔다 — 요약은 읽기 위한 것이고
                // 원문은 확인하기 위한 것이라, 둘 중 하나만 있으면 한쪽이 아쉽다.
                for line in openguild_core::plugins::summary::consent_lines(p, Scope::Cli) {
                    println!("{line}");
                }
                println!("\n--- {MANIFEST} ---");
                println!("{}", openguild_core::plugins::def_to_toml(&p.def));
                if let Some(src) = &p.script_src {
                    println!("\n--- {} ---", p.def.scripts.join(", "));
                    println!("{src}");
                }
                println!(
                    "\n{}",
                    tf!(
                        "위 내용을 이 기계에서 돌리는 데 동의하면 `--yes` 를 붙여 다시 실행하세요.",
                        "If you consent to running the above on this machine, re-run with `--yes`."
                    )
                );
                return Ok(());
            }
            Backend::map_err(consent::grant(root, p))?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "allowed": name }));
            } else {
                println!("{}", tf!("✓ 허용: {}", "✓ allowed: {}", name));
            }
        }
        PluginCmd::Revoke { name, all: _ } => {
            // BUG-288: 자동 허용 중에도 철회가 먹는다(철회가 판정에서 앞선다). 예전의
            // "통째 신뢰 중이라 여전히 돕니다" 경고는 이제 사실이 아니다.
            let single = name.is_some();
            let names: Vec<String> = match name {
                Some(n) => vec![n],
                None => loaded
                    .active
                    .iter()
                    .chain(loaded.needs_consent.iter())
                    .map(|p| p.def.name.clone())
                    .collect(),
            };
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            Backend::map_err(consent::revoke_all(root, &refs))?;
            if json {
                // 이름 하나일 때는 예전 모양(문자열) 그대로 — 파싱하는 스크립트를 안 깬다.
                let revoked = if single {
                    serde_json::json!(names[0])
                } else {
                    serde_json::json!(names)
                };
                json_println!(serde_json::json!({ "ok": true, "revoked": revoked }));
            } else {
                println!("{}", tf!("✓ 철회: {}", "✓ revoked: {}", names.join(", ")));
            }
        }
        // REQ-021 ── 설정값 ────────────────────────────────
        PluginCmd::Config { name } => {
            let all: Vec<_> = loaded
                .active
                .iter()
                .chain(loaded.needs_consent.iter())
                .collect();
            let Some(p) = all.into_iter().find(|p| p.def.name == name) else {
                return Err(anyhow!(tf!(
                    "그런 플러그인 없음: {} (`openguild plugin list` 로 확인)",
                    "no such plugin: {} (check with `openguild plugin list`)",
                    name
                )));
            };
            let resolved = openguild_core::plugins::values::resolve(root, &p.def);
            if json {
                json_println!(serde_json::json!({
                    "name": p.def.name,
                    "inputs": p.def.effective_inputs().iter().map(|i| {
                        let r = resolved.get(&i.key);
                        serde_json::json!({
                            "key": i.key,
                            "label": i.label(),
                            "type": i.input_type,
                            "secret": i.secret,
                            "source": r.map(|r| r.source),
                            // 비밀은 값을 안 싣는다 — `--json` 을 파이프로
                            // 넘기면 로그에 남는다.
                            "value": (!i.secret).then(|| r.and_then(|r| r.value.clone())).flatten(),
                            "has_value": r.is_some_and(|r| r.value.is_some()),
                        })
                    }).collect::<Vec<_>>(),
                }));
                return Ok(());
            }
            let effective = p.def.effective_inputs();
            if effective.is_empty() {
                println!(
                    "{}",
                    tf!(
                        "(이 플러그인은 설정값이 없습니다)",
                        "(this plugin declares no settings)"
                    )
                );
                return Ok(());
            }
            // DEV-464: 동작 · 댓글 명령이 쓰는 값은 비어 있으면 정말 못 돈다 — 그것만 그렇게 말한다(화면과 같은 판단).
            let required = p.def.required_keys();
            for i in &effective {
                let r = resolved.get(&i.key);
                let shown = match r.map(|r| (r.source, r.as_str())) {
                    // BUG-330: 안 채웠다고 **못 도는 것이 아니다.** 대부분은 비워 두면
                    // 기본대로 도는 선택 값이다(예: 비우면 데이터 폴더에 쌓는다). 예전에는
                    // 전부 "이 플러그인은 못 돕니다" 라고 적어 겁만 줬다. 안 채웠다는
                    // 사실만 말하고, 정말 있어야 하는 값인지는 정의가 안다.
                    Some((openguild_core::plugins::values::Source::Missing, _)) | None
                        if required.contains(&i.key) =>
                    {
                        tf!("(안 채움 — 있어야 돕니다)", "(unset — required to run)")
                    }
                    Some((openguild_core::plugins::values::Source::Missing, _)) | None => {
                        tf!("(안 채움)", "(unset)")
                    }
                    Some((src, v)) => {
                        let val = if i.secret {
                            tf!("(설정됨)", "(set)").to_string()
                        } else {
                            v.unwrap_or_default()
                        };
                        let from = match src {
                            openguild_core::plugins::values::Source::Stored => {
                                tf!("저장됨", "stored")
                            }
                            openguild_core::plugins::values::Source::Env => {
                                tf!("환경변수", "environment")
                            }
                            _ => tf!("기본값", "default"),
                        };
                        format!("{val}  [{from}]")
                    }
                };
                println!("{:<24} {}  {}", i.key, i.label(), shown);
            }
        }
        PluginCmd::Set { name, key } => {
            // **stdin 으로 받는다.** 인자로 받으면 토큰이 셸 히스토리와 `ps` 에
            // 그대로 남는다 — 그러라고 만든 명령이 아니다.
            use std::io::Read as _;
            let mut raw = String::new();
            std::io::stdin().read_to_string(&mut raw)?;
            let raw = raw.trim_end_matches(['\n', '\r']);
            if raw.is_empty() {
                return Err(anyhow!(tf!(
                    "값이 비었습니다 — stdin 으로 넘기세요: `echo -n <값> | openguild plugin set {} {}`",
                    "empty value — pipe it in: `echo -n <value> | openguild plugin set {} {}`",
                    name,
                    key
                )));
            }
            // 선언한 형에 맞춰 저장한다. 체크박스에 문자열 "false" 가 들어가면
            // 스크립트의 `if config(k)` 가 **항상 참**이 된다.
            let declared = loaded
                .active
                .iter()
                .chain(loaded.needs_consent.iter())
                .find(|p| p.def.name == name)
                .and_then(|p| p.def.effective_inputs().into_iter().find(|i| i.key == key));
            let value = match declared.as_ref().map(|i| i.input_type) {
                Some(openguild_core::plugins::InputType::Checkbox) => {
                    serde_json::Value::Bool(matches!(
                        raw.to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes" | "on"
                    ))
                }
                Some(openguild_core::plugins::InputType::Number) => raw
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(serde_json::Value::Number)
                    .unwrap_or_else(|| serde_json::Value::String(raw.into())),
                _ => serde_json::Value::String(raw.into()),
            };
            if let Some(i) = declared.as_ref()
                && i.input_type == openguild_core::plugins::InputType::Select
                && !i
                    .options
                    .iter()
                    .any(|o| Some(o.value.as_str()) == value.as_str())
            {
                return Err(anyhow!(tf!(
                    "`{}` 은 선택형입니다 — 가능한 값: {}",
                    "`{}` is a select — allowed values: {}",
                    key,
                    i.options
                        .iter()
                        .map(|o| o.value.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            Backend::map_err(openguild_core::plugins::values::set(
                root,
                &name,
                &key,
                Some(value),
            ))?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "plugin": name, "key": key }));
            } else {
                println!("{}", tf!("✓ 설정함: {} / {}", "✓ set: {} / {}", name, key));
            }
        }
        PluginCmd::Unset { name, key } => {
            Backend::map_err(openguild_core::plugins::values::set(
                root, &name, &key, None,
            ))?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "plugin": name, "key": key }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 지움: {} / {} — 기본값이나 환경변수로 돌아갑니다",
                        "✓ cleared: {} / {} — falls back to the default or the environment",
                        name,
                        key
                    )
                );
            }
        }
        PluginCmd::Untrust => {
            Backend::map_err(consent::disable_auto_allow(root))?;
            if json {
                json_println!(
                    serde_json::json!({ "ok": true, "untrusted": root.display().to_string(), "auto_allow": false })
                );
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 자동 허용 끔 — 지금 돌던 것은 그대로, 앞으로 추가·변경되는 것은 묻습니다: {}",
                        "✓ auto-allow off — what runs keeps running; later additions and changes will ask: {}",
                        root.display()
                    )
                );
            }
        }
        PluginCmd::Trust { yes } => {
            if !yes {
                return Err(anyhow!(tf!(
                    "앞으로 이 길드에 추가되거나 git 으로 바뀌어 오는 플러그인까지 묻지 않고 돌게 됩니다(직접 철회한 것은 제외). 정말이면 --yes 를 붙이세요.",
                    "Plugins added to this guild later, or changed via git, will run without asking (except ones you revoked). Add --yes if you mean it."
                )));
            }
            Backend::map_err(consent::enable_auto_allow(root))?;
            if json {
                json_println!(
                    serde_json::json!({ "ok": true, "trusted": root.display().to_string(), "auto_allow": true })
                );
            } else {
                println!(
                    "{}",
                    tf!("✓ 자동 허용 켬: {}", "✓ auto-allow on: {}", root.display())
                );
            }
        }
    }
    Ok(())
}

fn run() -> Result<()> {
    // DEV-254: 저장된 언어(~/.openguild/locale.json, GUI 와 공유) 로드 —
    // tf! 매크로가 참조하는 프로세스 전역 플래그 1회 설정. 반드시 parse
    // **이전**: --help/에러 렌더 시점에 clap 이 help = tf!(...) 속성을
    // 평가하므로, 이후에 로드하면 help 가 항상 기본(ko)으로 나온다
    // (사용자 보고: "locale 설정해도 한국어로만 나옴").
    LOCALE.store(
        openguild_core::locale::current() == openguild_core::locale::Locale::En,
        std::sync::atomic::Ordering::Relaxed,
    );

    let cli = Cli::parse_from(rewrite_legacy_plural_bare_invocation(
        std::env::args().collect(),
    ));

    // DEV-264: 번들 문서/스킬을 ~/.openguild/ 로 동기화 — 예전엔 GUI 시동
    // 시에만 돌아서, CLI 만 설치한 사용자(리눅스 deb/rpm/AppImage 등)는
    // GUI 를 한 번도 안 띄우면 ~/.openguild/skill-marketplace 가 영영 안
    // 생겼다. CLI 실행 때도 같은 동기화를 태워 어떤 컴포넌트를 쓰든 커버.
    // mtime 비교라 두 번째 실행부턴 사실상 비용 없음. 실패는 조용히 무시
    // (부가 기능 — CLI 의 주 기능에 영향 없어야 함).
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let _ = openguild_core::user_dirs::sync_bundled_docs(&dir.join("docs"));
        let _ = openguild_core::user_dirs::sync_bundled_skill_marketplace(&dir.join("skills"));
    }

    // DEV-211: --compact — json_str() 이 참조하는 전역 플래그 설정.
    JSON_COMPACT.store(cli.compact, std::sync::atomic::Ordering::Relaxed);

    // Init 은 길드 자체를 만드는 명령 — 백엔드 연결 불필요. 먼저 처리.
    if let Command::Init { name } = &cli.command {
        return init_guild(name.clone(), cli.json);
    }
    // docs 도 길드/백엔드 무관 (embed 문서 출력) — 길드 밖에서도 동작해야 함.
    if let Command::Docs { sub } = &cli.command {
        return match sub.clone() {
            DocsCmd::List => handle_docs(cli.json, None, false, None),
            DocsCmd::Show {
                name,
                full,
                section,
            } => handle_docs(cli.json, Some(name), full, section),
        };
    }
    // locale 도 길드/백엔드 무관 — 어디서든 언어 조회/변경 가능해야 함.
    if let Command::Locale { lang } = &cli.command {
        return handle_locale(cli.json, lang.clone());
    }
    // DEV-319: guild 그룹도 특정 길드를 여는 게 아니라 recents.json 조회 —
    // Backend 불필요.
    if let Command::Guild { sub } = &cli.command {
        return handle_guild(cli.json, sub.clone());
    }
    // DEV-187: 새 버전 확인도 길드와 무관 — 길드 밖에서도 돈다.
    if let Command::Update { check } = &cli.command {
        return update_check::run(cli.json, *check);
    }

    let c = Backend::new(cli.remote.clone(), cli.guild.clone())?;
    // BUG-389: 밖에서(git pull · 편집기) 바뀐 파일을 먼저 옮긴다. 바뀐 것이 없으면 stat 뿐이다. 재색인 · 복원은 스스로
    // 맞추고, `check` 는 어긋난 것을 **보여 주는** 명령이라 뺀다.
    if !matches!(
        cli.command,
        Command::Reindex | Command::Index { .. } | Command::Check { .. } | Command::Restore { .. }
    ) {
        c.sync_with_files();
    }

    // DEV-378: 플러그인 관리는 길드 파일과 이 기계의 동의 파일만 본다.
    // 적재보다 **먼저** 처리한다 — 그 명령 자체가 적재 결과를 보여주는데
    // 위에서 같은 경고를 한 번 더 찍으면 소음이다.
    if let Command::Plugin { sub } = &cli.command {
        return handle_plugin(&c, cli.json, sub.clone());
    }
    // DEV-489: 이벤트 — `fire` 는 알림을 모아 찍으려고 플러그인을 따로 꽂는다(아래 적재보다 먼저).
    if let Command::Event { sub } = &cli.command {
        return handle_event(&c, cli.json, sub.clone());
    }

    // 길드를 열 때 **한 번** 적재하고 결과를 들고 있는다. 돌 게 없으면
    // sink 가 안 꽂히고, 그러면 `ops` 는 이벤트를 만들지도 않는다([[DEV-374]]).
    // 안내는 stderr — stdout 은 파이프로 쓰는 사람이 있다.
    install_plugins_for_cli(&c, cli.json);

    // 비정상 파일 감지 시 stderr 경고 (GUI 시동 알림과 동일 취지). json 모드는
    // 기계 출력 오염 방지를 위해, Reindex 는 자체적으로 skipped 를 출력하므로 제외.
    if !cli.json
        && !matches!(
            cli.command,
            Command::Reindex
                | Command::Index {
                    sub: IndexCmd::Rebuild
                }
        )
    {
        c.warn_problem_files();
    }

    match cli.command {
        Command::Init { .. } => unreachable!("handled above"),
        Command::Ping => {
            let s = c.ping()?;
            if cli.json {
                json_println!(serde_json::json!({ "ok": true, "body": s }));
            } else {
                println!("ok ({s})");
            }
        }
        Command::Types { sub } => handle_types(&c, cli.json, sub)?,
        Command::Statuses { sub } => handle_statuses(&c, cli.json, sub)?,
        // DEV-060: 퀘스트 템플릿.
        Command::Template { sub } => handle_template(&c, cli.json, sub)?,
        Command::Rules { sub } => handle_rules(&c, cli.json, sub)?,
        Command::Library { sub } => handle_library(&c, cli.json, sub)?,
        Command::Tag { sub } => handle_tag(&c, cli.json, sub)?,
        Command::Docs { .. } => unreachable!("handled above"),
        Command::Locale { .. } => unreachable!("handled above"),
        Command::Guild { .. } => unreachable!("handled above"),
        Command::Update { .. } => unreachable!("handled above"),
        Command::Plugin { .. } => unreachable!("handled above"),
        Command::Event { .. } => unreachable!("handled above"),
        Command::Worklog { sub } => handle_worklog(&c, cli.json, sub)?,
        Command::Notice { sub } => handle_notice(&c, cli.json, sub)?,
        Command::Backup { sub } => handle_backup(&c, cli.json, sub)?,
        Command::Restore {
            to,
            at,
            file,
            force,
        } => match file {
            Some(f) => handle_restore_file(&c, cli.json, &f, force)?,
            None => handle_restore(&c, cli.json, to, at)?,
        },
        Command::Reindex => run_reindex_cmd(&c, cli.json)?,
        Command::Check { sub } => match sub {
            CheckCmd::Drift { resync } => run_check_drift_cmd(&c, resync, cli.json)?,
            CheckCmd::Counters { fix } => run_check_counters_cmd(&c, fix, cli.json)?,
            CheckCmd::Sidecars => run_check_sidecars_cmd(&c, cli.json)?,
        },
        Command::Index { sub } => match sub {
            IndexCmd::Rebuild => run_reindex_cmd(&c, cli.json)?,
            IndexCmd::Vacuum => run_vacuum_cmd(&c, cli.json)?,
        },
        Command::Search { query, r#in, limit } => {
            use openguild_core::ops::search::SearchField;
            let q = query.join(" ");
            let fields: Vec<SearchField> = match r#in {
                Some(list) => {
                    let mut out = Vec::new();
                    for raw in &list {
                        match SearchField::parse(raw) {
                            Some(f) if !out.contains(&f) => out.push(f),
                            Some(_) => {}
                            // 오타를 조용히 무시하면 "왜 안 찾히지" 로 이어진다.
                            None => anyhow::bail!(tf!(
                                "알 수 없는 검색 영역: '{}' (body / comment / attachment / memo)",
                                "unknown search field: '{}' (body / comment / attachment / memo)",
                                raw
                            )),
                        }
                    }
                    out
                }
                None => SearchField::defaults(),
            };
            let hits = c.search_enhanced(&q, &fields, limit)?;
            if cli.json {
                json_println!(serde_json::to_value(&hits)?);
            } else if hits.is_empty() {
                println!("{}", tf!("(결과 없음)", "(no results)"));
            } else {
                for h in &hits {
                    println!("{:<9} {:<22} [{}]", h.kind, h.id, h.matched_in.join(","));
                    if !h.title.is_empty() && h.title != h.id {
                        println!("  {}", h.title);
                    }
                    if !h.excerpt.is_empty() {
                        println!("  {}", h.excerpt);
                    }
                }
                println!();
                println!("{}", tf!("{}건", "{} hit(s)", hits.len()));
            }
        }
        Command::Comments {
            author,
            since,
            until,
            grep,
            discussion,
            unresolved,
            query,
            top_only,
            reply_to,
            reverse,
            tree,
            limit,
            summary,
        } => {
            let mut rows = c.comments_search(
                author.as_deref(),
                since.as_deref(),
                until.as_deref(),
                grep.as_deref(),
                discussion,
                unresolved,
                query.as_deref(),
            )?;
            // DEV-262: quest comment list 와 동일 순서 — 필터 → reverse → limit.
            if top_only {
                rows.retain(|r| r.parent_id.is_none());
            }
            if let Some(p) = reply_to {
                rows.retain(|r| r.parent_id == Some(p));
            }
            if reverse {
                rows.reverse();
            }
            rows.truncate(limit);
            if cli.json {
                println!("{}", json_str(&rows));
            } else if rows.is_empty() {
                println!("{}", tf!("(댓글 없음)", "(no comments)"));
            } else {
                let no_name = tf!("(이름 없음)", "(no name)");
                let render = |r: &GlobalComment, prefix: &str| {
                    let author = if r.author.is_empty() {
                        &no_name
                    } else {
                        &r.author
                    };
                    // DEV-250: 📌/토론 배지 + 반응 집계 — comment list/show 와 동일 규칙.
                    let badge = comment_badges(r.pinned, r.discussion, r.resolved);
                    let reactions: Vec<String> = if r.reactions.is_empty() {
                        Vec::new()
                    } else {
                        r.reactions.split(',').map(|s| s.to_string()).collect()
                    };
                    let reacts = reactions_summary(&reactions);
                    // BUG-110: quest comment list 와 동일하게 답글이면 부모 표시.
                    let reply = r.parent_id.map(|p| format!(" ↩ #{p}")).unwrap_or_default();
                    println!(
                        "{prefix}{:<9} #{:<3}{}  {}  {}{}{}",
                        r.slug, r.entry_id, reply, r.ts, author, badge, reacts
                    );
                    // 기본은 본문 전체 (quest comment list 와 동일) — --summary 시
                    // 첫 줄 60자만. 요약만 보고 뒷줄을 놓쳐 답글을 잘못 단 사고
                    // (2026-07-05) 이후 기본을 전체로 바꿈.
                    if summary {
                        let s: String = r
                            .body
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(60)
                            .collect();
                        println!("{prefix}  {s}");
                    } else {
                        for line in r.body.lines() {
                            println!("{prefix}  {line}");
                        }
                    }
                };
                if tree {
                    // DEV-262: quest comment list 의 --tree 와 동일 취지지만,
                    // 여기는 여러 slug 가 섞여 있어 slug 단위로 먼저 묶고 그 안에서
                    // 부모/자식 트리를 만든다. 필터로 부모가 결과에서 빠진 답글은
                    // 그 slug 그룹의 root 로 표시.
                    use std::collections::{HashMap, HashSet};
                    let mut slug_order: Vec<&str> = Vec::new();
                    let mut by_slug: HashMap<&str, Vec<&GlobalComment>> = HashMap::new();
                    for r in &rows {
                        by_slug
                            .entry(r.slug.as_str())
                            .or_insert_with(|| {
                                slug_order.push(r.slug.as_str());
                                Vec::new()
                            })
                            .push(r);
                    }
                    fn walk<'a>(
                        r: &'a GlobalComment,
                        depth: usize,
                        children: &HashMap<i64, Vec<&'a GlobalComment>>,
                        render: &impl Fn(&GlobalComment, &str),
                    ) {
                        let prefix = if depth == 0 {
                            String::new()
                        } else {
                            format!("{}└─ ", "   ".repeat(depth - 1))
                        };
                        render(r, &prefix);
                        for kid in children.get(&r.entry_id).into_iter().flatten() {
                            walk(kid, depth + 1, children, render);
                        }
                    }
                    for slug in slug_order {
                        let entries = &by_slug[slug];
                        println!("== {slug} ==");
                        let ids: HashSet<i64> = entries.iter().map(|r| r.entry_id).collect();
                        let mut children: HashMap<i64, Vec<&GlobalComment>> = HashMap::new();
                        let mut roots: Vec<&GlobalComment> = Vec::new();
                        for r in entries {
                            match r.parent_id {
                                Some(p) if ids.contains(&p) => {
                                    children.entry(p).or_default().push(r)
                                }
                                _ => roots.push(r),
                            }
                        }
                        for r in roots {
                            walk(r, 0, &children, &render);
                        }
                    }
                } else {
                    for r in &rows {
                        render(r, "");
                    }
                }
            }
        }
        Command::Journal { sub } => match sub {
            JournalCmd::Tail { count } => run_journal_tail_cmd(&c, count, cli.json)?,
        },
        Command::MigrateToFiles => handle_migrate_to_files(&c, cli.json)?,
        Command::Info { brief } => handle_info(&c, cli.json, brief)?,
        Command::Campaign { sub } => handle_campaign(&c, cli.json, sub)?,
        Command::Quest { sub } => handle_quest(&c, cli.json, sub)?,
    }
    Ok(())
}

// ─────────────────────────── init ───────────────────────────

/// 현재 디렉토리를 길드로 초기화. `<name>.guild` 마커 파일 생성.
fn init_guild(name_arg: Option<String>, json: bool) -> Result<()> {
    let cwd = std::env::current_dir().with_context(|| {
        tf!(
            "현재 디렉토리를 확인할 수 없음",
            "could not determine current directory"
        )
    })?;
    let (guild_path, name) = init_guild_at(&cwd, name_arg)?;

    if json {
        json_println!(serde_json::json!({
            "ok": true,
            "guild_path": guild_path.to_string_lossy(),
            "name": name,
        }));
    } else {
        // 서버 / gui 안내는 출력 X — cli 의 책임 범위 밖.
        println!("✓ guild created: {}", guild_path.display());
        println!("  name: {name}");
    }
    Ok(())
}

/// 순수 로직 — 디렉토리 경로를 받아 `.guild` 파일 + `.guild/` 디렉토리 구조 작성.
/// (마커 파일 경로, 길드 이름) 반환.
///
/// idempotent:
/// - 마커 (`{name}.guild`) 가 이미 있으면 건드리지 않고 기존 이름 사용.
/// - `.guild/` 와 시드 (types/statuses) 가 있으면 건드리지 않음.
/// - 둘 다 있으면 essentially no-op (성공 반환).
/// - 부분 상태 (마커만 있고 `.guild/` 없음) 자동 업그레이드.
///
/// 단위 테스트에서 tempdir 로 직접 호출 가능 (cwd 의존성 없음).
fn init_guild_at(
    cwd: &std::path::Path,
    name_arg: Option<String>,
) -> Result<(std::path::PathBuf, String)> {
    // 기존 마커 검색.
    let existing_marker = std::fs::read_dir(cwd)
        .with_context(|| tf!("디렉토리 읽기 실패", "failed to read directory"))?
        .filter_map(|e| e.ok())
        .find(|e| {
            e.path().is_file()
                && e.file_name()
                    .to_string_lossy()
                    .to_lowercase()
                    .ends_with(".guild")
        });

    let (guild_path, name) = if let Some(entry) = existing_marker {
        // 이미 마커 있음 — 그대로 사용 (--name 지정해도 무시, 기존 이름 보존).
        let path = entry.path();
        let parsed = openguild_core::guild_file::load(cwd.to_str().ok_or_else(|| {
            anyhow!(tf!(
                "디렉토리 경로 인코딩 오류: {}",
                "directory path encoding error: {}",
                cwd.display()
            ))
        })?)
        .with_context(|| {
            tf!(
                "기존 마커 파싱 실패: {}",
                "failed to parse existing marker: {}",
                path.display()
            )
        })?;
        if let Some(arg) = &name_arg
            && arg != &parsed.name
        {
            eprintln!(
                "{}",
                tf!(
                    "ℹ︎ 기존 길드 이름 보존: \"{}\" (--name \"{}\" 무시)",
                    "ℹ︎ keeping existing guild name: \"{}\" (--name \"{}\" ignored)",
                    parsed.name,
                    arg
                )
            );
        }
        (path, parsed.name)
    } else {
        // 새 마커 생성.
        let name = match name_arg {
            Some(n) => n,
            None => cwd
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| {
                    anyhow!(tf!(
                        "현재 디렉토리 이름을 추출할 수 없음. --name 으로 지정하세요.",
                        "could not derive a name from the current directory. Specify --name."
                    ))
                })?
                .to_string(),
        };
        let guild_path = cwd.join(format!("{name}.guild"));
        let today = today_date();
        // DEV-064: 마커 포맷은 core 공용 헬퍼 — schema_version 포함.
        let content = openguild_core::guild_file::marker_content(&name, &today);
        std::fs::write(&guild_path, content).with_context(|| {
            tf!(
                "길드 파일 작성 실패: {}",
                "failed to write guild file: {}",
                guild_path.display()
            )
        })?;
        (guild_path, name)
    };

    // .guild/ 디렉토리 + 기본 시드 (types/statuses) + .gitignore.
    // idempotent — 이미 있는 파일은 건드리지 않음.
    openguild_core::repo::seed_guild_dir(cwd).with_context(|| {
        tf!(
            ".guild/ 시드 실패: {}",
            ".guild/ seed failed: {}",
            cwd.display()
        )
    })?;

    // BUG-102: 시드 직후 index.db 를 파일 기준으로 재구축. 이걸 안 하면 첫
    // Store::open 의 migration(0001)이 넣는 *구식 기본 statuses(5개)* 가 DB 에
    // 남아, 파일 시드(7개 — testing/returned 포함)와 첫날부터 drift 상태가 됨
    // (statuses 목록이 5개로 보이다가 restore/reindex 시점에 7개로 "바뀌는"
    // 증상의 원인). GUI 의 init_and_open_guild 는 sync_on_open 으로 이미 동일
    // 보정을 함 — CLI init 만 구멍이었음.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .with_context(|| tf!("tokio runtime 생성 실패", "failed to create tokio runtime"))?;
    rt.block_on(async {
        let store = openguild_core::Store::open(cwd).await?;
        let _ = openguild_core::reindex::reindex(&store).await?;
        anyhow::Ok(())
    })
    .with_context(|| {
        tf!(
            "init 후 index.db 초기 동기화(reindex) 실패",
            "initial index.db sync (reindex) after init failed"
        )
    })?;

    Ok((guild_path, name))
}

/// 오늘 날짜 (YYYY-MM-DD, UTC). chrono 의존 없이 epoch → 분해.
fn today_date() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut days = (secs / 86400) as i64;
    let mut year: i64 = 1970;
    loop {
        let dy = if is_leap_init(year) { 366 } else { 365 };
        if days >= dy {
            days -= dy;
            year += 1;
        } else {
            break;
        }
    }
    let dim = days_in_months_init(year);
    let mut month = 0usize;
    while month < 12 && days >= dim[month] as i64 {
        days -= dim[month] as i64;
        month += 1;
    }
    format!("{:04}-{:02}-{:02}", year, month + 1, days + 1)
}

fn is_leap_init(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}
fn days_in_months_init(y: i64) -> [u32; 12] {
    [
        31,
        if is_leap_init(y) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}

// ─────────── BUG-135: run() dispatch 핸들러 (프레임 분리) ───────────

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_types(c: &Backend, json: bool, sub: TypesCmd) -> Result<()> {
    match sub {
        TypesCmd::List { table } => {
            let types = c.quest_types()?;
            ensure_table_json_exclusive(table, json)?;
            if json {
                println!("{}", json_str(&types));
            } else if table {
                let rows: Vec<Vec<TableCell>> = types
                    .iter()
                    .map(|t| {
                        vec![
                            (t.prefix.clone(), Some(t.color.clone())),
                            (t.color.clone(), None),
                            (t.description.clone().unwrap_or_default(), None),
                        ]
                    })
                    .collect();
                render_table(
                    &["PREFIX", "COLOR", "DESCRIPTION"],
                    &[false, false],
                    &rows,
                    "types",
                );
            } else {
                for t in &types {
                    // DEV-046: prefix 에 type.color.
                    let prefix_colored = colorize(&format!("{:<6}", t.prefix), &t.color);
                    println!(
                        "{prefix_colored} {}",
                        t.description.as_deref().unwrap_or("")
                    );
                }
            }
        }
        TypesCmd::Add {
            prefix,
            color,
            description,
        } => {
            let prefix_uc = prefix.trim().to_uppercase();
            let row = c.create_type(prefix_uc, color, description)?;
            if json {
                println!("{}", json_str(&row));
            } else {
                let p = colorize(&format!("{:<6}", row.prefix), &row.color);
                println!(
                    "{}",
                    tf!(
                        "{p} 추가됨 — {}",
                        "{p} added — {}",
                        row.description.as_deref().unwrap_or("")
                    )
                );
            }
        }
        TypesCmd::Update {
            prefix,
            new_prefix,
            color,
            description,
            clear_description,
        } => {
            if clear_description && description.is_some() {
                bail!(tf!(
                    "--description 과 --clear-description 동시 사용 불가",
                    "--description and --clear-description are mutually exclusive"
                ));
            }
            let desc_arg: Option<Option<String>> = if clear_description {
                Some(None)
            } else {
                description.map(Some)
            };
            let old_prefix = prefix.trim().to_string();
            let new_prefix_uc = new_prefix
                .map(|s| s.trim().to_uppercase())
                .filter(|s| !s.is_empty() && s != &old_prefix);
            let renamed = new_prefix_uc.is_some();
            let row = c.update_type(old_prefix.clone(), new_prefix_uc, color, desc_arg)?;
            if json {
                println!("{}", json_str(&row));
            } else {
                let p = colorize(&format!("{:<6}", row.prefix), &row.color);
                if renamed {
                    println!(
                        "{}",
                        tf!(
                            "{p} 갱신됨 (rename: '{}' → '{}', 관련 quest slug cascade) — {}",
                            "{p} updated (rename: '{}' → '{}', cascades related quest slugs) — {}",
                            old_prefix,
                            row.prefix,
                            row.description.as_deref().unwrap_or("")
                        )
                    );
                } else {
                    println!(
                        "{}",
                        tf!(
                            "{p} 갱신됨 — {}",
                            "{p} updated — {}",
                            row.description.as_deref().unwrap_or("")
                        )
                    );
                }
            }
        }
        TypesCmd::Delete { prefix } => {
            c.delete_type(prefix.trim().to_string())?;
            if json {
                json_println!(serde_json::json!({ "ok": true }));
            } else {
                println!("{}", tf!("'{}' 삭제됨", "'{}' deleted", prefix.trim()));
            }
        }
    }
    Ok(())
}

/// 번들 문서 embed 출력 — `include_str!` 이 **컴파일 타임에 리포의 md 파일을
/// 그대로 담으므로** 진리원은 기존 문서 파일 하나뿐(이중 관리 없음). 문서를
/// 고치면 다음 빌드가 자동 반영. 설치 폴더의 docs/ 복사본이 유실/차단돼도
/// 이 명령은 항상 동작.
/// DEV-274: markdown 문서에서 ATX 제목(`#`~`######`)을 뽑아 (레벨, 텍스트,
/// 시작 라인) 목록으로. 코드펜스(``` / ~~~) 안의 `#` 은 제목이 아니므로 제외.
fn doc_headings(body: &str) -> Vec<(usize, String, usize)> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut fence_marker = "";
    for (i, raw) in body.lines().enumerate() {
        let trimmed = raw.trim_start();
        // 코드펜스 토글 — ``` 또는 ~~~ 로 시작하는 줄.
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let marker = if trimmed.starts_with("```") {
                "```"
            } else {
                "~~~"
            };
            if !in_fence {
                in_fence = true;
                fence_marker = marker;
            } else if marker == fence_marker {
                in_fence = false;
            }
            continue;
        }
        if in_fence {
            continue;
        }
        // ATX heading: 1~6 개의 `#` 뒤 공백 + 제목.
        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) {
            let rest = &trimmed[hashes..];
            if rest.starts_with(' ') || rest.is_empty() {
                let text = rest.trim().trim_end_matches('#').trim().to_string();
                if !text.is_empty() {
                    out.push((hashes, text, i));
                }
            }
        }
    }
    out
}

fn handle_docs(
    json: bool,
    name: Option<String>,
    full: bool,
    section: Option<String>,
) -> Result<()> {
    const DOCS: &[(&str, &str, &str)] = &[
        (
            "usage",
            "사용자 매뉴얼 (USAGE.md)",
            include_str!("../../docs/USAGE.md"),
        ),
        (
            "readme",
            "프로젝트 소개 (README.md)",
            include_str!("../../README.md"),
        ),
        // DEV-496: 플러그인 설명서 — 스킬을 안 깐 에이전트도 소스를 뒤지지 않고 여기서 읽는다.
        (
            "plugins",
            "플러그인 레퍼런스 — plugin.toml 필드 · 스크립트 함수 · 이벤트 전부",
            include_str!("../../skills/openguild-plugin/skills/openguild/reference/plugins.md"),
        ),
        (
            "plugin-guide",
            "플러그인 만드는 순서 — 무엇을 정하고 어떻게 시험하는지",
            include_str!("../../skills/openguild-plugin/skills/openguild-plugins/SKILL.md"),
        ),
        (
            "changelog",
            "변경 이력 (CHANGELOG.md)",
            include_str!("../../CHANGELOG.md"),
        ),
    ];
    let Some(n) = name else {
        // 이름 미지정 — 문서 목록.
        if json {
            json_println!(serde_json::json!(
                DOCS.iter()
                    .map(|(k, d, _)| serde_json::json!({ "name": k, "description": d }))
                    .collect::<Vec<_>>()
            ));
        } else {
            for (k, d, _) in DOCS {
                println!("{k:<14} {d}");
            }
            println!(
                "{}",
                tf!(
                    "\n사용: openguild docs show <name>         # 목차\n      openguild docs show <name> --full  # 전체\n      openguild docs show <name> --section <제목>",
                    "\nusage: openguild docs show <name>         # table of contents\n       openguild docs show <name> --full  # full body\n       openguild docs show <name> --section <heading>"
                )
            );
        }
        return Ok(());
    };
    let key = n.to_lowercase();
    let Some((_, _, body)) = DOCS.iter().find(|(k, _, _)| *k == key) else {
        bail!(tf!(
            "알 수 없는 문서 '{n}' — 사용 가능: {}",
            "unknown doc '{n}' — available: {}",
            DOCS.iter()
                .map(|(k, _, _)| *k)
                .collect::<Vec<_>>()
                .join(" | ")
        ));
    };

    // --section: 특정 절만.
    if let Some(sec) = section {
        return docs_print_section(json, &n, body, &sec);
    }
    // --full: 전체 본문.
    if full {
        if json {
            json_println!(serde_json::json!({ "name": key, "body": body }));
        } else {
            print!("{body}");
            if !body.ends_with('\n') {
                println!();
            }
        }
        return Ok(());
    }
    // 기본(옵션 없음): 목차만.
    let headings = doc_headings(body);
    if json {
        json_println!(serde_json::json!({
            "name": key,
            "toc": headings.iter().enumerate().map(|(idx, (level, text, line))| serde_json::json!({
                "n": idx + 1,
                "level": level,
                "title": text,
                "line": line + 1,
            })).collect::<Vec<_>>(),
        }));
    } else if headings.is_empty() {
        println!(
            "{}",
            tf!(
                "(제목 없음 — --full 로 전체 출력)",
                "(no headings — use --full for the whole body)"
            )
        );
    } else {
        for (idx, (level, text, _)) in headings.iter().enumerate() {
            // 목차 번호 + 레벨 들여쓰기.
            let indent = "  ".repeat(level.saturating_sub(1));
            println!("{:>3}. {indent}{text}", idx + 1);
        }
        println!(
            "{}",
            tf!(
                "\n특정 절: openguild docs show {n} --section <번호|제목>  ·  전체: --full",
                "\nsection: openguild docs show {n} --section <number|heading>  ·  full: --full"
            )
        );
    }
    Ok(())
}

/// DEV-274: `--section` — 제목(부분일치) 또는 목차 번호로 한 절을 잘라 출력.
/// 그 제목 라인부터 "같거나 더 상위 레벨의 다음 제목" 직전까지(= 하위 절 포함).
fn docs_print_section(json: bool, doc_name: &str, body: &str, query: &str) -> Result<()> {
    let headings = doc_headings(body);
    if headings.is_empty() {
        bail!(tf!(
            "'{doc_name}' 에 제목이 없어 --section 을 쓸 수 없습니다 — --full 사용",
            "'{doc_name}' has no headings, --section is not usable — use --full"
        ));
    }
    // 번호 우선 매칭, 아니면 제목 부분일치(대소문자·공백 무시).
    let q = query.trim();
    let idx = if let Ok(num) = q.parse::<usize>() {
        if num == 0 || num > headings.len() {
            bail!(tf!(
                "절 번호 {num} 범위 밖 (1..={}) — `openguild docs show {doc_name}` 로 목차 확인",
                "section number {num} out of range (1..={}) — run `openguild docs show {doc_name}` for the TOC",
                headings.len()
            ));
        }
        num - 1
    } else {
        let norm = |s: &str| s.to_lowercase().split_whitespace().collect::<String>();
        let nq = norm(q);
        let matches: Vec<usize> = headings
            .iter()
            .enumerate()
            .filter(|(_, (_, text, _))| norm(text).contains(&nq))
            .map(|(i, _)| i)
            .collect();
        match matches.as_slice() {
            [] => bail!(tf!(
                "'{query}' 와 일치하는 절 없음 — `openguild docs show {doc_name}` 로 목차 확인",
                "no section matching '{query}' — run `openguild docs show {doc_name}` for the TOC"
            )),
            [one] => *one,
            many => {
                // 여러 개면 후보 안내(모호함을 침묵 통과시키지 않음).
                let list = many
                    .iter()
                    .map(|i| format!("{}. {}", i + 1, headings[*i].1))
                    .collect::<Vec<_>>()
                    .join("\n  ");
                bail!(tf!(
                    "'{query}' 가 여러 절과 일치 — 번호로 지정하세요:\n  {list}",
                    "'{query}' matches multiple sections — pick one by number:\n  {list}"
                ));
            }
        }
    };

    let (level, _title, start_line) = &headings[idx];
    // 다음 "같거나 상위 레벨" 제목의 시작 라인 = 이 절의 끝(exclusive).
    let end_line = headings[idx + 1..]
        .iter()
        .find(|(lvl, _, _)| lvl <= level)
        .map(|(_, _, line)| *line)
        .unwrap_or(body.lines().count());

    let lines: Vec<&str> = body.lines().collect();
    let slice = lines[*start_line..end_line].join("\n");
    let slice = slice.trim_end();
    if json {
        json_println!(serde_json::json!({
            "name": doc_name,
            "section": headings[idx].1,
            "n": idx + 1,
            "body": slice,
        }));
    } else {
        println!("{slice}");
    }
    Ok(())
}

/// DEV-254: CLI 출력 언어 조회/변경 — `~/.openguild/locale.json` (GUI 와
/// 공유). 인자 없으면 현재 값(저장된 값, env override 는 별도 표시), 있으면
/// 저장 후 확인 메시지.
fn handle_locale(json: bool, lang: Option<String>) -> Result<()> {
    use openguild_core::locale::{self, Locale};

    match lang {
        None => {
            let saved = locale::load_saved()?;
            let effective = locale::current();
            if json {
                json_println!(
                    serde_json::json!({ "saved": saved.as_str(), "effective": effective.as_str() })
                );
            } else if saved == effective {
                println!(
                    "{}",
                    tf!("현재 언어: {}", "Current language: {}", saved.as_str())
                );
            } else {
                // OPENGUILD_LOCALE env 가 저장값을 덮어쓴 상태 — 둘 다 보여줌.
                println!(
                    "{}",
                    tf!(
                        "현재 언어: {} (저장된 값: {}, OPENGUILD_LOCALE 로 재정의됨)",
                        "Current language: {} (saved: {}, overridden by OPENGUILD_LOCALE)",
                        effective.as_str(),
                        saved.as_str()
                    )
                );
            }
        }
        Some(l) => {
            let Some(parsed) = Locale::parse(&l) else {
                bail!(tf!(
                    "알 수 없는 언어 '{l}' — ko 또는 en 사용",
                    "Unknown language '{l}' — use ko or en"
                ));
            };
            locale::save(parsed)?;
            // DEV-254: 저장 직후 프로세스 locale 플래그도 갱신 — 안 하면 아래
            // 확인 메시지의 tf! 가 시작 시점의 (이전) 언어로 나온다(사용자 보고:
            // "전환 완료 안내가 이전 언어로 표시됨").
            LOCALE.store(parsed == Locale::En, std::sync::atomic::Ordering::Relaxed);
            if json {
                json_println!(serde_json::json!({ "ok": true, "locale": parsed.as_str() }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 언어를 '{}' 로 저장했습니다.",
                        "✓ Language saved as '{}'.",
                        parsed.as_str()
                    )
                );
            }
        }
    }
    Ok(())
}

/// DEV-319: 길드 자체(어느 길드를 열지) 명령 — recents.json 만 읽는다,
/// Backend/Store 불필요.
fn handle_guild(json: bool, sub: GuildCmd) -> Result<()> {
    match sub {
        GuildCmd::List => {
            let list = openguild_core::recents::list().unwrap_or_default();
            if json {
                let arr: Vec<_> = list
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "name": r.name,
                            "path": r.path,
                            "last_opened": r.last_opened,
                        })
                    })
                    .collect();
                json_println!(arr);
            } else if list.is_empty() {
                println!(
                    "{}",
                    tf!(
                        "(앱에서 최근 연 길드 없음 — --guild 에 경로를 주세요)",
                        "(no guilds recently opened in the app — pass a path to --guild)"
                    )
                );
            } else {
                for r in &list {
                    println!("{}  {}", r.name, r.path);
                }
            }
        }
    }
    Ok(())
}

/// 태그 정의 카탈로그 관리 — GUI 어드민 "Tag 정의" 섹션의 CLI 파리티.
fn handle_tag(c: &Backend, json: bool, sub: TagDefCmd) -> Result<()> {
    match sub {
        TagDefCmd::List { used, table } => {
            ensure_table_json_exclusive(table, json)?;
            let defs = c.tag_defs()?;
            let used_tags = if used { c.tags_in_use()? } else { Vec::new() };
            if json {
                let defined: std::collections::HashSet<&str> =
                    defs.iter().map(|d| d.slug.as_str()).collect();
                let undefined: Vec<&String> = used_tags
                    .iter()
                    .filter(|t| !defined.contains(t.as_str()))
                    .collect();
                json_println!(serde_json::json!({
                    "defs": defs,
                    "used": if used { Some(&used_tags) } else { None },
                    "undefined_in_use": if used { Some(undefined) } else { None },
                }));
            } else {
                if table {
                    // 사용자 피드백: tag list 에 --table 누락 — 다른 목록 명령과
                    // 동일 렌더. DESCRIPTION 은 한글 가능 → 마지막 컬럼.
                    let rows: Vec<Vec<TableCell>> = defs
                        .iter()
                        .map(|d| {
                            vec![
                                (
                                    d.slug.clone(),
                                    if d.color.is_empty() {
                                        None
                                    } else {
                                        Some(d.color.clone())
                                    },
                                ),
                                (d.color.clone(), None),
                                (d.description.clone(), None),
                            ]
                        })
                        .collect();
                    render_table(
                        &["SLUG", "COLOR", "DESCRIPTION"],
                        &[false, false],
                        &rows,
                        "tags",
                    );
                } else {
                    if defs.is_empty() {
                        println!("{}", tf!("(정의된 태그 없음)", "(no defined tags)"));
                    }
                    for d in &defs {
                        let slug = colorize(&format!("{:<20}", d.slug), &d.color);
                        let color = if d.color.is_empty() {
                            tf!("(색 없음)", "(no color)")
                        } else {
                            d.color.clone()
                        };
                        println!("{slug} {:<8} {}", color, d.description);
                    }
                }
                if used {
                    let defined: std::collections::HashSet<&str> =
                        defs.iter().map(|d| d.slug.as_str()).collect();
                    let undefined: Vec<&String> = used_tags
                        .iter()
                        .filter(|t| !defined.contains(t.as_str()))
                        .collect();
                    println!(
                        "{}",
                        tf!(
                            "-- 사용 중 태그 {}개",
                            "-- {} tag(s) in use",
                            used_tags.len()
                        )
                    );
                    if !undefined.is_empty() {
                        println!(
                            "{}",
                            tf!(
                                "-- 정의 없이 사용 중: {}",
                                "-- in use without a definition: {}",
                                undefined
                                    .iter()
                                    .map(|s| s.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        );
                    }
                }
            }
        }
        TagDefCmd::Add {
            slug,
            color,
            description,
        } => {
            if c.tag_defs()?.iter().any(|d| d.slug == slug) {
                bail!(tf!(
                    "태그 정의 '{slug}' 가 이미 있습니다 — 수정은 `tag update`",
                    "tag def '{slug}' already exists — use `tag update` to modify"
                ));
            }
            let d = c.tag_def_upsert(
                &slug,
                color.as_deref().unwrap_or(""),
                description.as_deref().unwrap_or(""),
            )?;
            if json {
                println!("{}", json_str(&d));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 태그 정의 추가: {}",
                        "✓ tag def added: {}",
                        colorize(&d.slug, &d.color)
                    )
                );
            }
        }
        TagDefCmd::Update {
            slug,
            color,
            description,
        } => {
            let defs = c.tag_defs()?;
            let Some(existing) = defs.iter().find(|d| d.slug == slug) else {
                bail!(tf!(
                    "태그 정의 '{slug}' 가 없습니다 — 추가는 `tag add`",
                    "tag def '{slug}' does not exist — use `tag add` to create it"
                ));
            };
            if color.is_none() && description.is_none() {
                bail!(tf!(
                    "--color / --description 중 하나는 지정해야 합니다",
                    "specify at least one of --color / --description"
                ));
            }
            // 지정한 필드만 교체 — upsert 가 전체 교체라 기존값과 merge.
            let d = c.tag_def_upsert(
                &slug,
                color.as_deref().unwrap_or(&existing.color),
                description.as_deref().unwrap_or(&existing.description),
            )?;
            if json {
                println!("{}", json_str(&d));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 태그 정의 갱신: {}",
                        "✓ tag def updated: {}",
                        colorize(&d.slug, &d.color)
                    )
                );
            }
        }
        TagDefCmd::Delete { slug } => {
            c.tag_def_delete(&slug)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "slug": slug }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 태그 정의 삭제: {slug} (태그 사용 자체는 보존 — 기본 색으로 표시)",
                        "✓ tag def deleted: {slug} (existing tag usages are preserved — shown in default color)"
                    )
                );
            }
        }
    }
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_statuses(c: &Backend, json: bool, sub: StatusesCmd) -> Result<()> {
    match sub {
        StatusesCmd::List { table } => {
            let statuses = c.quest_statuses()?;
            ensure_table_json_exclusive(table, json)?;
            if json {
                // BUG-018: agent / script 용 — slug 포함된 raw row.
                println!("{}", json_str(&statuses));
            } else if table {
                let rows: Vec<Vec<TableCell>> = statuses
                    .iter()
                    .map(|s| {
                        vec![
                            (s.name_en.clone(), Some(s.color.clone())),
                            (s.slug.clone(), None),
                            (s.sort_order.to_string(), None),
                            (if s.counts_as_done { "✓" } else { "" }.to_string(), None),
                            (s.name_ko.clone(), None),
                        ]
                    })
                    .collect();
                render_table(
                    &["NAME", "SLUG", "ORDER", "DONE", "NAME_KO"],
                    &[false, false, true, false],
                    &rows,
                    "statuses",
                );
            } else {
                // DEV-209(BUG-018 정책 갱신): slug 도 표시 — quest move 등 명령
                // 인자와 frontmatter 의 정규 식별자가 slug 라, 목록에서 안 보이면
                // 사용자가 뭘 입력할지 알 수 없음(에러 메시지의 "Open (open)"
                // 표기와 통일).
                for s in &statuses {
                    let name_colored = colorize(&format!("{:<14}", s.name_en), &s.color);
                    let slug = format!("({})", s.slug);
                    println!("{name_colored} {slug:<14} {}", s.name_ko);
                }
            }
        }
        StatusesCmd::Add {
            name_en,
            color,
            name_ko,
            sort_order,
        } => {
            let row = c.create_status(name_en, name_ko.unwrap_or_default(), color, sort_order)?;
            if json {
                println!("{}", json_str(&row));
            } else {
                let n = colorize(&format!("{:<14}", row.name_en), &row.color);
                println!(
                    "{}",
                    tf!(
                        "{n} (slug={}) 추가됨 — {}",
                        "{n} (slug={}) added — {}",
                        row.slug,
                        if row.name_ko.is_empty() {
                            "-"
                        } else {
                            &row.name_ko
                        }
                    )
                );
            }
        }
        StatusesCmd::Update {
            slug,
            new_slug,
            name_en,
            name_ko,
            color,
            sort_order,
            clear_name_ko,
        } => {
            if clear_name_ko && name_ko.is_some() {
                bail!(tf!(
                    "--name-ko 와 --clear-name-ko 동시 사용 불가",
                    "--name-ko and --clear-name-ko are mutually exclusive"
                ));
            }
            let ko_arg = if clear_name_ko {
                Some(String::new())
            } else {
                name_ko
            };
            // BUG-018: ident → slug resolve (slug / id / name_en / name_ko).
            let resolved_slug = c.resolve_status_slug(&slug)?;
            let new_slug_norm = new_slug
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && s != &resolved_slug);
            let renamed = new_slug_norm.is_some();
            let old_slug = resolved_slug.clone();
            let row = c.update_status(
                resolved_slug,
                new_slug_norm,
                name_en,
                ko_arg,
                color,
                sort_order,
            )?;
            if json {
                println!("{}", json_str(&row));
            } else {
                let n = colorize(&format!("{:<14}", row.name_en), &row.color);
                if renamed {
                    println!(
                        "{}",
                        tf!(
                            "{n} 갱신됨 (slug rename: '{}' → '{}', cascade)",
                            "{n} updated (slug rename: '{}' → '{}', cascade)",
                            old_slug,
                            row.slug
                        )
                    );
                } else {
                    println!("{}", tf!("{n} 갱신됨", "{n} updated"));
                }
            }
        }
        StatusesCmd::Delete { slug } => {
            // BUG-018: ident → slug resolve.
            let resolved_slug = c.resolve_status_slug(&slug)?;
            let display = c
                .quest_statuses()
                .ok()
                .and_then(|v| {
                    v.into_iter()
                        .find(|s| s.slug == resolved_slug)
                        .map(|s| s.name_en)
                })
                .unwrap_or_else(|| resolved_slug.clone());
            c.delete_status(resolved_slug)?;
            if json {
                json_println!(serde_json::json!({ "ok": true }));
            } else {
                println!("{}", tf!("'{display}' 삭제됨", "'{display}' deleted"));
            }
        }
    }
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_template(c: &Backend, json: bool, sub: TemplateCmd) -> Result<()> {
    match sub {
        TemplateCmd::List => {
            let templates = c.templates_list()?;
            if json {
                json_println!(serde_json::json!({
                    "templates": templates.iter().map(|t| serde_json::json!({
                        "name": t.name,
                        "title": t.frontmatter.title,
                        "type": t.frontmatter.type_prefix,
                        "urgency": t.frontmatter.urgency,
                        "tags": t.frontmatter.tags,
                        "body_len": t.body.len(),
                    })).collect::<Vec<_>>(),
                }));
            } else if templates.is_empty() {
                println!(
                    "{}",
                    tf!(
                        "(템플릿 없음 — .guild/templates/{{name}}.md 작성)",
                        "(no templates — create .guild/templates/{{name}}.md)"
                    )
                );
            } else {
                let no_title = tf!("(제목 없음)", "(no title)");
                for t in &templates {
                    let mut meta = Vec::new();
                    if let Some(ty) = &t.frontmatter.type_prefix {
                        meta.push(format!("type={ty}"));
                    }
                    if let Some(u) = t.frontmatter.urgency {
                        meta.push(format!("urgency={u}"));
                    }
                    if !t.frontmatter.tags.is_empty() {
                        meta.push(format!("tags={}", t.frontmatter.tags.join(",")));
                    }
                    println!(
                        "{}  {}  {}",
                        t.name,
                        t.frontmatter.title.as_deref().unwrap_or(&no_title),
                        meta.join(" ")
                    );
                }
            }
        }
        TemplateCmd::Show { name } => {
            let t = c.template_load(&name)?;
            if json {
                json_println!(serde_json::json!({
                    "name": t.name,
                    "title": t.frontmatter.title,
                    "type": t.frontmatter.type_prefix,
                    "urgency": t.frontmatter.urgency,
                    "tags": t.frontmatter.tags,
                    "body": t.body,
                }));
            } else {
                let no_title = tf!("(제목 없음)", "(no title)");
                println!(
                    "# {} — {}",
                    t.name,
                    t.frontmatter.title.as_deref().unwrap_or(&no_title)
                );
                println!("{}", t.body);
            }
        }
        TemplateCmd::New {
            name,
            type_prefix,
            title,
            urgency,
            tags,
            file,
            force,
        } => {
            // 본문: --file > (파이프된) stdin > 빈 본문. tty 면 hang 방지 위해 stdin skip.
            let body = if let Some(p) = &file {
                read_content(Some(p.as_path()))?
            } else if !std::io::stdin().is_terminal() {
                read_content(None)?
            } else {
                String::new()
            };
            let tpl = openguild_core::repo::TemplateFile {
                name: name.clone(),
                frontmatter: openguild_core::repo::TemplateFrontmatter {
                    title,
                    type_prefix,
                    urgency,
                    tags,
                },
                body,
            };
            let path = c.template_save(&tpl, force)?;
            if json {
                json_println!(
                    serde_json::json!({ "ok": true, "name": name, "path": path.display().to_string() })
                );
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ 템플릿 '{name}' 저장 — {}",
                        "✓ template '{name}' saved — {}",
                        path.display()
                    )
                );
            }
        }
    }
    Ok(())
}

/// DEV-333: 도서관/규칙 태그 서브명령 — quest tag 와 같은 동작.
///
/// `list`/`add`/`remove`/`set` 의 의미와 출력 형식을 quest 와 일치시킨다
/// (공백 구분 인자 허용, add 는 dedupe + 순서 보존, set 은 인자 0개면 전체 제거).
fn run_doc_tag_cmd(
    label: &str,
    sub: TagCmd,
    json: bool,
    list: impl Fn(&str) -> Result<Vec<String>>,
    set: impl Fn(&str, Vec<String>) -> Result<Vec<String>>,
    edit_fn: impl Fn(&str, openguild_core::ops::TagEdit) -> Result<Vec<String>>,
) -> Result<()> {
    let flat = |v: &[String]| -> Vec<String> {
        v.iter()
            .flat_map(|t| t.split_whitespace().map(|s| s.to_string()))
            .collect()
    };
    let report = |id: &str, tags: &[String], empty_msg: &str| {
        if json {
            json_println!(serde_json::json!({ "ok": true, "id": id, "tags": tags }));
        } else if tags.is_empty() {
            println!("✓ {id} tags: {empty_msg}");
        } else {
            println!("✓ {id} tags: {}", tags.join(" "));
        }
    };
    match sub {
        TagCmd::List { slug } => {
            let tags = list(&slug)?;
            if json {
                json_println!(serde_json::json!({ "id": slug, "tags": tags }));
            } else if tags.is_empty() {
                println!("{}", tf!("(태그 없음)", "(no tags)"));
            } else {
                println!("{}", tags.join(" "));
            }
        }
        TagCmd::Add { slug, tags } => {
            let edit = openguild_core::ops::TagEdit {
                add: flat(&tags),
                remove: vec![],
            };
            let after = edit_fn(&slug, edit)?;
            report(&slug, &after, &tf!("(없음)", "(none)"));
        }
        TagCmd::Rm { slug, tags } => {
            let edit = openguild_core::ops::TagEdit {
                add: vec![],
                remove: flat(&tags),
            };
            let after = edit_fn(&slug, edit)?;
            report(&slug, &after, &tf!("(없음)", "(none)"));
        }
        TagCmd::Set { slug, tags } => {
            let after = set(&slug, flat(&tags))?;
            report(&slug, &after, &tf!("(모두 제거)", "(all removed)"));
        }
    }
    let _ = label;
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_rules(c: &Backend, json: bool, sub: RulesCmd) -> Result<()> {
    match sub {
        // DEV-333: 규칙 태그 — 코어/서버/GUI 에 있던 기능의 CLI 배선.
        RulesCmd::Tag { sub } => {
            return run_doc_tag_cmd(
                "rule",
                sub,
                json,
                |slug| c.rule_tag_list(slug),
                |slug, tags| c.rule_tag_set(slug, tags),
                |slug, edit| c.rule_tag_edit(slug, edit),
            );
        }
        RulesCmd::List { table } => {
            let entries = c.rules_list()?;
            ensure_table_json_exclusive(table, json)?;
            if json {
                json_println!(serde_json::json!({
                    "entries": entries.iter().map(|e| serde_json::json!({
                        "slug": e.slug,
                        "len": e.content.len(),
                    })).collect::<Vec<_>>(),
                }));
            } else if table {
                // 사용자 피드백: rule list 에 --table 누락 — 다른 목록 명령과 동일 렌더.
                // TAGS 는 한글 가능 → 마지막 컬럼(render_table 규칙).
                let rows: Vec<Vec<TableCell>> = entries
                    .iter()
                    .map(|e| {
                        vec![
                            (e.slug.clone(), None),
                            (e.content.lines().count().to_string(), None),
                            (e.content.len().to_string(), None),
                            (e.tags.join(" "), None),
                        ]
                    })
                    .collect();
                render_table(
                    &["SLUG", "LINES", "SIZE", "TAGS"],
                    &[false, true, true],
                    &rows,
                    "rules",
                );
            } else if entries.is_empty() {
                println!("{}", tf!("(규칙 없음)", "(no rules)"));
            } else {
                println!("Slug                  Lines  Size");
                for e in &entries {
                    let lines = e.content.lines().count();
                    println!("{:<22}{:>5}  {} bytes", e.slug, lines, e.content.len());
                }
            }
        }
        RulesCmd::Show { slug } => {
            let (content, version) = c.rules_get_versioned(&slug)?.ok_or_else(|| {
                anyhow::anyhow!(tf!("규칙 '{slug}' 없음", "rule '{slug}' not found"))
            })?;
            if json {
                json_println!(
                    serde_json::json!({ "slug": slug, "content": content, "version": version })
                );
            } else {
                print!("{content}");
                if !content.ends_with('\n') {
                    println!();
                }
            }
        }
        RulesCmd::Backlinks { id } => run_backlinks(c, HighlightScope::Rule, &id, json)?,
        RulesCmd::Highlight { sub } => run_highlight_cmd(c, HighlightScope::Rule, sub, json)?,
        RulesCmd::History { slug } => {
            let history = c.rule_history(&slug)?;
            print_sidecar_history(&history, json);
        }
        RulesCmd::Set {
            slug,
            file,
            base_version,
        } => {
            let content = read_content(file.as_deref())?;
            c.rules_set(&slug, content, base_version)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "slug": slug }));
            } else {
                println!("{}", tf!("✓ 규칙 '{slug}' 저장됨", "✓ rule '{slug}' saved"));
            }
        }
        RulesCmd::Create { slug, file, empty } => {
            let content = if empty {
                String::new()
            } else {
                read_content(file.as_deref())?
            };
            c.rules_create(&slug, content)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "slug": slug }));
            } else {
                println!(
                    "{}",
                    tf!("✓ 규칙 '{slug}' 생성됨", "✓ rule '{slug}' created")
                );
            }
        }
        RulesCmd::Delete { slug, force } => {
            if !force
                && !confirm_delete(
                    &tf!(
                        "규칙 '{slug}' 을 삭제할까요? (y/N) ",
                        "delete rule '{slug}'? (y/N) "
                    ),
                    "--force",
                )?
            {
                println!("{}", tf!("(취소)", "(cancelled)"));
                return Ok(());
            }
            c.rules_delete(&slug)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "slug": slug }));
            } else {
                println!(
                    "{}",
                    tf!("✓ 규칙 '{slug}' 삭제됨", "✓ rule '{slug}' deleted")
                );
            }
        }
        RulesCmd::Rename { slug, new_slug } => {
            c.rules_rename(&slug, &new_slug)?;
            if json {
                json_println!(serde_json::json!({
                    "ok": true, "from": slug, "to": new_slug,
                }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ '{slug}' → '{new_slug}' 이름 변경",
                        "✓ renamed '{slug}' → '{new_slug}'"
                    )
                );
            }
        }
    }
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_library(c: &Backend, json: bool, sub: LibraryCmd) -> Result<()> {
    match sub {
        LibraryCmd::List {
            table,
            folder,
            tag,
            query,
        } => {
            let books = c.library_list(folder.as_deref(), &tag, query.as_deref())?;
            ensure_table_json_exclusive(table, json)?;
            if json {
                println!("{}", json_str(&books));
            } else if table {
                // 폴더 path/제목은 한글 가변폭 가능 — 뒤쪽 컬럼에.
                let rows: Vec<Vec<TableCell>> = books
                    .iter()
                    .map(|b| {
                        vec![
                            (b.book_id.clone(), None),
                            (b.updated_at.clone(), None),
                            (
                                format!(
                                    "{}{}{}",
                                    if b.path.is_empty() { "" } else { "[" },
                                    b.path,
                                    if b.path.is_empty() { "" } else { "] " },
                                    // rhai 가 `Add<_> for String` 을 하나 더 들고
                                    // 오면서 `String + &String` 의 추론이 모호해졌다
                                    // ([[DEV-376]]). `&str` 로 못 박는다.
                                ) + b.title.as_str(),
                                None,
                            ),
                        ]
                    })
                    .collect();
                render_table(&["ID", "UPDATED", "TITLE"], &[false, false], &rows, "docs");
            } else if books.is_empty() {
                println!("{}", tf!("(도서관 문서 없음)", "(no library docs)"));
            } else {
                for b in &books {
                    let loc = if b.path.is_empty() {
                        String::new()
                    } else {
                        format!("  [{}]", b.path)
                    };
                    println!("{:<10} {}{}  ({})", b.book_id, b.title, loc, b.updated_at);
                }
            }
        }
        LibraryCmd::Show { id } => {
            let b = c.library_get(&id)?;
            if json {
                println!("{}", json_str(&b));
            } else {
                println!("{}  {}", b.book_id, b.title);
                let top_level = tf!("(최상위)", "(top level)");
                let loc = if b.path.is_empty() {
                    &top_level
                } else {
                    &b.path
                };
                println!("{}", tf!("  경로: {loc}", "  path: {loc}"));
                println!("  created: {}  updated: {}", b.created_at, b.updated_at);
                if b.version > 0 {
                    println!("  version: {}", b.version);
                }
                print_attachments(&b.attachments, "  ");
                if !b.body.is_empty() {
                    println!();
                    println!("{}", b.body);
                }
            }
        }
        LibraryCmd::Export { dest, folder, id } => {
            // DEV-441: 원격 길드는 서버가 같은 규칙으로 펼친 것을 zip 으로 받아 여기에 푼다.
            let l = match c {
                Backend::Local(l) => l,
                Backend::Http(h) => {
                    let written =
                        remote_library_export(h, &dest, folder.as_deref(), id.as_deref())?;
                    if json {
                        let items: Vec<_> = written
                            .iter()
                            .map(|(rel, path)| serde_json::json!({ "rel": rel, "path": path.display().to_string() }))
                            .collect();
                        json_println!(serde_json::json!({ "ok": true, "exported": items }));
                    } else {
                        for (rel, _) in &written {
                            println!("{rel}");
                        }
                        println!("{}", tf!("-- {} 개 파일", "-- {} files", written.len()));
                    }
                    return Ok(());
                }
            };
            let pick = match (&id, &folder) {
                (Some(i), _) => openguild_core::ops::library_export::Pick::Doc(i.clone()),
                (None, Some(f)) => openguild_core::ops::library_export::Pick::Folder(f.clone()),
                (None, None) => openguild_core::ops::library_export::Pick::Folder(String::new()),
            };
            let out =
                Backend::map_err(l.rt.block_on(openguild_core::ops::library_export::export(
                    &l.store,
                    &pick,
                    std::path::Path::new(&dest),
                )))?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "exported": out }));
            } else if out.is_empty() {
                println!(
                    "{}",
                    tf!("(내보낼 문서가 없습니다)", "(no documents to export)")
                );
            } else {
                for e in &out {
                    let att = if e.attachments > 0 {
                        tf!("  (첨부 {}개)", "  ({} attachments)", e.attachments)
                    } else {
                        String::new()
                    };
                    println!("{}  {}{att}", e.book_id, e.rel);
                }
                println!("{}", tf!("-- {} 개 문서", "-- {} documents", out.len()));
            }
        }
        LibraryCmd::Backlinks { id } => run_backlinks(c, HighlightScope::Library, &id, json)?,
        LibraryCmd::Highlight { sub } => run_highlight_cmd(c, HighlightScope::Library, sub, json)?,
        LibraryCmd::History { id } => {
            let history = c.library_history(&id)?;
            print_sidecar_history(&history, json);
        }
        LibraryCmd::New {
            title,
            file,
            folder,
        } => {
            let body = match file {
                Some(p) => std::fs::read_to_string(&p).with_context(|| {
                    tf!("파일 읽기 실패: {}", "failed to read file: {}", p.display())
                })?,
                None => String::new(),
            };
            let b = c.library_new(&title, &body, folder.as_deref().unwrap_or(""))?;
            if json {
                println!("{}", json_str(&b));
            } else {
                println!(
                    "{}",
                    tf!("✓ {} 생성됨 — {}", "✓ {} created — {}", b.book_id, b.title)
                );
            }
        }
        LibraryCmd::Update {
            id,
            title,
            file,
            folder,
            base_version,
        } => {
            if title.is_none() && file.is_none() && folder.is_none() {
                bail!(tf!(
                    "변경할 필드가 없습니다 — --title / --file / --path 지정",
                    "no fields to change — specify --title / --file / --path"
                ));
            }
            let body = match file {
                Some(p) => Some(std::fs::read_to_string(&p).with_context(|| {
                    tf!("파일 읽기 실패: {}", "failed to read file: {}", p.display())
                })?),
                None => None,
            };
            let b = c.library_update(
                &id,
                title.as_deref(),
                body.as_deref(),
                folder.as_deref(),
                base_version,
            )?;
            if json {
                println!("{}", json_str(&b));
            } else {
                println!(
                    "{}",
                    tf!("✓ {} 수정됨 — {}", "✓ {} updated — {}", b.book_id, b.title)
                );
            }
        }
        LibraryCmd::Delete { id, yes } => {
            if !yes
                && !confirm_delete(
                    &tf!(
                        "도서관 문서 '{id}' 을 삭제할까요? (y/N) ",
                        "delete library doc '{id}'? (y/N) "
                    ),
                    "--yes",
                )?
            {
                println!("{}", tf!("취소됨", "cancelled"));
                return Ok(());
            }
            c.library_delete(&id)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "book_id": id }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ '{id}' 삭제됨 (soft delete — 번호는 재사용되지 않음)",
                        "✓ '{id}' deleted (soft delete — the number is never reused)"
                    )
                );
            }
        }
        LibraryCmd::Folder { sub } => match sub {
            LibraryFolderCmd::List => {
                let folders = c.library_folder_list()?;
                if json {
                    println!("{}", json_str(&folders));
                } else if folders.is_empty() {
                    println!("{}", tf!("(폴더 없음)", "(no folders)"));
                } else {
                    for f in &folders {
                        println!("{}", f.path);
                    }
                }
            }
            LibraryFolderCmd::New { path } => {
                let f = c.library_folder_new(&path)?;
                if json {
                    println!("{}", json_str(&f));
                } else {
                    println!(
                        "{}",
                        tf!("✓ 폴더 '{}' 생성됨", "✓ folder '{}' created", f.path)
                    );
                }
            }
            LibraryFolderCmd::Delete { path, yes } => {
                if !yes
                    && !confirm_delete(
                        &tf!(
                            "폴더 '{path}' 을 삭제할까요? (y/N) ",
                            "delete folder '{path}'? (y/N) "
                        ),
                        "--yes",
                    )?
                {
                    println!("{}", tf!("취소됨", "cancelled"));
                    return Ok(());
                }
                let removed = c.library_folder_delete(&path)?;
                if json {
                    json_println!(
                        serde_json::json!({ "ok": true, "path": path, "removed": removed })
                    );
                } else if removed {
                    println!(
                        "{}",
                        tf!("✓ 폴더 '{path}' 삭제됨", "✓ folder '{path}' deleted")
                    );
                } else {
                    // BUG-300: 오류는 아니지만 아무 일도 안 일어났다 — 그대로 말한다.
                    println!(
                        "{}",
                        tf!(
                            "· 폴더 '{path}' 은 이미 없습니다",
                            "· folder '{path}' was already gone"
                        )
                    );
                }
            }
            LibraryFolderCmd::Move { from, to } => {
                let folders = c.library_folder_move(&from, &to)?;
                if json {
                    json_println!(serde_json::json!({
                        "ok": true, "from": from, "to": to,
                        "folders": folders.iter().map(|f| &f.path).collect::<Vec<_>>(),
                    }));
                } else {
                    println!(
                        "{}",
                        tf!(
                            "✓ 폴더 옮김: '{from}' → '{to}' (하위 폴더와 문서도 함께)",
                            "✓ folder moved: '{from}' → '{to}' (sub-folders and documents too)"
                        )
                    );
                }
            }
        },
        LibraryCmd::Attach { sub } => run_book_attach_cmd(c, sub, json)?,
        // DEV-333: 도서관 태그 — 코어/서버/GUI 에 있던 기능의 CLI 배선.
        LibraryCmd::Tag { sub } => run_doc_tag_cmd(
            "library",
            sub,
            json,
            |id| c.library_tag_list(id),
            |id, tags| c.library_tag_set(id, tags),
            |id, edit| c.library_tag_edit(id, edit),
        )?,
    }
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_notice(c: &Backend, json: bool, sub: NoticeCmd) -> Result<()> {
    use openguild_core::notices::Kind;
    let inbox = c.notices_get()?;
    match sub {
        NoticeCmd::List { unread } => {
            let shown = if unread {
                &inbox.notices[..inbox.unread]
            } else {
                &inbox.notices[..]
            };
            if json {
                println!(
                    "{}",
                    json_str(&serde_json::json!({
                        "notices": shown,
                        "unread": inbox.unread,
                        "unread_problems": inbox.unread_problems,
                    }))
                );
                return Ok(());
            }
            if shown.is_empty() {
                println!("{}", tf!("(알림 없음)", "(no notices)"));
                return Ok(());
            }
            for (i, n) in shown.iter().enumerate() {
                let mark = if i < inbox.unread { "*" } else { " " };
                let at = n.at.get(..16).unwrap_or(&n.at).replace('T', " ");
                let from = match (n.kind, &n.plugin) {
                    (Kind::Problem, _) => tf!("실패", "failure"),
                    (Kind::Notify, Some(p)) => p.clone(),
                    (Kind::Notify, None) => tf!("플러그인", "plugin"),
                };
                let to = n
                    .open
                    .as_ref()
                    .map(|o| match n.comment {
                        Some(c) => format!("  → {o} #{c}"),
                        None => format!("  → {o}"),
                    })
                    .unwrap_or_default();
                println!("{mark}{:>3}  {at}  [{from}] {}{to}", i + 1, n.text);
            }
        }
        NoticeCmd::Read => {
            if let Some(n) = inbox.notices.first() {
                c.notices_seen(&n.at)?;
            }
            if json {
                json_println!(serde_json::json!({ "ok": true, "read": inbox.unread }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "{} 개를 읽음으로 표시했습니다",
                        "marked {} as read",
                        inbox.unread
                    )
                );
            }
        }
        NoticeCmd::Clear => {
            let n = c.notices_clear()?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "removed": n }));
            } else {
                println!("{}", tf!("{} 개를 지웠습니다", "removed {}", n));
            }
        }
        NoticeCmd::Remove { numbers } => {
            // 먼저 다 확인한다 — 틀린 번호가 섞였는데 앞엣것만 지워지면 다시 고를 번호가 밀린다.
            let total = inbox.notices.len();
            if let Some(bad) = numbers.iter().find(|&&k| k == 0 || k > total) {
                anyhow::bail!(tf!(
                    "{bad} 번 알림이 없습니다 — `openguild notice list` 의 앞 번호(1~{total})를 쓰세요",
                    "no notice #{bad} — use a number from `openguild notice list` (1-{total})"
                ));
            }
            let mut picked: Vec<usize> = numbers;
            picked.sort_unstable();
            picked.dedup();
            for k in &picked {
                let n = &inbox.notices[k - 1];
                c.notices_dismiss(&n.at, &n.text)?;
            }
            if json {
                json_println!(serde_json::json!({ "ok": true, "removed": picked.len() }));
            } else {
                println!("{}", tf!("{} 개를 지웠습니다", "removed {}", picked.len()));
            }
        }
    }
    Ok(())
}

fn handle_worklog(c: &Backend, json: bool, sub: WorklogCmd) -> Result<()> {
    match sub {
        WorklogCmd::Show { date, from, to } => {
            // 기본 = 오늘 하루. --date 는 그 하루, --from/--to 는 기간.
            let (f, t) = match (date, from, to) {
                (Some(d), _, _) => (d.clone(), d),
                (None, Some(f), Some(t)) => (f, t),
                _ => {
                    let today = openguild_core::time::now_local_iso8601()[..10].to_string();
                    (today.clone(), today)
                }
            };
            let report = c.worklog_activities(&f, &t)?;
            if json {
                println!("{}", json_str(&report));
            } else {
                if f == t {
                    println!("{}", tf!("작업 기록 — {f}", "work log — {f}"));
                } else {
                    println!("{}", tf!("작업 기록 — {f} ~ {t}", "work log — {f} ~ {t}"));
                }
                // 하루 뷰면 그 날짜의 노트도 함께 (파일 있으면).
                if f == t
                    && let Ok(Some(note)) = c.worklog_note_get(&f)
                {
                    println!();
                    println!("{}", tf!("📝 노트:", "📝 note:"));
                    for line in note.lines() {
                        println!("  {line}");
                    }
                }
                println!();
                if report.activities.is_empty() {
                    println!("{}", tf!("(활동 없음)", "(no activity)"));
                } else {
                    let mut cur_date = String::new();
                    for a in &report.activities {
                        let d = a.ts.get(..10).unwrap_or("");
                        if f != t && d != cur_date {
                            cur_date = d.to_string();
                            println!("── {cur_date} ──");
                        }
                        let hm = a.ts.get(11..16).unwrap_or("--:--");
                        let badge = match a.kind.as_str() {
                            "status" => tf!("상태", "status"),
                            "type" => tf!("타입", "type"),
                            "comment" => tf!("댓글", "comment"),
                            "created" => tf!("생성", "created"),
                            other => other.to_string(),
                        };
                        let first = a.summary.lines().next().unwrap_or("");
                        println!("{hm}  {:<10} [{badge}] {first}", a.slug);
                    }
                    println!();
                    // DEV-288: 규칙/도서관 변경(doc_changes)도 요약에 — 0 이면 생략.
                    println!(
                        "{}",
                        tf!(
                            "요약: 상태변경 {} · 댓글 {} · 생성 {} · done 전환 {}",
                            "summary: status changes {} · comments {} · created {} · done transitions {}",
                            report.counts.status_changes,
                            report.counts.comments,
                            report.counts.created,
                            report.counts.done_transitions
                        )
                    );
                    if report.counts.doc_changes > 0 {
                        println!(
                            "{}",
                            tf!(
                                "        문서 변경(규칙·도서관) {}",
                                "        doc changes (rules · library) {}",
                                report.counts.doc_changes
                            )
                        );
                    }
                }
            }
        }
        WorklogCmd::Note { sub } => match sub {
            WorklogNoteCmd::Show { date } => {
                let content = c.worklog_note_get(&date)?;
                if json {
                    json_println!(serde_json::json!({ "date": date, "content": content }));
                } else {
                    match content {
                        Some(s) => print!("{s}{}", if s.ends_with('\n') { "" } else { "\n" }),
                        None => println!("{}", tf!("(노트 없음)", "(no note)")),
                    }
                }
            }
            WorklogNoteCmd::Set { date, file } => {
                let content = read_content(file.as_deref())?;
                c.worklog_note_set(&date, content)?;
                if json {
                    json_println!(serde_json::json!({ "ok": true, "date": date }));
                } else {
                    println!("{}", tf!("✓ {date} 노트 저장됨", "✓ {date} note saved"));
                }
            }
            WorklogNoteCmd::Clear { date } => {
                c.worklog_note_set(&date, String::new())?;
                if json {
                    json_println!(serde_json::json!({ "ok": true, "date": date }));
                } else {
                    println!("{}", tf!("✓ {date} 노트 삭제됨", "✓ {date} note cleared"));
                }
            }
        },
    }
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_backup(c: &Backend, json: bool, sub: BackupCmd) -> Result<()> {
    match sub {
        BackupCmd::New => {
            let info = c.create_backup()?;
            if json {
                json_println!(serde_json::json!({
                    "ok": true,
                    "timestamp": info.timestamp,
                    "size_bytes": info.size_bytes,
                    "path": info.path.to_string_lossy(),
                }));
            } else {
                println!(
                    "{}",
                    tf!(
                        "✓ snapshot 생성: {} ({} bytes)",
                        "✓ snapshot created: {} ({} bytes)",
                        openguild_core::snapshot::ts_to_local_display(&info.timestamp),
                        info.size_bytes
                    )
                );
                println!("  path: {}", info.path.display());
            }
        }
        BackupCmd::List => {
            let list = c.list_backups()?;
            if json {
                let arr: Vec<_> = list
                    .iter()
                    .map(|s| {
                        serde_json::json!({
                            "timestamp": s.timestamp,
                            "size_bytes": s.size_bytes,
                            "path": s.path.to_string_lossy(),
                        })
                    })
                    .collect();
                println!("{}", json_str(&arr));
            } else if list.is_empty() {
                println!(
                    "{}",
                    tf!("(사용 가능한 백업 없음)", "(no backups available)")
                );
                println!();
                println!(
                    "{}",
                    tf!(
                        "`openguild backup new` 로 생성하세요.",
                        "create one with `openguild backup new`."
                    )
                );
            } else {
                println!(
                    "{}",
                    tf!("백업 목록 (오래된 순):", "backup list (oldest first):")
                );
                for s in &list {
                    println!(
                        "  {} — {} bytes",
                        openguild_core::snapshot::ts_to_local_display(&s.timestamp),
                        s.size_bytes
                    );
                }
            }
        }
        BackupCmd::Rm { timestamp } => {
            c.delete_backup(&timestamp)?;
            if json {
                json_println!(serde_json::json!({ "ok": true, "deleted": timestamp }));
            } else {
                println!(
                    "{}",
                    tf!("✓ 백업 삭제: {timestamp}", "✓ backup deleted: {timestamp}")
                );
            }
        }
    }
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
/// DEV-436: 길드 밖 백업 파일로 복원. 무엇을 되돌리는지(시각 · 파일 수 · 어느 길드)를 먼저 보이고, 다른 길드의 것이면
/// `--force` 가 있어야 한다. 원격 모드는 거부 — 서버의 파일을 고를 수 없다.
fn handle_restore_file(c: &Backend, json: bool, file: &std::path::Path, force: bool) -> Result<()> {
    let Backend::Local(l) = c else {
        bail!(tf!(
            "파일로 복원은 로컬 모드에서만 됩니다 — 서버의 파일을 고를 수 없습니다",
            "restore from a file works in local mode only — the server's files cannot be picked"
        ));
    };
    let file = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let info =
        l.rt.block_on(openguild_core::snapshot::inspect_backup_file(
            &l.store.paths,
            &file,
        ))?;
    if !info.same_guild && !force {
        bail!(tf!(
            "다른 길드의 백업으로 보입니다(백업 안: {}) — 그래도 복원하려면 --force",
            "this looks like another guild's backup (inside: {}) — add --force to restore anyway",
            info.guilds.join(", ")
        ));
    }
    let info =
        l.rt.block_on(openguild_core::snapshot::restore_backup_file(
            &l.store, &file, force,
        ))?;
    if json {
        json_println!(serde_json::json!({ "ok": true, "restored_from": info }));
    } else {
        println!(
            "{}",
            tf!(
                "✓ {} 로 복원했습니다 — {} 에 만든 백업, 파일 {}개",
                "✓ restored from {} — backup made at {}, {} file(s)",
                info.path.display(),
                openguild_core::snapshot::ts_to_local_display(&info.timestamp),
                info.file_count
            )
        );
        println!(
            "{}",
            tf!(
                "복원 전 상태는 .guild/backups/.pre-restore/ 에 있습니다.",
                "the state before the restore is in .guild/backups/.pre-restore/."
            )
        );
    }
    Ok(())
}

fn handle_restore(c: &Backend, json: bool, to: Option<String>, at: Option<String>) -> Result<()> {
    if let Some(ts) = at {
        // DEV-022: 시점 복원 (journal replay).
        // DEV-210: `latest` 키워드 = 최신 스냅샷 + journal 전체 재적용
        // (= 최신 상태로 복구). 먼 미래 ISO 를 직접 칠 필요 없음.
        let is_latest = ts.eq_ignore_ascii_case("latest");
        let ts = resolve_at_keyword(&ts);
        let report = c.restore_to_point(&ts)?;
        if json {
            json_println!(serde_json::json!({
                "ok": true,
                "latest": is_latest,
                "replayed_to": report.target_ts,
                "applied": report.applied,
                "pre_backup": report.pre_backup,
            }));
        } else if is_latest {
            // 최신 복구 = 무손실(상태 동일) — 폐기 경고 없음.
            println!(
                "{}",
                tf!(
                    "✓ 최신 상태로 복구: 최신 스냅샷 + journal op {} 개 재적용",
                    "✓ restored to latest: latest snapshot + {} journal op(s) replayed",
                    report.applied
                )
            );
            println!();
            println!(
                "{}",
                tf!(
                    "참고: 파일 시스템 표시가 안 맞으면 `openguild reindex`.",
                    "note: if the file system view looks off, run `openguild reindex`."
                )
            );
        } else {
            println!(
                "{}",
                tf!(
                    "✓ 시점 복원 완료: {} 까지 journal op {} 개 재적용",
                    "✓ point-in-time restore complete: up to {} — {} journal op(s) replayed",
                    report.target_ts,
                    report.applied
                )
            );
            println!();
            if let Some(pb) = &report.pre_backup {
                // DEV-212: 폐기가 아니라 자동 백업으로 보존됨을 안내.
                println!(
                    "{}",
                    tf!(
                        "복원 전 상태는 스냅샷 {pb} 로 자동 백업되었습니다.",
                        "the pre-restore state was auto-backed up as snapshot {pb}."
                    )
                );
                println!(
                    "{}",
                    tf!(
                        "되돌리려면: openguild restore --to {pb}",
                        "to revert: openguild restore --to {pb}"
                    )
                );
            } else {
                println!(
                    "{}",
                    tf!(
                        "주의: 이 시점 이후의 변경은 폐기되었습니다.",
                        "note: changes made after this point have been discarded."
                    )
                );
            }
            println!(
                "{}",
                tf!(
                    "파일 시스템 표시가 안 맞으면 `openguild reindex`.",
                    "if the file system view looks off, run `openguild reindex`."
                )
            );
        }
    } else {
        let info = c.restore_backup(to)?;
        if json {
            json_println!(serde_json::json!({
                "ok": true,
                "restored_to": info.timestamp,
            }));
        } else {
            println!(
                "{}",
                tf!(
                    "✓ 복원 완료: {}",
                    "✓ restore complete: {}",
                    openguild_core::snapshot::ts_to_local_display(&info.timestamp)
                )
            );
            println!();
            println!(
                "{}",
                tf!(
                    "파일 진리원과 index.db 캐시를 snapshot 시점으로 복원했습니다.",
                    "the file source of truth and index.db cache were restored to the snapshot."
                )
            );
            println!(
                "{}",
                tf!("journal 은 보존됩니다.", "the journal is preserved.")
            );
        }
    }
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_migrate_to_files(c: &Backend, json: bool) -> Result<()> {
    let report = c.migrate_to_files()?;
    if json {
        json_println!(serde_json::json!({
            "ok": true,
            "legacy_db": report.legacy_db_path.display().to_string(),
            "quests_written": report.quests_written,
            "deleted_quests_included": report.deleted_quests_included,
            "types_updated": report.types_updated,
            "index_db_copied": report.index_db_copied,
        }));
    } else {
        println!("{}", tf!("✓ 마이그레이션 완료", "✓ migration complete"));
        println!("  legacy DB     : {}", report.legacy_db_path.display());
        println!(
            "{}",
            tf!(
                "  quests 작성   : {}",
                "  quests written : {}",
                report.quests_written
            )
        );
        println!(
            "  - alive       : {}",
            report.quests_written - report.deleted_quests_included
        );
        println!("  - soft-deleted: {}", report.deleted_quests_included);
        println!(
            "{}",
            tf!(
                "  types 갱신    : {} (counter)",
                "  types updated  : {} (counter)",
                report.types_updated
            )
        );
        println!(
            "  index.db      : {}",
            if report.index_db_copied {
                tf!("복사됨", "copied")
            } else {
                tf!(
                    "이미 존재 — 건드리지 않음",
                    "already exists — left untouched"
                )
            }
        );
    }
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_info(c: &Backend, json: bool, brief: bool) -> Result<()> {
    let i = c.info()?;
    let total = i.summary.quests_alive + i.summary.quests_deleted;
    let snap_total: u64 = i.snapshots.iter().map(|s| s.size_bytes).sum();
    let latest = i
        .snapshots
        .last()
        .map(|s| openguild_core::snapshot::ts_to_local_display(&s.timestamp))
        .unwrap_or_else(|| "(none)".to_string());
    let schema = i.summary.schema_version.as_deref();
    if json {
        json_println!(serde_json::json!({
            "guild": i.guild.name,
            "version": i.guild.version,
            "created_at": i.guild.created_at,
            "path": i.path.display().to_string(),
            "db_size_bytes": i.summary.db_size_bytes,
            "schema": schema,
            "quests_alive": i.summary.quests_alive,
            "quests_deleted": i.summary.quests_deleted,
            "snapshots": i.snapshots.len(),
            "snapshots_bytes": snap_total,
            "latest_snapshot": i.snapshots.last().map(|s| s.timestamp.clone()),
            "journal_ops": i.journal_total,
        }));
    } else if brief {
        println!(
            "guild={} quests={}/{} schema={} snapshots={} journal={}",
            i.guild.name,
            i.summary.quests_alive,
            total,
            schema.unwrap_or("(none)"),
            i.snapshots.len(),
            i.journal_total,
        );
    } else {
        println!(
            "guild   : {}  (v{}, created {})",
            i.guild.name, i.guild.version, i.guild.created_at
        );
        println!("path    : {}", i.path.display());
        println!();
        println!("db      : {} bytes", i.summary.db_size_bytes);
        println!("schema  : {}", schema.unwrap_or("(db not initialized)"));
        println!(
            "quests  : {} alive, {} deleted",
            i.summary.quests_alive, i.summary.quests_deleted
        );
        println!();
        println!(
            "snapshots: {} file(s), {} bytes total (latest: {})",
            i.snapshots.len(),
            snap_total,
            latest
        );
        println!("journal : {} ops since last snapshot", i.journal_total);
    }
    Ok(())
}

/// BUG-135: run() 스택 프레임 축소 — arm 지역값을 개별 함수 프레임으로.
fn handle_quest(c: &Backend, json: bool, sub: QuestCmd) -> Result<()> {
    match sub {
        QuestCmd::List {
            type_prefix,
            status,
            urgency,
            created_after,
            created_before,
            updated_after,
            updated_before,
            commented_after,
            commented_before,
            child_of,
            no_parent,
            has_prereq,
            no_prereq,
            has_child,
            no_child,
            search,
            title_only,
            search_comments,
            search_attachments,
            tag,
            query,
            sort,
            reverse,
            limit,
            offset,
            id_only,
            count,
            tree,
            table,
        } => {
            let q = ListQuery {
                r#type: vec_to_csv(type_prefix),
                status: vec_to_csv(status),
                urgency,
                created_after,
                created_before,
                updated_after,
                updated_before,
                commented_after,
                commented_before,
                child_of,
                no_parent,
                has_prereq,
                no_prereq,
                has_child,
                no_child,
                search,
                title_only,
                search_comments,
                search_attachments,
                tag: vec_to_csv(tag),
                q: query,
                sort: vec_to_csv(sort),
                reverse,
                limit,
                offset,
                // CLI 는 본문을 출력/검색에 쓰므로 slim 아님 (BUG-210).
                slim: false,
            };
            let quests = c.list_quests(&q)?;
            ensure_table_json_exclusive(table, json)?;
            if count {
                println!("{}", quests.len());
            } else if id_only && !json {
                for q in &quests {
                    println!("{}", q.quest_id);
                }
            } else if tree && !json {
                // DEV-065 (CLI tree mode): 부모 → 자식 들여쓰기 출력.
                print_quest_tree(&quests);
            } else if table {
                // DEV-211: 사람용 정렬 표.
                print_quest_table(&quests);
            } else {
                print_quest_list(&quests, json);
            }
        }
        QuestCmd::Search {
            query,
            title_only,
            limit,
            id_only,
            count,
        } => {
            // DEV-045: list --search 의 발견성을 위한 alias.
            // 동일 백엔드 호출. 사용자 친화적인 단일 인자만 받아 ListQuery 로 변환.
            //
            // REQ-010 의 영역 확장 옵션은 여기 두지 않는다 — 이 명령은 "간단히
            // 찾기" 용 alias 이고, 넓게 훑는 건 최상위 `openguild search`(REQ-009)
            // 가 이미 담당한다. 목록에서 걸러가며 보고 싶으면 `quest list` 를 쓴다.
            let q = ListQuery {
                search: Some(query),
                title_only,
                limit,
                ..Default::default()
            };
            let quests = c.list_quests(&q)?;
            if count {
                println!("{}", quests.len());
            } else if id_only {
                if json {
                    println!(
                        "{}",
                        json_str(
                            &quests
                                .iter()
                                .map(|q| q.quest_id.clone())
                                .collect::<Vec<_>>()
                        )
                    );
                } else {
                    for q in &quests {
                        println!("{}", q.quest_id);
                    }
                }
            } else {
                print_quest_list(&quests, json);
            }
        }
        QuestCmd::Show { slug, field, full } => {
            let d = c.quest_by_slug(&slug)?;
            match field.len() {
                0 => {
                    // DEV-347: 기본은 요약, 전체는 --full.
                    if full {
                        print_quest_detail(&d, json);
                    } else {
                        print_quest_summary(&d, json);
                    }
                }
                1 => {
                    let v = quest_field_value(&d, &field[0])?;
                    if json {
                        println!("{}", serde_json::to_string(&v).unwrap());
                    } else {
                        // raw — multi-line (description 등) 그대로.
                        println!("{v}");
                    }
                }
                _ => {
                    // DEV-347: 여러 필드 — JSON 은 객체, 텍스트는 `필드: 값`.
                    // 값이 여러 줄(description, 관계 목록)이면 라벨 아래로 들여쓴다.
                    let mut pairs: Vec<(String, String)> = Vec::new();
                    for name in &field {
                        pairs.push((name.clone(), quest_field_value(&d, name)?));
                    }
                    if json {
                        let map: serde_json::Map<String, serde_json::Value> = pairs
                            .into_iter()
                            .map(|(k, v)| (k, serde_json::Value::String(v)))
                            .collect();
                        json_println!(serde_json::Value::Object(map));
                    } else {
                        for (k, v) in pairs {
                            if v.contains('\n') {
                                println!("{k}:");
                                for line in v.lines() {
                                    println!("  {line}");
                                }
                            } else {
                                println!("{k}: {v}");
                            }
                        }
                    }
                }
            }
        }
        QuestCmd::History { slug } => {
            let d = c.quest_by_slug(&slug)?;
            let history = c.list_quest_history(d.quest.id)?;
            if json {
                println!("{}", json_str(&history));
            } else if history.is_empty() {
                println!("{}", tf!("(이력 없음)", "(no history)"));
            } else {
                // DEV-038 follow-up:
                // - status 값은 slug → name_en + status.color (DEV-042+).
                // - 절대 ts + 상대 ts (script 친화 + 가독성).
                // - change_status 는 op 라벨 생략 — old → new pill 이 이미
                //   "상태 변경" 의미를 시각적으로 나타냄 (이전 "상태" 라벨은
                //   매 줄마다 동일해서 노이즈). 다른 op (update_title 등)
                //   추가 시엔 `[op]` 형태로 표시.
                // - 끝에 총 항목 수 (`-- N entries`) — 절단 의심 방지.
                let statuses = c.quest_statuses().unwrap_or_default();
                let display = |raw: Option<&str>| -> String {
                    let Some(v) = raw else { return "∅".into() };
                    if let Some(s) = statuses.iter().find(|s| s.slug == v) {
                        return colorize(&s.name_en, &s.color);
                    }
                    if let Ok(id) = v.parse::<i64>()
                        && let Some(s) = statuses.iter().find(|s| s.id == id)
                    {
                        return colorize(&format!("{} (legacy id)", s.name_en), &s.color);
                    }
                    v.to_string()
                };
                for h in &history {
                    let old = display(h.old_value.as_deref());
                    let new = display(h.new_value.as_deref());
                    let rel =
                        openguild_core::time::format_relative(&h.ts).unwrap_or_else(|| "—".into());
                    if h.op == "change_status" {
                        println!("{}  {:<10} {} → {}", h.ts, rel, old, new);
                    } else {
                        // 미래의 다른 op — raw op 를 `[op]` 형태로.
                        println!("{}  {:<10} [{}] {} → {}", h.ts, rel, h.op, old, new);
                    }
                }
                let n = history.len();
                println!("-- {n} entries");
            }
        }
        QuestCmd::New {
            type_prefix,
            title,
            description,
            description_file,
            urgency,
            parent,
            prereq,
            template,
        } => {
            // DEV-222: --description-file 이면 UTF-8 파일에서 본문 읽기.
            let description = resolve_description_input(description, description_file)?;
            // DEV-060: 템플릿 merge — 명시 옵션 > 템플릿 값 > 기본.
            let tpl = match &template {
                Some(name) => Some(c.template_load(name)?),
                None => None,
            };
            let merged =
                merge_new_quest_inputs(type_prefix, title, description, urgency, tpl.as_ref())?;
            let (type_prefix, title, description, urgency, tpl_tags) = merged;

            let type_id = c.resolve_type_id(&type_prefix)?;
            let statuses = c.quest_statuses()?;
            let open_status = statuses
                .iter()
                .min_by_key(|s| s.sort_order)
                .ok_or_else(|| anyhow!("no quest statuses defined"))?;
            let parent_id = match parent {
                Some(p) => Some(c.id_of(&p)?),
                None => None,
            };
            // 선행 slug 는 **생성 전에** 전부 해석한다. 만든 뒤에 없는 slug 를
            // 발견하면 관계 없는 퀘스트만 남아 사용자가 뒤처리를 해야 한다.
            let prereq_ids: Vec<(String, i64)> = prereq
                .iter()
                .map(|p| c.id_of(p).map(|id| (p.clone(), id)))
                .collect::<Result<_>>()?;
            let body = CreateQuestRequest {
                quest_type_id: type_id,
                title,
                description,
                // DEV-048: slug 전용.
                status_slug: open_status.slug.clone(),
                urgency: Some(urgency),
                parent_quest_id: parent_id,
            };
            let q = c.create_quest(body)?;
            // DEV-060: 템플릿의 기본 tags 적용 (생성 직후 set).
            if !tpl_tags.is_empty()
                && let Err(e) = c.tag_set(&q.quest_id, tpl_tags)
            {
                eprintln!(
                    "[openguild] {}",
                    tf!(
                        "warn: 템플릿 tags 적용 실패 — {e:#}",
                        "warn: failed to apply template tags — {e:#}"
                    )
                );
            }
            // 선행 관계 연결. 여기서 실패하면 **에러로 알린다** — 조용히 넘어가면
            // "걸었다고 생각했는데 안 걸린" 상태가 되어 원래 문제로 되돌아간다.
            for (slug, pid) in &prereq_ids {
                c.add_prerequisite(q.id, *pid)
                    .with_context(|| format!("선행 퀘스트 연결 실패: {slug}"))?;
            }
            // 생성 응답(QuestRow)에는 prerequisites 필드가 없다 — 방금 건 관계가
            // 어디에도 안 보이면 사용자는 안 걸렸다고 읽는다. 사람이 보는 출력에만
            // 한 줄 덧붙인다(JSON 은 스키마를 바꾸지 않는다 — 파싱하는 쪽이 깨진다).
            if !json && !prereq_ids.is_empty() {
                let names: Vec<&str> = prereq_ids.iter().map(|(s, _)| s.as_str()).collect();
                println!("{}", tf!("  선행 + {}", "  prereq + {}", names.join(", ")));
            }
            // multi-line description 도 그대로 보여줘 사용자가 "잘렸다" 오해 방지.
            print_quest_full(&q, json);
        }
        QuestCmd::Update {
            slug,
            title,
            description,
            description_file,
            urgency,
            base_version,
            dry_run,
        } => {
            // DEV-222: --description-file 이면 UTF-8 파일에서 본문 읽기.
            let description = resolve_description_input(description, description_file)?;
            let detail = c.quest_by_slug(&slug)?;
            let id = detail.quest.id;

            if dry_run {
                if json {
                    let mut diff = serde_json::Map::new();
                    if let Some(t) = &title {
                        diff.insert(
                            "title".into(),
                            serde_json::json!({ "from": detail.quest.title, "to": t }),
                        );
                    }
                    if let Some(d) = &description {
                        diff.insert(
                            "description".into(),
                            serde_json::json!({
                                "from": detail.quest.description,
                                "to": d,
                            }),
                        );
                    }
                    if let Some(u) = urgency {
                        diff.insert(
                            "urgency".into(),
                            serde_json::json!({ "from": detail.quest.urgency, "to": u }),
                        );
                    }
                    json_println!(serde_json::json!({
                        "dry_run": true,
                        "slug": slug,
                        "changes": diff,
                    }));
                } else {
                    println!("[dry-run] update {slug}");
                    if let Some(t) = &title {
                        println!("  title:       {:?} → {:?}", detail.quest.title, t);
                    }
                    if let Some(d) = &description {
                        let from = detail.quest.description.as_deref().unwrap_or("");
                        println!("  description: {from:?} → {d:?}");
                    }
                    if let Some(u) = urgency {
                        // DEV-046: urgency 색 적용 (양쪽).
                        println!(
                            "  urgency:     {} → {}",
                            colorize(
                                &detail.quest.urgency.to_string(),
                                urgency_color(detail.quest.urgency)
                            ),
                            colorize(&u.to_string(), urgency_color(u))
                        );
                    }
                    if title.is_none() && description.is_none() && urgency.is_none() {
                        println!("  (no fields to change)");
                    }
                }
                return Ok(());
            }

            let body = UpdateQuestRequest {
                title,
                description,
                urgency,
                // DEV-435: 번호를 줬으면 그사이 바뀐 것을 덮지 않는다. 편집하던 번호(slug)도 실어 타입이 바뀐 퀘스트에
                // 조용히 저장되지 않게.
                base_version,
                expected_id: base_version.map(|_| slug.clone()),
                ..Default::default()
            };
            let q = c.update_quest(id, body)?;
            // description 변경 가능성 있음 → multi-line 전체 표시.
            print_quest_full(&q, json);
        }
        QuestCmd::Delete {
            slug,
            cascade,
            dry_run,
            yes,
        } => {
            // 어떤 영향이 있는지 detail 로 미리 본다 (dry-run / 사용자 확인용)
            let detail = c.quest_by_slug(&slug)?;
            let cascade_set: std::collections::HashSet<&str> =
                cascade.iter().map(|s| s.as_str()).collect();
            let cascade_subs: Vec<&Quest> = detail
                .children
                .iter()
                .filter(|s| cascade_set.contains(s.quest_id.as_str()))
                .collect();
            let detached_subs: Vec<&Quest> = detail
                .children
                .iter()
                .filter(|s| !cascade_set.contains(s.quest_id.as_str()))
                .collect();
            let actual_subs: std::collections::HashSet<&str> = detail
                .children
                .iter()
                .map(|s| s.quest_id.as_str())
                .collect();
            let invalid_cascade: Vec<&String> = cascade
                .iter()
                .filter(|c| !actual_subs.contains(c.as_str()))
                .collect();

            // dry-run: 무조건 출력만, 변경 X
            if dry_run {
                if json {
                    json_println!(serde_json::json!({
                        "dry_run": true,
                        "would_delete": detail.quest.quest_id,
                        "cascade_delete": cascade_subs.iter().map(|s| &s.quest_id).collect::<Vec<_>>(),
                        "detach_children": detached_subs.iter().map(|s| &s.quest_id).collect::<Vec<_>>(),
                        "unaffected_prerequisites": detail.prerequisites.iter().map(|s| &s.quest_id).collect::<Vec<_>>(),
                        "invalid_cascade": invalid_cascade,
                    }));
                } else {
                    println!(
                        "[dry-run] would delete {} ({})",
                        detail.quest.quest_id, detail.quest.title
                    );
                    if !cascade_subs.is_empty() {
                        println!(
                            "[dry-run] cascade delete: {}",
                            cascade_subs
                                .iter()
                                .map(|s| s.quest_id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    if !detached_subs.is_empty() {
                        println!(
                            "[dry-run] detach (parent → null): {}",
                            detached_subs
                                .iter()
                                .map(|s| s.quest_id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    if !detail.prerequisites.is_empty() {
                        println!(
                            "[dry-run] unaffected prerequisites: {}",
                            detail
                                .prerequisites
                                .iter()
                                .map(|s| s.quest_id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    for c in &invalid_cascade {
                        eprintln!(
                            "warning: cascade target '{c}' is not a direct child of {}",
                            detail.quest.quest_id
                        );
                    }
                }
                return Ok(());
            }

            // 실제 삭제는 --yes 필수
            if !yes {
                return Err(anyhow!(tf!(
                    "delete 는 위험한 작업입니다. 영향 확인은 --dry-run, 실제 실행은 --yes 를 명시하세요.",
                    "delete is a destructive operation. Use --dry-run to preview the impact, --yes to actually run it."
                )));
            }

            let id = detail.quest.id;
            let mut cascade_ids = Vec::new();
            for s in &cascade {
                cascade_ids.push(c.id_of(s)?);
            }
            c.delete_quest(id, &cascade_ids)?;
            if json {
                json_println!(serde_json::json!({
                    "ok": true,
                    "deleted": slug,
                    "cascade_deleted": cascade_subs.iter().map(|s| &s.quest_id).collect::<Vec<_>>(),
                    "detached": detached_subs.iter().map(|s| &s.quest_id).collect::<Vec<_>>(),
                }));
            } else {
                println!("deleted {slug}");
                if !cascade_subs.is_empty() {
                    println!(
                        "  cascade-deleted: {}",
                        cascade_subs
                            .iter()
                            .map(|s| s.quest_id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                if !detached_subs.is_empty() {
                    println!(
                        "  detached: {}",
                        detached_subs
                            .iter()
                            .map(|s| s.quest_id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
        }
        QuestCmd::Deleted { table } => {
            let quests = c.list_deleted_quests()?;
            // BUG-251: 여기는 `table && !json` 이라 **세 번째** 동작이었다 —
            // 에러도 무시도 아니고 조용히 json 을 우선했다.
            ensure_table_json_exclusive(table, json)?;
            if table && !json {
                print_quest_table(&quests);
            } else {
                print_quest_list(&quests, json);
            }
        }
        QuestCmd::Restore { slug } => {
            // alive 목록엔 없으니 deleted 목록에서 slug → id 매칭
            let deleted = c.list_deleted_quests()?;
            let q = deleted.iter().find(|q| q.quest_id == slug).ok_or_else(|| {
                anyhow!(tf!(
                    "'{slug}' is not in the deleted list (또는 이미 alive)",
                    "'{slug}' is not in the deleted list (or is already alive)"
                ))
            })?;
            let restored = c.restore_quest(q.id)?;
            print_quest(&restored, json);
        }
        QuestCmd::Status { slug, status } => {
            if let Some(target) = status {
                // DEV-044: deprecated 변경 호출 — `move` 권장 알림.
                eprintln!(
                    "{}",
                    tf!(
                        "warning: `quest status <slug> <status>` 는 deprecated. \
                         앞으로는 `quest move <slug> <status>` 사용 (혼란 방지).",
                        "warning: `quest status <slug> <status>` is deprecated. \
                         Use `quest move <slug> <status>` instead (avoids ambiguity)."
                    )
                );
                change_status_with_noop_notice(c, &slug, &target, json)?;
            } else {
                // 출력 전용 — 현재 상태만.
                // DEV-046: JSON 에서 status_id 제거 (positional id 는 외부
                // 클라이언트가 참조하면 안 됨). slug 가 stable identifier.
                let d = c.quest_by_slug(&slug)?;
                if json {
                    let payload = serde_json::json!({
                        "quest_id": d.quest.quest_id,
                        "status_slug": d.quest.status_slug,
                        "status_name_en": d.quest.status_name_en,
                        "status_name_ko": d.quest.status_name_ko,
                    });
                    println!("{}", json_str(&payload));
                } else {
                    println!(
                        "{}  {} ({})",
                        colorize(&d.quest.quest_id, &d.quest.type_color),
                        colorize(&d.quest.status_name_en, &d.quest.status_color),
                        d.quest.status_name_ko
                    );
                }
            }
        }
        QuestCmd::Move { slug, status } => {
            // DEV-044: 변경 전용. status 와 동일한 helper 사용.
            change_status_with_noop_notice(c, &slug, &status, json)?;
        }
        QuestCmd::Retype { slug, type_prefix } => {
            let detail = c.quest_by_slug(&slug)?;
            if detail
                .quest
                .type_prefix
                .eq_ignore_ascii_case(type_prefix.trim())
            {
                if json {
                    println!("{}", json_str(&detail.quest));
                } else {
                    println!(
                        "{}",
                        tf!(
                            "(이미 {} 타입입니다 — 변경 없음)",
                            "(already a {} quest — no change)",
                            detail.quest.type_prefix
                        )
                    );
                    print_quest_line(&detail.quest);
                }
            } else {
                let q = c.change_type(detail.quest.id, type_prefix.trim())?;
                if !json {
                    println!("{} → {}", detail.quest.quest_id, q.quest_id);
                }
                print_quest(&q, json);
            }
        }
        QuestCmd::Start { slug } => {
            // REQ-005: 정규 slug 를 직접 넘긴다. 예전엔 표시명("In Progress")을
            // 넘기고 `resolve_status_slug` 의 정규화에 기댔는데, slug 를 rename
            // 하고 name_en 도 바뀌면 3단계 fallback 까지 실패해 깨진다. 의도가
            // "이 정규 상태로 옮긴다" 이므로 그대로 표현하는 편이 낫다.
            change_status_with_noop_notice(c, &slug, "in_progress", json)?;
        }
        QuestCmd::Done { slug } => {
            change_status_with_noop_notice(c, &slug, "done", json)?;
        }
        QuestCmd::Reopen { slug } => {
            change_status_with_noop_notice(c, &slug, "open", json)?;
        }
        QuestCmd::Parent {
            slug,
            parent,
            detach,
        } => {
            if detach && parent.is_some() {
                return Err(anyhow!(tf!(
                    "--detach 와 parent 인자를 동시에 사용할 수 없음",
                    "--detach and the parent argument cannot be used together"
                )));
            }
            let id = c.id_of(&slug)?;
            let parent_id = if detach {
                None
            } else {
                match parent {
                    Some(p) => Some(c.id_of(&p)?),
                    None => {
                        return Err(anyhow!(tf!(
                            "부모 슬러그를 지정하거나 --detach 를 사용하세요",
                            "specify a parent slug or use --detach"
                        )));
                    }
                }
            };
            let q = c.change_parent(id, parent_id)?;
            print_quest(&q, json);
        }
        QuestCmd::Due {
            slug,
            desired,
            required,
            clear_desired,
            clear_required,
        } => {
            let id = c.id_of(&slug)?;
            let any_change =
                desired.is_some() || required.is_some() || clear_desired || clear_required;
            if !any_change {
                // 조회만.
                let d = c.quest_by_slug(&slug)?;
                let q = d.quest;
                if json {
                    let payload = serde_json::json!({
                        "quest_id": q.quest_id,
                        "desired_due": q.desired_due,
                        "required_due": q.required_due,
                    });
                    println!("{}", json_str(&payload));
                } else {
                    let none_label = tf!("(없음)", "(none)");
                    println!(
                        "{}  desired_due: {}  required_due: {}",
                        colorize(&q.quest_id, &q.type_color),
                        q.desired_due.as_deref().unwrap_or(&none_label),
                        q.required_due.as_deref().unwrap_or(&none_label),
                    );
                }
            } else {
                // DEV-076: Some(Some(d)) = 설정, Some(None) = 해제, None = no-op.
                let desired_arg: Option<Option<String>> = if clear_desired {
                    Some(None)
                } else {
                    desired.map(Some)
                };
                let required_arg: Option<Option<String>> = if clear_required {
                    Some(None)
                } else {
                    required.map(Some)
                };
                let q = c.set_due_dates(id, desired_arg, required_arg)?;
                if json {
                    let payload = serde_json::json!({
                        "quest_id": q.quest_id,
                        "desired_due": q.desired_due,
                        "required_due": q.required_due,
                    });
                    println!("{}", json_str(&payload));
                } else {
                    let none_label = tf!("(없음)", "(none)");
                    println!(
                        "{}  desired_due: {}  required_due: {}",
                        colorize(&q.quest_id, &q.type_color),
                        q.desired_due.as_deref().unwrap_or(&none_label),
                        q.required_due.as_deref().unwrap_or(&none_label),
                    );
                }
            }
        }
        // DEV-100: quest / campaign 공용 핸들러로 위임.
        QuestCmd::Comment { sub } => run_comment_cmd(c, CommentScope::Quest, sub, json)?,
        QuestCmd::Attach { sub } => run_attach_cmd(c, CommentScope::Quest, sub, json)?,
        QuestCmd::Memo { sub } => run_memo_cmd(c, CommentScope::Quest, sub, json)?,
        QuestCmd::Backlinks { id } => run_backlinks(c, HighlightScope::Quest, &id, json)?,
        QuestCmd::Highlight { sub } => run_highlight_cmd(c, HighlightScope::Quest, sub, json)?,
        QuestCmd::Tag { sub } => match sub {
            TagCmd::List { slug } => {
                let tags = c.tag_list(&slug)?;
                if json {
                    json_println!(serde_json::json!({ "slug": slug, "tags": tags }));
                } else if tags.is_empty() {
                    println!("{}", tf!("(태그 없음)", "(no tags)"));
                } else {
                    println!("{}", tags.join(" "));
                }
            }
            TagCmd::Add {
                slug,
                tags: new_tags,
            } => {
                // 공백 split — 공백 구분 한 인자도 지원.
                let add = new_tags
                    .iter()
                    .flat_map(|t| t.split_whitespace().map(|s| s.to_string()))
                    .collect();
                let existing = c.tag_edit(
                    &slug,
                    openguild_core::ops::TagEdit {
                        add,
                        remove: vec![],
                    },
                )?;
                if json {
                    json_println!(
                        serde_json::json!({ "ok": true, "slug": slug, "tags": existing })
                    );
                } else {
                    println!("✓ {slug} tags: {}", existing.join(" "));
                }
            }
            TagCmd::Rm { slug, tags: remove } => {
                let remove = remove
                    .iter()
                    .flat_map(|t| t.split_whitespace().map(|s| s.to_string()))
                    .collect();
                let after = c.tag_edit(
                    &slug,
                    openguild_core::ops::TagEdit {
                        add: vec![],
                        remove,
                    },
                )?;
                if json {
                    json_println!(serde_json::json!({ "ok": true, "slug": slug, "tags": after }));
                } else if after.is_empty() {
                    println!("✓ {slug} tags: {}", tf!("(없음)", "(none)"));
                } else {
                    println!("✓ {slug} tags: {}", after.join(" "));
                }
            }
            TagCmd::Set {
                slug,
                tags: new_tags,
            } => {
                // 공백 구분 인자도 split.
                let flat: Vec<String> = new_tags
                    .iter()
                    .flat_map(|t| t.split_whitespace().map(|s| s.to_string()))
                    .collect();
                c.tag_set(&slug, flat.clone())?;
                if json {
                    json_println!(serde_json::json!({ "ok": true, "slug": slug, "tags": flat }));
                } else if flat.is_empty() {
                    println!("✓ {slug} tags: {}", tf!("(모두 제거)", "(all removed)"));
                } else {
                    println!("✓ {slug} tags: {}", flat.join(" "));
                }
            }
        },
        QuestCmd::Prereq { sub } => match sub {
            PrereqCmd::Add { slug, prereq } => {
                let id = c.id_of(&slug)?;
                let pid = c.id_of(&prereq)?;
                c.add_prerequisite(id, pid)?;
                if json {
                    json_println!(serde_json::json!({ "ok": true, "added": prereq, "to": slug }));
                } else {
                    println!("{slug} prereq + {prereq}");
                }
            }
            PrereqCmd::Rm { slug, prereq } => {
                let id = c.id_of(&slug)?;
                let pid = c.id_of(&prereq)?;
                c.remove_prerequisite(id, pid)?;
                if json {
                    json_println!(
                        serde_json::json!({ "ok": true, "removed": prereq, "from": slug })
                    );
                } else {
                    println!("{slug} prereq - {prereq}");
                }
            }
        },
    }
    Ok(())
}

fn main() {
    // DEV-401: 플러그인 훅이 부른 CLI 면 그 목록을 이 프로세스의 모든 변경에 싣는다 — 같은 훅이
    // 다시 불리지 않게. 사람이 친 명령에는 이 환경변수가 없다.
    openguild_core::events::origin::set_process_default(
        openguild_core::events::origin::Origin::from_env(),
    );
    // BUG-135: debug(opt-level=0) 빌드에서 clap derive 가 생성한 Command 빌더
    // 함수 한 개의 스택 프레임이 Windows 메인 스레드 기본 스택(1MB)을 초과해
    // 어떤 명령이든(--help 포함) 진입 즉시 stack overflow. opt-level=0 은
    // lifetime 마커가 없어 LLVM stack coloring 이 임시값 슬롯을 병합하지 못하고,
    // 수백 개 Arg 빌더 체인의 임시값이 전부 합산되기 때문. 매크로 생성 코드라
    // 함수 분리가 불가능 — rustc 자신도 쓰는 관용구대로 넉넉한 스택의 별도
    // 스레드에서 실행한다. (release 는 슬롯 병합 + 인라이닝으로 프레임이 작아
    // 원래도 문제없음. Linux 는 메인 스택 8MB 라 드러나지 않았을 뿐.)
    // BUG-367: `openguild … | head` 처럼 읽는 쪽이 먼저 닫으면 `println!` 이 panic 한다. 출력은
    // 읽는 쪽이 원한 만큼 이미 나갔으니 조용히 끝낸다(ripgrep 처럼 exit 0). SIGPIPE 를 기본값으로
    // 되돌리는 흔한 방법은 쓰지 않는다 — `run` 훅의 자식이 먼저 끝나면 그 stdin 에 쓰다가 CLI
    // 가 통째로 죽는다. 이 panic 만 골라 메시지를 지우고, 나머지는 원래대로 보인다.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !is_closed_stdout_panic(info.payload()) {
            default_hook(info);
        }
    }));
    let result = std::thread::Builder::new()
        .name("run".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(run)
        .expect("run 스레드 spawn 실패")
        .join()
        .unwrap_or_else(|p| {
            if is_closed_stdout_panic(p.as_ref()) {
                std::process::exit(0);
            }
            std::panic::resume_unwind(p)
        });
    if let Err(e) = result {
        // DEV-465: 플러그인이 대신 처리했다(댓글 명령 등) — 남긴 것은 없지만 실패가 아니다.
        if let Some(openguild_core::AppError::Instead(msg)) =
            e.downcast_ref::<openguild_core::AppError>()
        {
            println!(
                "{}",
                tf!(
                    "플러그인이 대신 처리했습니다 — {msg}",
                    "a plugin handled it instead — {msg}"
                )
            );
            return;
        }
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

/// BUG-367: 닫힌 stdout 에 쓰다 난 panic 인가. 문구는 std 의 `print_to` 가 만드는 것이고, 오류
/// 번호는 OS 문구가 번역돼도(윈도우 한국어) 그대로라 번호로 가린다 — 32 = EPIPE, 232 = 윈도우
/// ERROR_NO_DATA("파이프를 닫는 중입니다").
fn is_closed_stdout_panic(payload: &(dyn std::any::Any + Send)) -> bool {
    let msg = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("");
    msg.starts_with("failed printing to stdout")
        && (msg.contains("(os error 32)") || msg.contains("(os error 232)"))
}

// ─────────────────────────── 테스트 ───────────────────────────

#[cfg(test)]
mod tests {

    // BUG-326: 열 맞춤은 글자 수가 아니라 터미널 칸 수 기준이어야 한다.
    #[test]
    fn padding_counts_terminal_columns_not_characters() {
        use unicode_width::UnicodeWidthStr;
        // 한글은 글자 1개가 두 칸. 글자 수로 맞추던 때는 이 둘이 9칸 / 12칸으로 갈렸다.
        let w = super::max_width(["긴명령", "시험플러그인", "되부르기"].into_iter());
        assert_eq!(w, 12, "가장 넓은 것은 시험플러그인 6자 = 12칸");
        for name in ["긴명령", "시험플러그인", "되부르기"] {
            assert_eq!(
                super::pad_to_width(name, w).width(),
                w,
                "{name} 이 {w}칸으로 안 맞음"
            );
        }
    }

    #[test]
    fn padding_still_works_for_ascii_and_mixed() {
        use unicode_width::UnicodeWidthStr;
        let names = ["a-short", "a-much-longer-plugin-name", "섞인-mixed-이름"];
        let w = super::max_width(names.into_iter());
        for name in names {
            assert_eq!(super::pad_to_width(name, w).width(), w, "{name}");
        }
    }

    // DEV-451: 캠페인 · 도서관 목록도 -q — `-` 로 시작하는 쿼리를 옵션으로 읽지 않는다.
    #[test]
    fn campaign_and_library_lists_take_a_query() {
        let cli = Cli::try_parse_from([
            "openguild",
            "campaign",
            "list",
            "-q",
            "-status:done end:overdue",
        ])
        .unwrap();
        match cli.command {
            Command::Campaign {
                sub: CampaignCmd::List { query, .. },
            } => {
                assert_eq!(query.as_deref(), Some("-status:done end:overdue"))
            }
            _ => panic!(),
        }
        let cli = Cli::try_parse_from([
            "openguild",
            "library",
            "list",
            "--folder",
            "설계",
            "--query",
            "-tag:초안",
        ])
        .unwrap();
        match cli.command {
            Command::Library {
                sub: LibraryCmd::List { query, folder, .. },
            } => {
                assert_eq!(query.as_deref(), Some("-tag:초안"));
                assert_eq!(folder.as_deref(), Some("설계"));
            }
            _ => panic!(),
        }
    }

    // BUG-353: 표의 앞 컬럼에도 한글이 온다(상태 `테스트 중`). 마지막 컬럼이 같은 칸에서 시작해야 한다.
    #[test]
    fn table_columns_line_up_with_korean_in_front_columns() {
        use unicode_width::UnicodeWidthStr;
        let cell = |t: &str| (t.to_string(), None);
        let rows = vec![
            vec![
                cell("DEV-1"),
                cell("테스트 중"),
                cell("2"),
                cell("제목 하나"),
            ],
            vec![cell("BUG-12"), cell("Open"), cell("10"), cell("두 번째")],
            vec![cell("REQ-3"), cell("진행 중"), cell("3"), cell("셋")],
        ];
        let headers = ["ID", "STATUS", "URG", "TITLE"];
        let lines = super::table_lines(&headers, &[false, false, true, false], &rows);
        let starts: Vec<usize> = lines
            .iter()
            .filter(|l| !l.starts_with('─'))
            .map(|l| {
                let (head, _) = l.rsplit_once("  ").unwrap();
                head.width() + 2
            })
            .collect();
        let shown = lines.join("\n");
        assert!(
            starts.windows(2).all(|w| w[0] == w[1]),
            "마지막 컬럼 시작 칸 {starts:?}\n{shown}"
        );
        // 숫자는 오른쪽 맞춤 — 2 와 10 의 끝이 같다.
        assert!(lines[2].contains("테스트 중    2  제목"), "{}", lines[2]);
        assert!(lines[3].contains("Open        10  두"), "{}", lines[3]);
        // 가로줄은 머리글 칸 수만큼(한글 머리글이어도 짧아지지 않게).
        assert_eq!(lines[1].chars().count(), lines[0].width().max(10));
    }

    #[test]
    fn padding_leaves_overlong_text_alone() {
        // 폭을 넘으면 자르지 않는다 — 잘라 봐야 읽을 수 없다.
        assert_eq!(super::pad_to_width("시험플러그인", 3), "시험플러그인");
    }
    use super::*;

    /// DEV-387: 배포하는 스킬이 실제로 있는지.
    ///
    /// 스킬은 `skills/*/SKILL.md` 로 **발견**된다 — 폴더 이름을 바꾸거나
    /// frontmatter 를 빠뜨리면 그 스킬이 조용히 없는 것이 된다. 에이전트는
    /// "그런 기능 없다" 고 답하고, 아무도 오류를 못 본다.
    #[test]
    fn shipped_skills_are_discoverable() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../skills/openguild-plugin/skills");
        if !root.exists() {
            return; // 크레이트만 따로 배포된 경우
        }
        for name in ["openguild", "openguild-plugins"] {
            let f = root.join(name).join("SKILL.md");
            let body = std::fs::read_to_string(&f)
                .unwrap_or_else(|_| panic!("스킬이 없다: {}", f.display()));
            assert!(
                body.starts_with("---\n"),
                "{name}: frontmatter 가 없으면 스킬로 안 잡힌다"
            );
            assert!(
                body.contains(&format!("\nname: {name}\n")),
                "{name}: frontmatter 의 name 이 폴더 이름과 달라 로드가 어긋난다"
            );
            let desc = body
                .lines()
                .find(|l| l.starts_with("description:"))
                .unwrap_or_else(|| panic!("{name}: description 이 없으면 언제 쓸지 모른다"));
            assert!(
                desc.len() > 80,
                "{name}: description 이 너무 짧다 — 언제 쓰는 스킬인지가 담겨야 한다"
            );
        }
    }

    /// BUG-324: 스킬이 **지금 형식**을 가르치는지.
    ///
    /// 정의 파일은 [[DEV-403]] 에서 `plugin.json` → `plugin.toml` 로 바뀌었고, 옛 이름은
    /// 이제 적재가 **거부**한다. 그런데 제작 스킬은 갱신에서 빠져 1년 가까이 옛 형식을
    /// 가르치고 있었다 — 그대로 따라 만들면 안 돌아가는데, 문서가 틀렸다는 신호는
    /// 어디에도 없었다. reference 쪽은 새로 썼는데 스킬만 남은 것이다.
    ///
    /// 낱말 몇 개를 보는 얕은 검사지만, 이번에 놓친 것이 정확히 그 층이다 — 형식이
    /// 바뀌었는데 스킬이 옛 이름을 그대로 들고 있는 것.
    #[test]
    fn the_plugin_skill_teaches_the_current_format() {
        let f = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../skills/openguild-plugin/skills/openguild-plugins/SKILL.md");
        if !f.exists() {
            return; // 크레이트만 따로 배포된 경우
        }
        let body = std::fs::read_to_string(&f).unwrap();
        assert!(
            !body.contains("plugin.json"),
            "스킬이 `plugin.json` 을 가르친다 — 지금은 적재가 거부하는 이름이다"
        );
        for must in ["plugin.toml", "[[handlers]]"] {
            assert!(body.contains(must), "스킬에 `{must}` 이야기가 없다");
        }
        // `pre` 는 막을 수 있다 — 예전 스킬은 "never blocks the guild" 라고 적어 두었다.
        assert!(
            !body.contains("never blocks the guild"),
            "스킬이 `pre` 의 막기를 부정한다 — deleted-audit 예제가 바로 그 반례다"
        );
    }

    /// BUG-261: 배포 스킬 플러그인의 version 이 크레이트 버전과 같이 올라가는지.
    ///
    /// 설치된 스킬은 파일 내용이 아니라 **`plugin.json` 의 version 으로만**
    /// 갱신 여부를 판단한다. 그래서 스킬을 아무리 고쳐도 이 숫자가 그대로면
    /// 사용자 쪽에는 영원히 옛 문서가 남는다. 실제로 그랬다 — 8/2 이후 5주간
    /// 멈춰 있는 동안 스킬이 9번 바뀌었고, 그 사이 codex 가 이미 고쳐진
    /// 제약(원격 첨부 미지원 — BUG-231 에서 해결)을 현재 사양처럼 답했다.
    ///
    /// 릴리즈 규칙의 "버전 동기화" 목록에 plugin.json 이 빠져 있어서, 실제
    /// 범프는 **습관으로만** 이뤄지고 있었다(0.4.0 / 0.4.1 / 0.5.0 까지는
    /// 맞았고 0.5.1 / 0.5.2 에서 끊겼다). 습관을 검사로 바꾼다.
    ///
    /// `-beta` 는 뗀다 — 위 세 번의 범프가 전부 그 관례였다.
    #[test]
    fn plugin_json_version_tracks_crate_version() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../skills/openguild-plugin/.claude-plugin/plugin.json");
        // 크레이트만 따로 배포된 경우엔 skills/ 가 없다. 이 검사가 의미를
        // 갖는 건 저장소 안에서다.
        if !path.exists() {
            return;
        }
        let raw = std::fs::read_to_string(&path).expect("read plugin.json");
        let json: serde_json::Value = serde_json::from_str(&raw).expect("parse plugin.json");
        let got = json["version"]
            .as_str()
            .expect("plugin.json 에 version 이 없음");
        let want = env!("CARGO_PKG_VERSION").trim_end_matches("-beta");
        assert_eq!(
            got,
            want,
            "\nplugin.json 의 version 이 크레이트 버전과 다릅니다 \
             (plugin.json={got}, crate={}).\n\
             스킬 문서를 고쳐도 이 숫자가 그대로면 설치본은 갱신되지 않습니다 \
             — 사용자 쪽 에이전트가 옛 사양을 계속 사실로 답하게 됩니다.\n\
             {}\n\
             를 \"{want}\" 로 맞추세요(릴리즈 버전에서 -beta 를 뗀 값).",
            env!("CARGO_PKG_VERSION"),
            path.display(),
        );
    }

    /// 릴리스 준비(0.6.0): `gui/tauri.conf.json` 만 0.5.3-beta 로 남아 있었다. 앱 번들 버전과
    /// 업데이터 비교가 그 값을 쓰므로, 그대로 냈으면 0.6.0 앱이 스스로를 0.5.3 이라고 했다.
    /// 규칙(release-process)의 "버전 동기화" 목록 전부를 크레이트 버전과 맞춘다.
    #[test]
    fn every_version_file_matches_the_crate_version() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        if !root.join("gui/tauri.conf.json").exists() {
            return; // 크레이트만 따로 배포된 경우
        }
        let want = env!("CARGO_PKG_VERSION");
        let json_version = |rel: &str| -> String {
            let raw = std::fs::read_to_string(root.join(rel)).unwrap();
            let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
            v["version"].as_str().unwrap_or_default().to_string()
        };
        let toml_version = |rel: &str| -> String {
            std::fs::read_to_string(root.join(rel))
                .unwrap()
                .lines()
                .find_map(|l| {
                    l.strip_prefix("version = \"")
                        .and_then(|r| r.strip_suffix('"'))
                        .map(str::to_string)
                })
                .unwrap_or_default()
        };
        let mut wrong = Vec::new();
        for rel in [
            "core/Cargo.toml",
            "cli/Cargo.toml",
            "server/Cargo.toml",
            "gui/Cargo.toml",
        ] {
            let got = toml_version(rel);
            if got != want {
                wrong.push(format!("{rel} = {got}"));
            }
        }
        for rel in ["gui/tauri.conf.json", "gui/frontend/package.json"] {
            let got = json_version(rel);
            if got != want {
                wrong.push(format!("{rel} = {got}"));
            }
        }
        assert!(
            wrong.is_empty(),
            "크레이트 버전 {want} 과 다른 파일: {wrong:?}"
        );
    }

    // ── DEV-333: 도서관/규칙 태그 명령 ──
    //
    // 실제 길드 없이 list/set 을 클로저로 갈아끼워 **동작 계약**만 검증한다:
    // 공백 구분 인자, add 의 dedupe + 순서 보존, remove 의 없는 태그 무시,
    // set 의 전체 교체(인자 0개 = 전체 삭제).

    /// 태그를 들고 있는 가짜 저장소 — run_doc_tag_cmd 의 list/set 을 대신한다.
    fn tag_fixture(init: &[&str]) -> std::rc::Rc<std::cell::RefCell<Vec<String>>> {
        std::rc::Rc::new(std::cell::RefCell::new(
            init.iter().map(|s| s.to_string()).collect(),
        ))
    }

    fn run_tag(store: &std::rc::Rc<std::cell::RefCell<Vec<String>>>, sub: TagCmd) -> Vec<String> {
        let l = store.clone();
        let s2 = store.clone();
        let e2 = store.clone();
        let is_edit = matches!(sub, TagCmd::Add { .. } | TagCmd::Rm { .. });
        run_doc_tag_cmd(
            "test",
            sub,
            true, // json — stdout 만 쓰고 검증은 store 로 한다
            move |_id| Ok(l.borrow().clone()),
            move |_id, tags| {
                // BUG-287: add/rm 이 조회 → 전체 교체로 돌아가면 동시 쓰기에서 태그를 잃는다.
                assert!(!is_edit, "add/rm 이 전체 교체 경로를 탔다");
                *s2.borrow_mut() = tags.clone();
                Ok(tags)
            },
            move |_id, edit| {
                let after = edit.apply(e2.borrow().clone());
                *e2.borrow_mut() = after.clone();
                Ok(after)
            },
        )
        .unwrap();
        store.borrow().clone()
    }

    // ── DEV-347: 관계 라벨 색 ──

    /// 요약(`quest show`)과 전체(`--full`)가 같은 팔레트를 쓰는지 — 상수를
    /// 공유하므로 값이 갈라질 수 없고, 여기서는 그 상수가 실제로 색으로
    /// 해석되는 hex 인지까지 확인한다(오타로 조용히 무색이 되는 걸 막는다:
    /// colorize 는 파싱 실패 시 원문을 그대로 돌려준다).
    #[test]
    fn relation_label_colors_are_valid_hex() {
        for c in [
            REL_COLOR_PARENT,
            REL_COLOR_SUB,
            REL_COLOR_PREREQ,
            REL_COLOR_SUCC,
        ] {
            assert!(hex_rgb(c).is_some(), "잘못된 색 상수: {c}");
        }
        // 네 관계가 서로 구분되어야 한다.
        let all = [
            REL_COLOR_PARENT,
            REL_COLOR_SUB,
            REL_COLOR_PREREQ,
            REL_COLOR_SUCC,
        ];
        let uniq: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(uniq.len(), all.len(), "관계 색이 겹친다");
    }

    // ── DEV-347: quest show 필드 선택 ──

    fn qd(title: &str) -> QuestDetail {
        let q = serde_json::from_value(serde_json::json!({
            "id": 1, "quest_id": "DEV-001", "quest_type_id": 1, "type_prefix": "DEV",
            "type_color": "#000", "number": 1, "title": title, "description": "본문
        둘째 줄",
            "status_id": 1, "status_slug": "open", "status_name_en": "Open",
            "status_name_ko": "게시됨", "status_color": "#000", "urgency": 2,
            "parent_quest_id": null, "created_at": "t", "updated_at": "t"
        }))
        .unwrap();
        QuestDetail {
            quest: q,
            parent: None,
            children: vec![],
            prerequisites: vec![],
            successors: vec![],
            tags: vec![],
            attachments: vec![],
            position: None,
            version: 0,
        }
    }

    #[test]
    fn quest_field_value_covers_documented_fields() {
        // --help 에 적어둔 이름은 전부 실제로 동작해야 한다. 예전엔 관계 필드가
        // 구현돼 있는데 help 에 없었다(admin 이 "parent 말고 없냐" 고 물은 이유).
        let d = qd("제목");
        for f in [
            "id",
            "title",
            "status",
            "status_ko",
            "status_slug",
            "urgency",
            "description",
            "type",
            "parent",
            "children",
            "prerequisites",
            "successors",
            "created_at",
            "updated_at",
        ] {
            quest_field_value(&d, f).unwrap_or_else(|e| panic!("{f} 실패: {e}"));
        }
    }

    #[test]
    fn quest_field_value_rejects_unknown() {
        let d = qd("제목");
        assert!(quest_field_value(&d, "없는필드").is_err());
    }

    #[test]
    fn doc_tag_add_dedupes_and_keeps_order() {
        let store = tag_fixture(&["rust"]);
        let after = run_tag(
            &store,
            TagCmd::Add {
                slug: "BOOK-001".into(),
                // 공백 구분 한 인자 + 기존과 중복되는 값.
                tags: vec!["cli docs".into(), "rust".into()],
            },
        );
        assert_eq!(after, vec!["rust", "cli", "docs"], "중복 없이 뒤에 붙어야");
    }

    #[test]
    fn doc_tag_remove_ignores_missing() {
        let store = tag_fixture(&["rust", "cli", "docs"]);
        let after = run_tag(
            &store,
            TagCmd::Rm {
                slug: "BOOK-001".into(),
                tags: vec!["cli 없는태그".into()],
            },
        );
        assert_eq!(after, vec!["rust", "docs"]);
    }

    #[test]
    fn doc_tag_set_replaces_all() {
        let store = tag_fixture(&["rust", "cli"]);
        let after = run_tag(
            &store,
            TagCmd::Set {
                slug: "BOOK-001".into(),
                tags: vec!["최종 확정".into()],
            },
        );
        assert_eq!(after, vec!["최종", "확정"]);
    }

    #[test]
    fn doc_tag_set_with_no_args_clears() {
        let store = tag_fixture(&["rust"]);
        let after = run_tag(
            &store,
            TagCmd::Set {
                slug: "BOOK-001".into(),
                tags: vec![],
            },
        );
        assert!(after.is_empty(), "인자 0개면 전체 삭제");
    }

    fn st(id: i64, en: &str) -> QuestStatus {
        QuestStatus {
            id,
            slug: en.to_lowercase().replace(' ', "_"),
            name_en: en.into(),
            name_ko: "".into(),
            color: "".into(),
            sort_order: 0,
            counts_as_done: false,
        }
    }
    fn ty(id: i64, prefix: &str) -> QuestType {
        QuestType {
            id,
            prefix: prefix.into(),
            color: "".into(),
            description: None,
        }
    }

    // === 매칭 헬퍼 ===

    #[test]
    fn status_match_by_id() {
        let list = vec![st(1, "Open"), st(2, "In Progress")];
        assert_eq!(match_status_id("1", &list), Some(1));
        assert_eq!(match_status_id("2", &list), Some(2));
    }

    #[test]
    fn status_match_by_name_case_insensitive() {
        let list = vec![st(1, "Open"), st(2, "In Progress")];
        assert_eq!(match_status_id("open", &list), Some(1));
        assert_eq!(match_status_id("OPEN", &list), Some(1));
        assert_eq!(match_status_id("In Progress", &list), Some(2));
    }

    #[test]
    fn status_match_with_separators() {
        let list = vec![st(2, "In Progress")];
        assert_eq!(match_status_id("in_progress", &list), Some(2));
        assert_eq!(match_status_id("in-progress", &list), Some(2));
    }

    #[test]
    fn status_match_unknown() {
        let list = vec![st(1, "Open")];
        assert_eq!(match_status_id("Closed", &list), None);
    }

    #[test]
    fn type_match_case_insensitive() {
        let list = vec![ty(1, "DEV"), ty(2, "BUG")];
        assert_eq!(match_type_id("dev", &list), Some(1));
        assert_eq!(match_type_id("Bug", &list), Some(2));
        assert_eq!(match_type_id("BUG", &list), Some(2));
    }

    #[test]
    fn type_match_unknown() {
        let list = vec![ty(1, "DEV")];
        assert_eq!(match_type_id("REQ", &list), None);
    }

    // === CLI 파서 ===

    #[test]
    fn cli_parse_quest_list() {
        let cli = Cli::try_parse_from(["openguild", "quest", "list"]).unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::List {
                        type_prefix,
                        status,
                        urgency,
                        tag: _,
                        query: _,
                        created_after,
                        created_before,
                        updated_after,
                        updated_before,
                        commented_after: _,
                        commented_before: _,
                        child_of,
                        no_parent,
                        has_prereq,
                        no_prereq,
                        has_child,
                        no_child,
                        search,
                        title_only,
                        search_comments,
                        search_attachments,
                        sort,
                        reverse,
                        limit,
                        offset,
                        id_only,
                        count,
                        tree,
                        table,
                    },
            } => {
                assert!(!table);
                assert!(type_prefix.is_empty());
                assert!(status.is_empty());
                assert!(urgency.is_none());
                assert!(created_after.is_none());
                assert!(created_before.is_none());
                assert!(updated_after.is_none());
                assert!(updated_before.is_none());
                assert!(!tree);
                assert!(child_of.is_none());
                assert!(!no_parent);
                assert!(!has_prereq);
                assert!(!no_prereq);
                assert!(!title_only);
                assert!(!has_child);
                assert!(!no_child);
                assert!(search.is_none());
                // REQ-010: 강화 검색은 opt-in — 아무것도 안 주면 꺼져 있어야 한다.
                assert!(!search_comments);
                assert!(!search_attachments);
                assert!(sort.is_empty());
                assert!(!reverse);
                assert!(limit.is_none());
                assert!(offset.is_none());
                assert!(!id_only);
                assert!(!count);
            }
            _ => panic!("expected QuestCmd::List"),
        }
        assert!(!cli.json);
    }

    // === DEV-027: quest list 필터 / 정렬 / limit ===

    #[test]
    fn cli_parse_list_type_single() {
        let cli = Cli::try_parse_from(["openguild", "quest", "list", "--type", "DEV"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::List { type_prefix, .. },
            } => {
                assert_eq!(type_prefix, vec!["DEV"]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn cli_parse_list_type_multi_repeated() {
        // --type DEV --type BUG (repeated)
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "list",
            "--type",
            "DEV",
            "--type",
            "BUG",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::List { type_prefix, .. },
            } => {
                assert_eq!(type_prefix, vec!["DEV", "BUG"]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn cli_parse_list_type_multi_csv() {
        // --type DEV,BUG (comma-delimited)
        let cli = Cli::try_parse_from(["openguild", "quest", "list", "--type", "DEV,BUG"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::List { type_prefix, .. },
            } => {
                assert_eq!(type_prefix, vec!["DEV", "BUG"]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn cli_parse_list_type_multi_whitespace() {
        // --type DEV BUG (공백 구분, num_args(1..)).
        let cli =
            Cli::try_parse_from(["openguild", "quest", "list", "--type", "DEV", "BUG"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::List { type_prefix, .. },
            } => {
                assert_eq!(type_prefix, vec!["DEV", "BUG"]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn cli_parse_list_sort_multi_csv() {
        let cli =
            Cli::try_parse_from(["openguild", "quest", "list", "--sort", "urgency,id"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::List { sort, .. },
            } => {
                assert_eq!(sort, vec!["urgency", "id"]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn cli_parse_list_sort_multi_whitespace() {
        let cli =
            Cli::try_parse_from(["openguild", "quest", "list", "--sort", "urgency", "id"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::List { sort, .. },
            } => {
                assert_eq!(sort, vec!["urgency", "id"]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn cli_parse_list_all_new_options() {
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "list",
            "--type",
            "BUG",
            "--status",
            "in_progress",
            "--urgency",
            "2",
            "--child-of",
            "DEV-001",
            "--sort",
            "urgency",
            "--reverse",
            "--limit",
            "5",
            "--offset",
            "10",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::List {
                        type_prefix,
                        status,
                        urgency,
                        tag: _,
                        query: _,
                        created_after,
                        created_before,
                        updated_after,
                        updated_before,
                        commented_after: _,
                        commented_before: _,
                        child_of,
                        no_parent,
                        has_prereq,
                        no_prereq,
                        has_child,
                        no_child,
                        search,
                        title_only,
                        search_comments,
                        search_attachments,
                        sort,
                        reverse,
                        limit,
                        offset,
                        id_only,
                        count,
                        tree,
                        table,
                    },
            } => {
                assert!(!tree);
                assert!(!table);
                assert_eq!(type_prefix, vec!["BUG"]);
                assert_eq!(status, vec!["in_progress"]);
                assert_eq!(urgency.as_deref(), Some("2"));
                assert!(created_after.is_none());
                assert!(created_before.is_none());
                assert!(updated_after.is_none());
                assert!(updated_before.is_none());
                assert_eq!(child_of.as_deref(), Some("DEV-001"));
                assert!(!no_parent);
                assert!(!has_prereq);
                assert!(!no_prereq);
                assert!(!has_child);
                assert!(!no_child);
                assert!(search.is_none());
                assert!(!title_only);
                assert!(!search_comments);
                assert!(!search_attachments);
                assert_eq!(sort, vec!["urgency"]);
                assert!(reverse);
                assert_eq!(limit, Some(5));
                assert_eq!(offset, Some(10));
                assert!(!id_only);
                assert!(!count);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn cli_parse_list_parent_and_child_flag_names() {
        let list = |args: &[&str]| {
            let mut v = vec!["openguild", "quest", "list"];
            v.extend_from_slice(args);
            match Cli::try_parse_from(v).unwrap().command {
                Command::Quest {
                    sub:
                        QuestCmd::List {
                            child_of,
                            has_child,
                            no_child,
                            ..
                        },
                } => (child_of, has_child, no_child),
                _ => panic!("expected quest list"),
            }
        };
        let of = Some("DEV-001".to_string());
        assert_eq!(list(&["--parent", "DEV-001"]), (of.clone(), false, false));
        assert_eq!(list(&["--child-of", "DEV-001"]), (of, false, false));
        assert_eq!(list(&["--has-child"]), (None, true, false));
        assert_eq!(list(&["--no-child"]), (None, false, true));
        // 옛 이름은 없앴다.
        for old in ["--has-sub", "--no-sub"] {
            assert!(Cli::try_parse_from(["openguild", "quest", "list", old]).is_err());
        }
    }

    #[test]
    fn cli_parse_list_child_of_and_no_parent_conflict() {
        // clap 가 conflicts_with 로 자동 에러.
        let res = Cli::try_parse_from([
            "openguild",
            "quest",
            "list",
            "--child-of",
            "DEV-001",
            "--no-parent",
        ]);
        assert!(res.is_err());
    }

    /// `-q` 도움말의 키 목록이 실제 키와 어긋나지 않게 — 키를 늘리면 여기서 걸린다.
    #[test]
    fn query_help_names_every_key() {
        use clap::CommandFactory;
        use openguild_core::query::Target;
        let cmd = Cli::command();
        for (group, target) in [
            ("quest", Target::Quest),
            ("campaign", Target::Campaign),
            ("library", Target::Library),
            ("comments", Target::Comment),
        ] {
            let top = cmd.find_subcommand(group).unwrap();
            let list = top.find_subcommand("list").unwrap_or(top);
            let help = list
                .get_arguments()
                .find(|a| a.get_id() == "query")
                .and_then(|a| a.get_help())
                .unwrap()
                .to_string();
            let keys = help
                .split_once("키:")
                .or(help.split_once("Keys:"))
                .unwrap()
                .1;
            for k in target.keys() {
                assert!(
                    keys.contains(k),
                    "{group} list -q 도움말에 {k} 없음: {keys}"
                );
            }
        }
    }

    #[test]
    fn cli_parse_list_id_only_and_count_conflict() {
        let res = Cli::try_parse_from(["openguild", "quest", "list", "--id-only", "--count"]);
        assert!(res.is_err());
    }

    // === querystring 빌더 ===

    #[test]
    fn querystring_empty_when_no_fields() {
        let q = ListQuery::default();
        assert_eq!(list_query_to_querystring(&q), "");
    }

    #[test]
    fn querystring_single_type() {
        let q = ListQuery {
            r#type: Some("DEV".into()),
            ..Default::default()
        };
        assert_eq!(list_query_to_querystring(&q), "type=DEV");
    }

    #[test]
    fn querystring_multi_type_csv() {
        let q = ListQuery {
            r#type: Some("DEV,BUG".into()),
            ..Default::default()
        };
        assert_eq!(list_query_to_querystring(&q), "type=DEV%2CBUG");
    }

    #[test]
    fn querystring_multi_sort_csv() {
        let q = ListQuery {
            sort: Some("urgency,id".into()),
            ..Default::default()
        };
        assert_eq!(list_query_to_querystring(&q), "sort=urgency%2Cid");
    }

    #[test]
    fn querystring_all_new_fields() {
        let q = ListQuery {
            r#type: Some("BUG".into()),
            status: Some("in_progress".into()),
            urgency: Some("2".into()),
            tag: None,
            created_after: None,
            created_before: None,
            updated_after: None,
            updated_before: None,
            commented_after: None,
            commented_before: None,
            child_of: Some("DEV-001".into()),
            no_parent: false,
            has_prereq: false,
            no_prereq: false,
            has_child: false,
            no_child: false,
            search: None,
            title_only: false,
            search_comments: false,
            search_attachments: false,
            q: None,
            sort: Some("urgency".into()),
            reverse: true,
            limit: Some(5),
            offset: Some(10),
            slim: false,
        };
        let qs = list_query_to_querystring(&q);
        assert_eq!(
            qs,
            "type=BUG&status=in_progress&urgency=2&child_of=DEV-001\
             &sort=urgency&reverse=true&limit=5&offset=10"
        );
    }

    #[test]
    fn querystring_no_parent_flag() {
        let q = ListQuery {
            no_parent: true,
            ..Default::default()
        };
        assert_eq!(list_query_to_querystring(&q), "no_parent=true");
    }

    #[test]
    fn querystring_special_chars_encoded() {
        let q = ListQuery {
            status: Some("In Progress".into()),
            ..Default::default()
        };
        assert_eq!(list_query_to_querystring(&q), "status=In%20Progress");
    }

    /// BUG-370: 태그 · 검색 범위가 원격으로 실린다 — 빠지면 원격 모드만 거르지 않고 전부를 낸다.
    #[test]
    fn querystring_carries_tag_and_search_scope() {
        let q = ListQuery {
            search: Some("x".into()),
            search_comments: true,
            search_attachments: true,
            tag: Some("a,b".into()),
            ..Default::default()
        };
        assert_eq!(
            list_query_to_querystring(&q),
            "search=x&search_comments=true&search_attachments=true&tag=a%2Cb"
        );
    }

    /// DEV-446: 쿼리도 원격으로 실린다 — 빠지면 원격 모드만 거르지 않고 전부 낸다.
    #[test]
    fn querystring_carries_the_query() {
        let q = ListQuery {
            q: Some("status:open -tag:wip".into()),
            ..Default::default()
        };
        assert_eq!(
            list_query_to_querystring(&q),
            "q=status%3Aopen%20-tag%3Awip"
        );
    }

    #[test]
    fn querystring_title_only_flag() {
        let q = ListQuery {
            search: Some("foo".into()),
            title_only: true,
            ..Default::default()
        };
        assert_eq!(list_query_to_querystring(&q), "search=foo&title_only=true");
    }

    #[test]
    fn vec_to_csv_empty() {
        assert_eq!(vec_to_csv(Vec::new()), None);
    }

    #[test]
    fn vec_to_csv_joins() {
        assert_eq!(
            vec_to_csv(vec!["DEV".into(), "BUG".into()]),
            Some("DEV,BUG".into())
        );
    }

    #[test]
    fn urlencode_alphanum_unchanged() {
        assert_eq!(urlencode("DEV-001"), "DEV-001");
        assert_eq!(urlencode("abc.123_xyz~"), "abc.123_xyz~");
    }

    #[test]
    fn urlencode_special_chars() {
        assert_eq!(urlencode(" "), "%20");
        assert_eq!(urlencode("&="), "%26%3D");
        assert_eq!(urlencode("In Progress"), "In%20Progress");
    }

    #[test]
    fn cli_parse_global_json_and_remote() {
        let cli = Cli::try_parse_from([
            "openguild",
            "--json",
            "--remote",
            "http://example.com",
            "quest",
            "list",
        ])
        .unwrap();
        assert!(cli.json);
        assert_eq!(cli.remote.as_deref(), Some("http://example.com"));
    }

    #[test]
    fn cli_parse_guild_flag() {
        let cli =
            Cli::try_parse_from(["openguild", "--guild", "./monitor", "quest", "list"]).unwrap();
        assert_eq!(cli.guild.as_deref(), Some("./monitor"));
        assert!(cli.remote.is_none());
    }

    #[test]
    fn cli_parse_quest_new_minimal() {
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "new",
            "--type",
            "DEV",
            "--title",
            "test",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::New {
                        type_prefix,
                        title,
                        urgency,
                        parent,
                        prereq,
                        description,
                        description_file,
                        template,
                    },
            } => {
                // DEV-060: --type / --title 은 Option (템플릿으로 대체 가능),
                // urgency 도 Option (merge 후 기본 3) — 핸들러에서 결정.
                assert_eq!(type_prefix.as_deref(), Some("DEV"));
                assert_eq!(title.as_deref(), Some("test"));
                assert!(urgency.is_none()); // 기본값은 핸들러 merge 에서
                assert!(parent.is_none());
                // DEV-365: 안 주면 빈 목록 — 선행 없이 생성되는 기본 경로.
                assert!(prereq.is_empty());
                assert!(description.is_none());
                assert!(description_file.is_none());
                assert!(template.is_none());
            }
            _ => panic!("expected quest new"),
        }
    }

    #[test]
    fn cli_parse_quest_new_full() {
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "new",
            "--type",
            "BUG",
            "--title",
            "fix",
            "--description",
            "details",
            "--urgency",
            "1",
            "--parent",
            "DEV-007",
            "--template",
            "bug-report",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::New {
                        type_prefix,
                        title,
                        urgency,
                        parent,
                        prereq,
                        description,
                        description_file,
                        template,
                    },
            } => {
                assert_eq!(type_prefix.as_deref(), Some("BUG"));
                assert_eq!(title.as_deref(), Some("fix"));
                assert_eq!(urgency, Some(1));
                assert_eq!(parent.as_deref(), Some("DEV-007"));
                assert!(prereq.is_empty());
                assert_eq!(description.as_deref(), Some("details"));
                assert!(description_file.is_none());
                assert_eq!(template.as_deref(), Some("bug-report"));
            }
            _ => panic!("expected quest new"),
        }
    }

    /// 템플릿 merge — 명시 옵션 > 템플릿 > 기본 우선순위.
    #[test]
    fn merge_new_quest_inputs_priority() {
        use openguild_core::repo::TemplateFile;
        let tpl = TemplateFile::parse(
            "t",
            "+++\ntitle = \"tpl title\"\ntype = \"BUG\"\nurgency = 2\ntags = [\"x\"]\n+++\ntpl body",
        )
        .unwrap();

        // 명시값이 템플릿보다 우선.
        let (ty, ti, desc, u, tags) = merge_new_quest_inputs(
            Some("DEV".into()),
            Some("explicit".into()),
            Some("explicit body".into()),
            Some(1),
            Some(&tpl),
        )
        .unwrap();
        assert_eq!((ty.as_str(), ti.as_str(), u), ("DEV", "explicit", 1));
        assert_eq!(desc.as_deref(), Some("explicit body"));
        assert_eq!(tags, vec!["x"]); // tags 는 템플릿 제공분 그대로.

        // 명시값 없으면 템플릿 값.
        let (ty, ti, desc, u, _) =
            merge_new_quest_inputs(None, None, None, None, Some(&tpl)).unwrap();
        assert_eq!((ty.as_str(), ti.as_str(), u), ("BUG", "tpl title", 2));
        assert_eq!(desc.as_deref(), Some("tpl body"));

        // 템플릿도 없으면 type / title 은 에러, urgency 는 기본 3.
        assert!(merge_new_quest_inputs(None, Some("t".into()), None, None, None).is_err());
        assert!(merge_new_quest_inputs(Some("DEV".into()), None, None, None, None).is_err());
        let (_, _, desc, u, tags) =
            merge_new_quest_inputs(Some("DEV".into()), Some("t".into()), None, None, None).unwrap();
        assert!(desc.is_none());
        assert_eq!(u, 3);
        assert!(tags.is_empty());
    }

    /// DEV-221/262: comments_search — quest/campaign UNION + 필터 + 정렬(오래된순).
    /// 캐시 테이블에 직접 INSERT 해 SQL 조합을 검증 (파일 IO 없이). limit/reverse/
    /// top_only/reply_to 는 이제 comments_search 밖(CLI 핸들러)에서 적용되므로
    /// 여기선 검증하지 않는다.
    #[test]
    fn comments_search_union_filters_and_order() {
        let dir = fresh_tmp("comsearch");
        init_guild_at(&dir, Some("t".into())).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = rt.block_on(openguild_core::Store::open(&dir)).unwrap();
        rt.block_on(async {
            // quest DEV-001 + campaign C-001 행을 캐시에 직접 구성.
            sqlx::query(
                "INSERT INTO quests (quest_type_id, number, title, status_id, urgency, created_at, updated_at)
                 VALUES (1, 1, 'q', 1, 3, 't', 't')",
            )
            .execute(&store.index_pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO campaigns (campaign_slug, title, status, created_at, updated_at)
                 VALUES ('C-001', 'c', 'active', 't', 't')",
            )
            .execute(&store.index_pool)
            .await
            .unwrap();
            for (eid, ts, author, body, disc, res, parent) in [
                (1_i64, "2026-01-01T00:00:00+09:00", "admin", "첫 댓글", 0_i64, 0_i64, None::<i64>),
                (2, "2026-01-03T00:00:00+09:00", "claude", "토론 시작", 1, 0, None),
                // BUG-110: #1 에 대한 답글 — comments_search 가 parent_id 를 실어야.
                (3, "2026-01-05T00:00:00+09:00", "admin", "해결된 토론", 1, 1, Some(1)),
            ] {
                sqlx::query(
                    "INSERT INTO quest_comments (quest_id, entry_id, ts, author, body, discussion, resolved, parent_id)
                     VALUES (1, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(eid)
                .bind(ts)
                .bind(author)
                .bind(body)
                .bind(disc)
                .bind(res)
                .bind(parent)
                .execute(&store.index_pool)
                .await
                .unwrap();
            }
            sqlx::query(
                "INSERT INTO campaign_comments (campaign_id, entry_id, ts, author, body)
                 VALUES (1, 1, '2026-01-04T00:00:00+09:00', 'admin', '캠페인 댓글')",
            )
            .execute(&store.index_pool)
            .await
            .unwrap();
        });
        let backend = Backend::Local(Box::new(LocalBackend {
            store,
            rt,
            guild_path: dir.clone(),
        }));

        // 전체 — quest+campaign UNION. DEV-262: 기본 오래된순(대화 흐름) —
        // `quest comment list` 의 기본 정렬과 통일.
        let all = backend
            .comments_search(None, None, None, None, false, false, None)
            .unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(
            all[0].ts, "2026-01-01T00:00:00+09:00",
            "오래된순 정렬 (DEV-262)"
        );
        assert!(
            all.iter()
                .any(|c| c.scope == "campaign" && c.slug == "C-001")
        );
        // BUG-110: 답글(entry 3)은 parent_id 가 실려야, 답글 아닌 것들은 None.
        assert_eq!(
            all.iter()
                .find(|c| c.entry_id == 3 && c.scope == "quest")
                .unwrap()
                .parent_id,
            Some(1)
        );
        assert_eq!(
            all.iter()
                .find(|c| c.entry_id == 1 && c.scope == "quest")
                .unwrap()
                .parent_id,
            None
        );

        // author 필터 (대소문자 무시) — quest 2 + campaign 1.
        let admins = backend
            .comments_search(Some("ADMIN"), None, None, None, false, false, None)
            .unwrap();
        assert_eq!(admins.len(), 3);

        // 미해결 토론만 — campaign 은 discussion 개념이 없어 자연 제외.
        let unresolved = backend
            .comments_search(None, None, None, None, false, true, None)
            .unwrap();
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0].entry_id, 2);

        // grep + since 조합.
        let hits = backend
            .comments_search(
                None,
                Some("2026-01-02"),
                None,
                Some("토론"),
                false,
                false,
                None,
            )
            .unwrap();
        assert_eq!(hits.len(), 2);

        // 쿼리는 다른 옵션과 그리고로 합친다.
        let queried = backend
            .comments_search(
                Some("ADMIN"),
                None,
                None,
                None,
                false,
                false,
                Some("discussion:resolved"),
            )
            .unwrap();
        assert_eq!(queried.len(), 1);
        assert_eq!(queried[0].entry_id, 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-222: --description-file — 파일 읽기 / 상호배타 / 미지정 passthrough.
    #[test]
    fn resolve_description_input_file_and_conflict() {
        // 파일 읽기 (UTF-8 한글 + multi-line, 끝 개행 trim).
        let dir = std::env::temp_dir().join(format!(
            "og-desc-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("d.md");
        std::fs::write(&f, "첫 줄\n\n## 섹션\n본문\n").unwrap();
        let got = resolve_description_input(None, Some(f)).unwrap();
        assert_eq!(got.as_deref(), Some("첫 줄\n\n## 섹션\n본문"));
        // 미지정 시 inline passthrough.
        assert_eq!(
            resolve_description_input(Some("x".into()), None)
                .unwrap()
                .as_deref(),
            Some("x")
        );
        // 없는 파일은 에러.
        assert!(resolve_description_input(None, Some(dir.join("none.md"))).is_err());
        let _ = std::fs::remove_dir_all(&dir);

        // clap: --description 과 --description-file 동시 지정 거부.
        assert!(
            Cli::try_parse_from([
                "openguild",
                "quest",
                "new",
                "--type",
                "DEV",
                "--title",
                "t",
                "--description",
                "a",
                "--description-file",
                "b.md",
            ])
            .is_err()
        );
    }

    /// DEV-210: `--at latest` 키워드 해석 — 대소문자 무시, 일반 ISO 는 passthrough.
    #[test]
    fn resolve_at_keyword_latest_and_passthrough() {
        assert_eq!(resolve_at_keyword("latest"), "9999-12-31T23:59:59Z");
        assert_eq!(resolve_at_keyword("LATEST"), "9999-12-31T23:59:59Z");
        assert_eq!(resolve_at_keyword("Latest"), "9999-12-31T23:59:59Z");
        assert_eq!(
            resolve_at_keyword("2026-06-27T00:15:00Z"),
            "2026-06-27T00:15:00Z"
        );
        // 오타류는 그대로 통과 — core replay 의 ts 파싱이 거부한다.
        assert_eq!(resolve_at_keyword("lastest"), "lastest");
    }

    /// 댓글 list 필터 — 5개 flag 파싱 + --top-only / --reply-to 상호배타.
    #[test]
    fn cli_parse_comment_list_filters() {
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "comment",
            "list",
            "DEV-001",
            "--author",
            "claude",
            "--since",
            "2026-06-01",
            "--top-only",
            "--grep",
            "needle",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Comment {
                        sub:
                            CommentCmd::List {
                                slug,
                                author,
                                since,
                                top_only,
                                reply_to,
                                grep,
                                reverse,
                                limit,
                                tree,
                                ..
                            },
                    },
            } => {
                assert_eq!(slug, "DEV-001");
                assert_eq!(author.as_deref(), Some("claude"));
                assert_eq!(since.as_deref(), Some("2026-06-01"));
                assert!(top_only);
                assert!(reply_to.is_none());
                assert_eq!(grep.as_deref(), Some("needle"));
                assert!(!reverse);
                assert!(limit.is_none());
                assert!(!tree);
            }
            _ => panic!("expected comment list"),
        }

        // --top-only 와 --reply-to 동시 지정은 clap 이 거부.
        assert!(
            Cli::try_parse_from([
                "openguild",
                "quest",
                "comment",
                "list",
                "DEV-001",
                "--top-only",
                "--reply-to",
                "3",
            ])
            .is_err()
        );
    }

    /// DEV-262: quest comment list 에 전역 `comments` 옵션(until/discussion/
    /// unresolved/summary) 추가된 것 파싱 확인.
    #[test]
    fn cli_parse_comment_list_dev262_added_filters() {
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "comment",
            "list",
            "DEV-001",
            "--until",
            "2026-07-01",
            "--discussion",
            "--summary",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Comment {
                        sub:
                            CommentCmd::List {
                                until,
                                discussion,
                                unresolved,
                                summary,
                                ..
                            },
                    },
            } => {
                assert_eq!(until.as_deref(), Some("2026-07-01"));
                assert!(discussion);
                assert!(!unresolved);
                assert!(summary);
            }
            _ => panic!("expected comment list"),
        }

        // --unresolved 와 --discussion 동시 지정은 상호배타(기존 --discussion
        // 규약과 동일하게 --unresolved 가 --discussion 을 이미 내포).
        assert!(
            Cli::try_parse_from([
                "openguild",
                "quest",
                "comment",
                "list",
                "DEV-001",
                "--discussion",
                "--unresolved",
            ])
            .is_err()
        );
    }

    /// DEV-262: comment show --id 없이 실행 시 기본 최근 20개 제한 — --all 로 해제.
    /// --all 과 --id 는 상호배타(전체 스레드 보기와 단일 entry 보기는 별개 모드).
    #[test]
    fn cli_parse_comment_show_all_flag() {
        let cli =
            Cli::try_parse_from(["openguild", "quest", "comment", "show", "DEV-001", "--all"])
                .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Comment {
                        sub: CommentCmd::Show { all, id, .. },
                    },
            } => {
                assert!(all);
                assert!(id.is_none());
            }
            _ => panic!("expected comment show"),
        }

        assert!(
            Cli::try_parse_from([
                "openguild",
                "quest",
                "comment",
                "show",
                "DEV-001",
                "--id",
                "1",
                "--all",
            ])
            .is_err()
        );
    }

    /// DEV-262: 전역 `comments` 에 quest comment list 옵션(top-only/reply-to/
    /// reverse/tree) 추가된 것 파싱 확인.
    #[test]
    fn cli_parse_global_comments_dev262_added_options() {
        let cli =
            Cli::try_parse_from(["openguild", "comments", "--top-only", "--reverse"]).unwrap();
        match cli.command {
            Command::Comments {
                top_only,
                reply_to,
                reverse,
                tree,
                ..
            } => {
                assert!(top_only);
                assert!(reply_to.is_none());
                assert!(reverse);
                assert!(!tree);
            }
            _ => panic!("expected comments"),
        }

        // --top-only 와 --reply-to 상호배타, --tree 와 --reverse 상호배타
        // (quest comment list 와 동일 규칙).
        assert!(
            Cli::try_parse_from(["openguild", "comments", "--top-only", "--reply-to", "3",])
                .is_err()
        );
        assert!(Cli::try_parse_from(["openguild", "comments", "--tree", "--reverse",]).is_err());
    }

    /// DEV-234: pin 토글 — quest / campaign 양쪽 subcommand 트리에서 파싱.
    #[test]
    fn cli_parse_comment_pinned() {
        let cli = Cli::try_parse_from(["openguild", "quest", "comment", "pinned", "DEV-001", "3"])
            .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Comment {
                        sub: CommentCmd::Pinned { slug, id },
                    },
            } => {
                assert_eq!(slug, "DEV-001");
                assert_eq!(id, 3);
            }
            _ => panic!("expected comment pinned"),
        }
    }

    /// 옵션셋 일관성 가드(guild rule cli-list-command-options): 알려진 목록형
    /// 명령은 --table 이 파싱돼야 한다. 새 목록 명령을 추가하면 이 목록에도
    /// 넣을 것 — 안 넣으면 리뷰에서 걸리는 구조.
    #[test]
    fn all_list_commands_accept_table_flag() {
        const LIST_COMMANDS: &[&[&str]] = &[
            &["quest", "list"],
            &["quest", "deleted"],
            &["campaign", "list"],
            &["type", "list"],
            &["status", "list"],
            &["library", "list"],
        ];
        for cmd in LIST_COMMANDS {
            let mut argv = vec!["openguild"];
            argv.extend_from_slice(cmd);
            argv.push("--table");
            assert!(
                Cli::try_parse_from(&argv).is_ok(),
                "{} 은 --table 을 지원해야 함 (cli-list-command-options 규칙)",
                cmd.join(" ")
            );
        }
    }

    /// admin 요청: docs 명령 파싱.
    /// DEV-274: --full / --section + 상호배타.
    /// DEV-348: 위치 인자(`docs usage`) → 하위 명령(`docs list` / `docs show usage`).
    #[test]
    fn cli_parse_docs() {
        // 목록.
        match Cli::try_parse_from(["openguild", "docs", "list"])
            .unwrap()
            .command
        {
            Command::Docs { sub: DocsCmd::List } => {}
            _ => panic!("expected docs list"),
        }
        // 이름만 = 목차.
        match Cli::try_parse_from(["openguild", "docs", "show", "usage"])
            .unwrap()
            .command
        {
            Command::Docs {
                sub:
                    DocsCmd::Show {
                        name,
                        full,
                        section,
                    },
            } => {
                assert_eq!(name, "usage");
                assert!(!full);
                assert!(section.is_none());
            }
            _ => panic!("expected docs show"),
        }
        // 알 수 없는 이름도 파싱은 통과(런타임 에러 담당) — free string.
        assert!(Cli::try_parse_from(["openguild", "docs", "show", "nope"]).is_ok());
        // --full / --section.
        match Cli::try_parse_from(["openguild", "docs", "show", "usage", "--full"])
            .unwrap()
            .command
        {
            Command::Docs {
                sub: DocsCmd::Show { full, .. },
            } => assert!(full),
            _ => panic!("expected docs show"),
        }
        match Cli::try_parse_from(["openguild", "docs", "show", "usage", "--section", "Setup"])
            .unwrap()
            .command
        {
            Command::Docs {
                sub: DocsCmd::Show { section, .. },
            } => assert_eq!(section.as_deref(), Some("Setup")),
            _ => panic!("expected docs show"),
        }
        // 상호배타 유지.
        assert!(
            Cli::try_parse_from([
                "openguild",
                "docs",
                "show",
                "usage",
                "--full",
                "--section",
                "x"
            ])
            .is_err()
        );
        // DEV-348: 하위 명령 없는 옛 형태는 더 이상 받지 않는다(형태 통일).
        assert!(Cli::try_parse_from(["openguild", "docs", "usage"]).is_err());
        assert!(Cli::try_parse_from(["openguild", "docs"]).is_err());
    }

    /// DEV-274: doc_headings — 코드펜스 안의 `#` 제외, ATX 레벨/텍스트/라인 추출.
    #[test]
    fn doc_headings_skips_code_fences() {
        let md = "# Title\n\nintro\n\n## Sec A\n\n```\n# not a heading\n```\n\n## Sec B\n### Sub\n";
        let hs = doc_headings(md);
        let titles: Vec<&str> = hs.iter().map(|(_, t, _)| t.as_str()).collect();
        assert_eq!(titles, vec!["Title", "Sec A", "Sec B", "Sub"]);
        assert_eq!(hs[0].0, 1); // # Title = level 1
        assert_eq!(hs[3].0, 3); // ### Sub = level 3
        // 라인 번호(0-based) 정확성 — Sec A 는 4번째 라인(index 4).
        assert_eq!(hs[1].2, 4);
    }

    /// admin 요청: top-level tag 그룹 — 단수형 + sub 필수 규칙 준수.
    #[test]
    fn cli_parse_tag_group() {
        // sub 없이 bare 호출은 에러 (cli-command-naming 규칙).
        assert!(Cli::try_parse_from(["openguild", "tag"]).is_err());
        let cli = Cli::try_parse_from([
            "openguild",
            "tag",
            "add",
            "infra",
            "--color",
            "#ff8800",
            "--description",
            "인프라",
        ])
        .unwrap();
        match cli.command {
            Command::Tag {
                sub:
                    TagDefCmd::Add {
                        slug,
                        color,
                        description,
                    },
            } => {
                assert_eq!(slug, "infra");
                assert_eq!(color.as_deref(), Some("#ff8800"));
                assert_eq!(description.as_deref(), Some("인프라"));
            }
            _ => panic!("expected tag add"),
        }
        let l = Cli::try_parse_from(["openguild", "tag", "list", "--used"]).unwrap();
        match l.command {
            Command::Tag {
                sub: TagDefCmd::List { used, table },
            } => {
                assert!(used);
                assert!(!table);
            }
            _ => panic!("expected tag list"),
        }
        // 사용자 피드백: rule/tag list 에도 --table.
        let lt = Cli::try_parse_from(["openguild", "tag", "list", "--table"]).unwrap();
        match lt.command {
            Command::Tag {
                sub: TagDefCmd::List { used, table },
            } => {
                assert!(!used);
                assert!(table);
            }
            _ => panic!("expected tag list --table"),
        }
        let rl = Cli::try_parse_from(["openguild", "rule", "list", "--table"]).unwrap();
        match rl.command {
            Command::Rules {
                sub: RulesCmd::List { table },
            } => assert!(table),
            _ => panic!("expected rule list --table"),
        }
    }

    /// admin 요청(comment 출력 개선): --tree / --depth all 파싱.
    #[test]
    fn cli_parse_comment_tree_and_depth_all() {
        // --tree 는 --reverse 와 상호배타.
        assert!(
            Cli::try_parse_from([
                "openguild",
                "quest",
                "comment",
                "list",
                "DEV-001",
                "--tree",
                "--reverse",
            ])
            .is_err()
        );
        let ok =
            Cli::try_parse_from(["openguild", "quest", "comment", "list", "DEV-001", "--tree"])
                .unwrap();
        match ok.command {
            Command::Quest {
                sub:
                    QuestCmd::Comment {
                        sub: CommentCmd::List { tree, .. },
                    },
            } => {
                assert!(tree);
            }
            _ => panic!("expected comment list"),
        }

        // --depth: 숫자 / all / 그 외 거부.
        let d = Cli::try_parse_from([
            "openguild",
            "quest",
            "comment",
            "show",
            "DEV-001",
            "--id",
            "1",
            "--depth",
            "all",
        ])
        .unwrap();
        match d.command {
            Command::Quest {
                sub:
                    QuestCmd::Comment {
                        sub: CommentCmd::Show { depth, .. },
                    },
            } => {
                assert_eq!(depth, usize::MAX, "'all' = 무제한");
            }
            _ => panic!("expected comment show"),
        }
        assert!(
            Cli::try_parse_from([
                "openguild",
                "quest",
                "comment",
                "show",
                "DEV-001",
                "--id",
                "1",
                "--depth",
                "deep",
            ])
            .is_err()
        );
    }

    /// admin 요청: comment show 의 부모/자식 출력 범위 옵션.
    #[test]
    fn cli_parse_comment_show_depth_and_with_parents() {
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "comment",
            "show",
            "DEV-001",
            "--id",
            "3",
            "--depth",
            "2",
            "--with-parents",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Comment {
                        sub:
                            CommentCmd::Show {
                                slug,
                                id,
                                depth,
                                with_parents,
                                ..
                            },
                    },
            } => {
                assert_eq!(slug, "DEV-001");
                assert_eq!(id, Some(3));
                assert_eq!(depth, 2);
                assert!(with_parents);
            }
            _ => panic!("expected comment show"),
        }

        // 기본값 — depth=0, with_parents=false.
        let cli2 =
            Cli::try_parse_from(["openguild", "quest", "comment", "show", "DEV-001"]).unwrap();
        match cli2.command {
            Command::Quest {
                sub:
                    QuestCmd::Comment {
                        sub:
                            CommentCmd::Show {
                                id,
                                depth,
                                with_parents,
                                ..
                            },
                    },
            } => {
                assert_eq!(id, None);
                assert_eq!(depth, 0);
                assert!(!with_parents);
            }
            _ => panic!("expected comment show"),
        }
    }

    fn thread_entry(
        id: u64,
        parent_id: Option<u64>,
        ts: &str,
    ) -> openguild_core::repo::comments::CommentEntry {
        openguild_core::repo::comments::CommentEntry {
            id,
            ts: ts.to_string(),
            author: "a".into(),
            body: format!("body {id}"),
            parent_id,
            reactions: Vec::new(),
            discussion: false,
            resolved: false,
            pinned: false,
            edited_at: None,
            folded: false,
            replies_folded: false,
        }
    }

    /// select_thread — depth 0 은 대상만, with_parents 는 root 까지 조상 포함,
    /// depth>0 은 그만큼 답글 단계를 BFS 로 포함(존재 안 하는 id 는 None).
    #[test]
    fn select_thread_depth_and_parents() {
        // 1(root) -> 2(level1) -> 3(level2) -> 4(level3); 2 의 형제로 5.
        let entries = vec![
            thread_entry(1, None, "t1"),
            thread_entry(2, Some(1), "t2"),
            thread_entry(3, Some(2), "t3"),
            thread_entry(4, Some(3), "t4"),
            thread_entry(5, Some(1), "t5"),
        ];

        // depth=0, with_parents=false → 대상 하나만.
        let only = select_thread(entries.clone(), 3, 0, false).unwrap();
        assert_eq!(only.iter().map(|e| e.id).collect::<Vec<_>>(), vec![3]);

        // depth=1 → 3 의 직접 답글(4)까지.
        let d1 = select_thread(entries.clone(), 3, 1, false).unwrap();
        assert_eq!(d1.iter().map(|e| e.id).collect::<Vec<_>>(), vec![3, 4]);

        // with_parents=true → root(1) → 2 → 3 순으로 조상 포함.
        let wp = select_thread(entries.clone(), 3, 0, true).unwrap();
        assert_eq!(wp.iter().map(|e| e.id).collect::<Vec<_>>(), vec![1, 2, 3]);

        // 둘 다 → 조상 + 대상 + 답글.
        let both = select_thread(entries.clone(), 3, 1, true).unwrap();
        assert_eq!(
            both.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );

        // 없는 id → None.
        assert!(select_thread(entries, 99, 0, false).is_none());
    }

    #[test]
    fn cli_parse_quest_delete_with_cascade() {
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "delete",
            "DEV-001",
            "--cascade",
            "DEV-002,DEV-003",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Delete {
                        slug,
                        cascade,
                        dry_run,
                        yes,
                    },
            } => {
                assert_eq!(slug, "DEV-001");
                assert_eq!(cascade, vec!["DEV-002".to_string(), "DEV-003".to_string()]);
                assert!(yes);
                assert!(!dry_run);
            }
            _ => panic!("expected quest delete"),
        }
    }

    #[test]
    fn cli_parse_quest_delete_dry_run() {
        let cli =
            Cli::try_parse_from(["openguild", "quest", "delete", "DEV-001", "--dry-run"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::Delete { dry_run, yes, .. },
            } => {
                assert!(dry_run);
                assert!(!yes);
            }
            _ => panic!("expected quest delete"),
        }
    }

    #[test]
    fn cli_parse_quest_delete_default_no_yes_no_dryrun() {
        // 안전장치 검증: 기본값에서 yes / dry_run 모두 false 여야 한다
        let cli = Cli::try_parse_from(["openguild", "quest", "delete", "DEV-001"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::Delete { dry_run, yes, .. },
            } => {
                assert!(!dry_run);
                assert!(!yes);
                // run() 단계에서 둘 다 false 면 에러를 반환하도록 핸들러가 막음
            }
            _ => panic!("expected quest delete"),
        }
    }

    #[test]
    fn cli_parse_parent_with_detach_flag() {
        // 파서 단계에선 detach + parent 동시 허용. 의미 검증은 run() 에서.
        let cli =
            Cli::try_parse_from(["openguild", "quest", "parent", "DEV-001", "--detach"]).unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Parent {
                        slug,
                        parent,
                        detach,
                    },
            } => {
                assert_eq!(slug, "DEV-001");
                assert!(detach);
                assert!(parent.is_none());
            }
            _ => panic!("expected quest parent"),
        }
    }

    /// DEV-365: `quest new --prereq` 파싱 — 쉼표 다중과 반복 지정 모두.
    /// 생성과 선행 지정이 갈라져 있으면 그 단계를 건너뛰게 되므로(DEV-361 과
    /// 같은 이유) 한 번에 받는 것이 계약이다.
    #[test]
    fn cli_parse_new_prereq_multi() {
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "new",
            "--type",
            "REQ",
            "--title",
            "t",
            "--prereq",
            "DEV-001,DEV-002",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::New { prereq, .. },
            } => {
                assert_eq!(prereq, vec!["DEV-001".to_string(), "DEV-002".to_string()]);
            }
            _ => panic!("quest new 로 파싱되어야 함"),
        }
    }

    /// 지정하지 않으면 빈 벡터 — 기존 동작과 동일해야 한다.
    #[test]
    fn cli_parse_new_without_prereq_is_empty() {
        let cli =
            Cli::try_parse_from(["openguild", "quest", "new", "--type", "REQ", "--title", "t"])
                .unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::New { prereq, .. },
            } => assert!(prereq.is_empty()),
            _ => panic!("quest new 로 파싱되어야 함"),
        }
    }

    /// DEV-365: 사후 연결 경로(`quest prereq add`)도 계속 살아 있어야 한다 —
    /// `new --prereq` 는 생성 시점용이고, 나중에 알게 된 관계는 이쪽으로 건다.
    #[test]
    fn cli_parse_prereq_subcommand() {
        let cli =
            Cli::try_parse_from(["openguild", "quest", "prereq", "add", "DEV-001", "DEV-002"])
                .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Prereq {
                        sub: PrereqCmd::Add { slug, prereq },
                    },
            } => {
                assert_eq!(slug, "DEV-001");
                assert_eq!(prereq, "DEV-002");
            }
            _ => panic!("expected prereq add"),
        }
    }

    // === DTO deserialize ===

    #[test]
    fn quest_dto_deserialize() {
        let json = r##"{
            "id": 1,
            "quest_id": "DEV-001",
            "quest_type_id": 1,
            "type_prefix": "DEV",
            "type_color": "#4A90D9",
            "number": 1,
            "title": "test",
            "description": null,
            "status_id": 1,
            "status_slug": "open",
            "status_name_en": "Open",
            "status_name_ko": "게시됨",
            "status_color": "#8B95A1",
            "urgency": 3,
            "parent_quest_id": null,
            "created_at": "2024-01-01",
            "updated_at": "2024-01-01"
        }"##;
        let q: Quest = serde_json::from_str(json).unwrap();
        assert_eq!(q.quest_id, "DEV-001");
        assert_eq!(q.urgency, 3);
        assert!(q.parent_quest_id.is_none());
    }

    #[test]
    fn quest_detail_deserialize_with_relations() {
        let json = r##"{
            "id": 1, "quest_id": "DEV-001", "quest_type_id": 1, "type_prefix": "DEV",
            "type_color": "#4A90D9", "number": 1, "title": "p", "description": null,
            "status_id": 1, "status_slug": "open", "status_name_en": "Open", "status_name_ko": "게시됨",
            "status_color": "#8B95A1", "urgency": 3, "parent_quest_id": null,
            "created_at": "", "updated_at": "",
            "children": [{
                "id": 2, "quest_id": "DEV-002", "quest_type_id": 1, "type_prefix": "DEV",
                "type_color": "#4A90D9", "number": 2, "title": "child", "description": null,
                "status_id": 1, "status_slug": "open", "status_name_en": "Open", "status_name_ko": "게시됨",
                "status_color": "#8B95A1", "urgency": 3, "parent_quest_id": 1,
                "created_at": "", "updated_at": ""
            }],
            "prerequisites": []
        }"##;
        let d: QuestDetail = serde_json::from_str(json).unwrap();
        assert_eq!(d.quest.id, 1);
        assert_eq!(d.children.len(), 1);
        assert_eq!(d.children[0].parent_quest_id, Some(1));
        assert!(d.prerequisites.is_empty());
    }

    #[test]
    fn quest_status_dto_deserialize() {
        let json = r##"[
            {"id":1,"slug":"open","name_en":"Open","name_ko":"게시됨","color":"#8B95A1","sort_order":0},
            {"id":2,"slug":"in_progress","name_en":"In Progress","name_ko":"진행 중","color":"#4A90D9","sort_order":1}
        ]"##;
        let v: Vec<QuestStatus> = serde_json::from_str(json).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].name_en, "In Progress");
        assert_eq!(v[1].slug, "in_progress");
    }

    // === DEV-043: quest show --field ===

    fn sample_detail() -> QuestDetail {
        let q = Quest {
            id: 7,
            quest_id: "DEV-007".into(),
            quest_type_id: 1,
            type_prefix: "DEV".into(),
            type_color: "#4A90D9".into(),
            number: 7,
            title: "CI/CD + 배포 인프라".into(),
            description: Some("multi-line\nbody".into()),
            status_id: 1,
            status_slug: "open".into(),
            status_name_en: "Open".into(),
            status_name_ko: "게시됨".into(),
            status_color: "#8B95A1".into(),
            urgency: 3,
            parent_quest_id: None,
            created_at: "2026-05-15T16:12:48+09:00".into(),
            updated_at: "2026-05-22T01:09:30+09:00".into(),
            // DEV-076 / BUG-034: 기한 + 캠페인 유효 기한 — 테스트 데이터엔 모두 None.
            desired_due: None,
            required_due: None,
            earliest_campaign_due: None,
            tags: vec![],
            comment_count: 0,
            discussion_unresolved: 0,
            discussion_resolved: 0,
            last_comment_at: None,
        };
        QuestDetail {
            quest: q,
            parent: None,
            children: vec![],
            prerequisites: vec![],
            successors: vec![],
            tags: vec![],
            attachments: vec![],
            position: None,
            version: 0,
        }
    }

    #[test]
    fn field_id_returns_slug_form() {
        let d = sample_detail();
        assert_eq!(quest_field_value(&d, "id").unwrap(), "DEV-007");
        assert_eq!(quest_field_value(&d, "slug").unwrap(), "DEV-007");
    }

    #[test]
    fn field_title_returns_title() {
        let d = sample_detail();
        assert_eq!(
            quest_field_value(&d, "title").unwrap(),
            "CI/CD + 배포 인프라"
        );
    }

    #[test]
    fn field_status_name_or_slug() {
        let d = sample_detail();
        assert_eq!(quest_field_value(&d, "status").unwrap(), "Open");
        assert_eq!(quest_field_value(&d, "status_slug").unwrap(), "open");
        assert_eq!(quest_field_value(&d, "status_ko").unwrap(), "게시됨");
    }

    #[test]
    fn field_status_slug_multi_word() {
        let mut d = sample_detail();
        d.quest.status_name_en = "In Progress".into();
        assert_eq!(quest_field_value(&d, "status_slug").unwrap(), "in_progress");
    }

    #[test]
    fn field_urgency_as_string() {
        let d = sample_detail();
        assert_eq!(quest_field_value(&d, "urgency").unwrap(), "3");
    }

    #[test]
    fn field_description_multiline() {
        let d = sample_detail();
        assert_eq!(
            quest_field_value(&d, "description").unwrap(),
            "multi-line\nbody"
        );
        assert_eq!(quest_field_value(&d, "body").unwrap(), "multi-line\nbody");
    }

    #[test]
    fn field_description_empty_when_none() {
        let mut d = sample_detail();
        d.quest.description = None;
        assert_eq!(quest_field_value(&d, "description").unwrap(), "");
    }

    #[test]
    fn field_type_returns_prefix() {
        let d = sample_detail();
        assert_eq!(quest_field_value(&d, "type").unwrap(), "DEV");
    }

    #[test]
    fn field_parent_empty_when_none() {
        let d = sample_detail();
        assert_eq!(quest_field_value(&d, "parent").unwrap(), "");
    }

    #[test]
    fn field_parent_returns_id_when_set() {
        let mut d = sample_detail();
        let mut parent = d.quest.clone();
        parent.quest_id = "DEV-012".into();
        d.parent = Some(parent);
        d.quest.parent_quest_id = Some(42);
        assert_eq!(quest_field_value(&d, "parent").unwrap(), "DEV-012");
    }

    #[test]
    fn field_timestamps() {
        let d = sample_detail();
        assert_eq!(
            quest_field_value(&d, "created_at").unwrap(),
            "2026-05-15T16:12:48+09:00"
        );
        assert_eq!(
            quest_field_value(&d, "created").unwrap(),
            "2026-05-15T16:12:48+09:00"
        );
        assert_eq!(
            quest_field_value(&d, "updated_at").unwrap(),
            "2026-05-22T01:09:30+09:00"
        );
        assert_eq!(
            quest_field_value(&d, "updated").unwrap(),
            "2026-05-22T01:09:30+09:00"
        );
    }

    #[test]
    fn field_unknown_returns_err() {
        let d = sample_detail();
        let err = quest_field_value(&d, "nonexistent").unwrap_err();
        assert!(format!("{err}").contains("unknown field"));
    }

    // === DEV-045: quest search ===

    #[test]
    fn search_parses_query_arg() {
        let cli = Cli::try_parse_from(["openguild", "quest", "search", "foo bar"]).unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Search {
                        query,
                        title_only,
                        limit,
                        id_only,
                        count,
                    },
            } => {
                assert_eq!(query, "foo bar");
                assert!(!title_only);
                assert!(limit.is_none());
                assert!(!id_only);
                assert!(!count);
            }
            _ => panic!("expected QuestCmd::Search"),
        }
    }

    #[test]
    fn search_with_title_only_flag() {
        let cli =
            Cli::try_parse_from(["openguild", "quest", "search", "x", "--title-only"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::Search { title_only, .. },
            } => {
                assert!(title_only);
            }
            _ => panic!("expected QuestCmd::Search"),
        }
    }

    #[test]
    fn search_with_limit_and_id_only() {
        let cli = Cli::try_parse_from([
            "openguild",
            "quest",
            "search",
            "DEV",
            "--limit",
            "5",
            "--id-only",
        ])
        .unwrap();
        match cli.command {
            Command::Quest {
                sub:
                    QuestCmd::Search {
                        query,
                        limit,
                        id_only,
                        count,
                        ..
                    },
            } => {
                assert_eq!(query, "DEV");
                assert_eq!(limit, Some(5));
                assert!(id_only);
                assert!(!count);
            }
            _ => panic!("expected QuestCmd::Search"),
        }
    }

    #[test]
    fn search_id_only_and_count_mutually_exclusive() {
        let r = Cli::try_parse_from(["openguild", "quest", "search", "x", "--id-only", "--count"]);
        assert!(r.is_err(), "id-only + count 동시 사용은 에러여야 함");
    }

    // === DEV-044: status 출력 전용 + move 신설 ===

    #[test]
    fn status_with_only_slug_parses_status_arg_as_none() {
        let cli = Cli::try_parse_from(["openguild", "quest", "status", "DEV-001"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::Status { slug, status },
            } => {
                assert_eq!(slug, "DEV-001");
                assert!(status.is_none(), "status 인자 미지정 시 None 이어야 함");
            }
            _ => panic!("expected QuestCmd::Status"),
        }
    }

    #[test]
    fn status_with_slug_and_status_arg_keeps_status_some() {
        let cli =
            Cli::try_parse_from(["openguild", "quest", "status", "DEV-001", "testing"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::Status { slug, status },
            } => {
                assert_eq!(slug, "DEV-001");
                assert_eq!(status.as_deref(), Some("testing"));
            }
            _ => panic!("expected QuestCmd::Status"),
        }
    }

    #[test]
    fn move_requires_slug_and_status() {
        let cli =
            Cli::try_parse_from(["openguild", "quest", "move", "DEV-001", "testing"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::Move { slug, status },
            } => {
                assert_eq!(slug, "DEV-001");
                assert_eq!(status, "testing");
            }
            _ => panic!("expected QuestCmd::Move"),
        }
    }

    #[test]
    fn only_a_closed_stdout_is_swallowed() {
        let p = |s: &str| super::is_closed_stdout_panic(&s.to_string());
        assert!(p("failed printing to stdout: Broken pipe (os error 32)"));
        assert!(p(
            "failed printing to stdout: 파이프를 닫는 중입니다. (os error 232)"
        ));
        assert!(
            !p("failed printing to stderr: Broken pipe (os error 32)"),
            "stdout 만"
        );
        assert!(!p(
            "failed printing to stdout: No space left on device (os error 28)"
        ));
        assert!(!p("index out of bounds"));
    }

    #[test]
    fn confirm_delete_refuses_when_there_is_no_answer() {
        let ask = |input: &str| {
            let mut buf = String::new();
            confirm_delete_from("q? ", "--force", &mut input.as_bytes(), &mut buf)
        };
        assert!(ask("").is_err(), "입력 끝 — 답 없음은 오류");
        assert!(ask("y\n").unwrap());
        assert!(ask("YES\n").unwrap());
        assert!(!ask("n\n").unwrap(), "사람이 N — 취소");
        assert!(!ask("\n").unwrap(), "그냥 Enter — 취소");
    }

    #[test]
    fn retype_takes_slug_and_prefix() {
        let cli = Cli::try_parse_from(["openguild", "quest", "retype", "DEV-001", "bug"]).unwrap();
        match cli.command {
            Command::Quest {
                sub: QuestCmd::Retype { slug, type_prefix },
            } => {
                assert_eq!(slug, "DEV-001");
                assert_eq!(type_prefix, "bug");
            }
            _ => panic!("expected QuestCmd::Retype"),
        }
        assert!(Cli::try_parse_from(["openguild", "quest", "retype", "DEV-001"]).is_err());
    }

    #[test]
    fn move_without_status_errors() {
        let r = Cli::try_parse_from(["openguild", "quest", "move", "DEV-001"]);
        assert!(r.is_err(), "move 는 status 인자 필수");
    }

    // ───────── DEV-211: --compact / --table 플래그 ─────────

    #[test]
    fn compact_requires_json() {
        let r = Cli::try_parse_from(["openguild", "quest", "list", "--compact"]);
        assert!(r.is_err(), "--compact 는 --json 없이는 거부");
        let ok = Cli::try_parse_from(["openguild", "quest", "list", "--json", "--compact"]);
        assert!(ok.is_ok());
        assert!(ok.unwrap().compact);
    }

    #[test]
    fn table_conflicts_with_tree_idonly_count() {
        // --json 은 전역 인자라 clap conflicts 대상이 못 됨 — 핸들러 수동 검증.
        for extra in ["--tree", "--id-only", "--count"] {
            let r = Cli::try_parse_from(["openguild", "quest", "list", "--table", extra]);
            assert!(r.is_err(), "--table 은 {extra} 와 상호배타");
        }
        assert!(Cli::try_parse_from(["openguild", "quest", "list", "--table"]).is_ok());
    }

    #[test]
    fn json_str_respects_compact_flag() {
        let v = serde_json::json!({ "a": 1, "b": [1, 2] });
        JSON_COMPACT.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(json_str(&v).contains('\n'), "기본은 pretty (기존 호환)");
        JSON_COMPACT.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!json_str(&v).contains('\n'), "--compact 는 한 줄");
        // 다른 테스트에 새지 않게 복원.
        JSON_COMPACT.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    // ───────── DEV-378: 플러그인 (CLI) ─────────

    /// `OPENGUILD_HOME` 은 프로세스 전역이라 병렬 테스트가 서로를 덮는다.
    /// env 를 만지는 구간만 잠근다.
    fn plugin_env_lock() -> std::sync::MutexGuard<'static, ()> {
        static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
        L.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 길드 + 플러그인 정의 하나. 반환은 (길드, 이 기계의 동의 파일 홈).
    fn guild_with_plugin(label: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = fresh_tmp(label);
        let home = fresh_tmp(&format!("{label}-home"));
        init_guild_at(&dir, Some(label.into())).unwrap();
        let pd = dir.join(".guild/plugins/ai-notify");
        std::fs::create_dir_all(&pd).unwrap();
        std::fs::write(
            pd.join("plugin.toml"),
            r#"
name  = "ai-notify"
scope = ["gui"]

[[handlers]]
    post = ["quest.created"]
    [handlers.action.post]
        url = "https://example.test/hook"
"#,
        )
        .unwrap();
        (dir, home)
    }

    fn local_backend(dir: &std::path::Path) -> Backend {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = rt.block_on(openguild_core::Store::open(dir)).unwrap();
        Backend::Local(Box::new(LocalBackend {
            store,
            rt,
            guild_path: dir.to_path_buf(),
        }))
    }

    /// BUG-295: 첨부는 sidecar 파일이 진리원이라 캐시 조회가 안 채운다. 그걸 CLI 가 안
    /// 채워서 **첨부가 있어도 없다고 답했다** — 에이전트는 붙여 둔 스펙·목업을 못 본 채
    /// 일하게 된다. 조용히 틀린 답이라 더 나쁘다.
    #[test]
    fn show_reports_the_attachments_that_are_on_disk() {
        let dir = fresh_tmp("attach-show");
        init_guild_at(&dir, Some("attach-show".into())).unwrap();
        let c = local_backend(&dir);

        let Backend::Local(l) = &c else {
            unreachable!()
        };
        let q =
            l.rt.block_on(openguild_core::ops::quests::create_quest(
                &l.store,
                openguild_core::models::CreateQuestRequest {
                    quest_type_id: 1,
                    title: "첨부 있는 퀘스트".into(),
                    description: None,
                    status_slug: "open".into(),
                    urgency: Some(3),
                    parent_quest_id: None,
                },
            ))
            .unwrap();
        // 첨부 실체는 길드 안(`attachments/`)에 있어야 한다 — 밖의 경로는 거절된다.
        let inside = dir.join(".guild/attachments");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(inside.join("spec.md"), "본문").unwrap();
        l.rt.block_on(openguild_core::ops::attachments::add_quest_attachment(
            &l.store,
            &q.quest_id,
            "attachments/spec.md",
            "스펙.md",
        ))
        .unwrap();

        let d = c.quest_by_slug(&q.quest_id).unwrap();
        assert_eq!(d.attachments.len(), 1, "첨부를 안 채웠다");
        assert_eq!(d.attachments[0].name, "스펙.md");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-449: 형광펜은 **앱이 적은 표기**로 찾는다 — `dev-1` · `BOOK-1` 로 물어도 `quest:DEV-001` ·
    /// `library:BOOK-001` 에 칠한 것이 나와야 한다. 없는 대상은 빈 목록이 아니라 오류다 — 오타를
    /// "형광펜 없음" 으로 답하면 에이전트가 칠한 곳이 없다고 믿는다.
    #[test]
    fn highlights_are_found_by_the_name_the_app_wrote() {
        let dir = fresh_tmp("hl-list");
        init_guild_at(&dir, Some("hl-list".into())).unwrap();
        let c = local_backend(&dir);

        let Backend::Local(l) = &c else {
            unreachable!()
        };
        let q =
            l.rt.block_on(openguild_core::ops::quests::create_quest(
                &l.store,
                openguild_core::models::CreateQuestRequest {
                    quest_type_id: 1,
                    title: "칠한 퀘스트".into(),
                    description: None,
                    status_slug: "open".into(),
                    urgency: Some(3),
                    parent_quest_id: None,
                },
            ))
            .unwrap();
        let book =
            l.rt.block_on(openguild_core::ops::library::create_book(
                &l.store,
                "칠한 문서",
                "본문",
                "",
            ))
            .unwrap();
        let paint = |target: String, part: &str, exact: &str| {
            l.rt.block_on(openguild_core::ops::highlights::add_highlight(
                &l.store,
                &target,
                openguild_core::ops::highlights::NewHighlight {
                    part: part.into(),
                    exact: exact.into(),
                    prefix: String::new(),
                    suffix: String::new(),
                },
            ))
            .unwrap();
        };
        paint(
            format!("quest:{}", q.quest_id),
            "comment:3",
            "댓글에 칠한 글",
        );
        paint(
            format!("library:{}", book.book_id()),
            "body",
            "문서에 칠한 글",
        );

        let lower = q.quest_id.to_lowercase();
        let target = c.highlight_target(HighlightScope::Quest, &lower).unwrap();
        assert_eq!(target, format!("quest:{}", q.quest_id));
        let got = c.highlight_list(&target).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].part.as_str(), got[0].exact.as_str()),
            ("comment:3", "댓글에 칠한 글")
        );

        let short = format!("BOOK-{}", book.number);
        let target = c.highlight_target(HighlightScope::Library, &short).unwrap();
        assert_eq!(target, format!("library:{}", book.book_id()));
        assert_eq!(
            c.highlight_list(&target).unwrap()[0].exact,
            "문서에 칠한 글"
        );

        for (scope, id) in [
            (HighlightScope::Quest, "DEV-999"),
            (HighlightScope::Campaign, "C-999"),
            (HighlightScope::Rule, "no-such-rule"),
            (HighlightScope::Library, "BOOK-999"),
        ] {
            assert!(
                c.highlight_target(scope, id).is_err(),
                "없는 대상 {id} 를 오류로 안 봤다"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-449: CLI 로 칠하면 **화면 글자**로 적힌다 — 원문 기호째(`**`)는 화면에 없으니 거절하고, 같은 자리를
    /// 또 칠해도 늘지 않으며, 없는 형광펜을 지우면 오류다.
    #[test]
    fn highlight_add_stores_screen_text_and_remove_reports_missing() {
        let dir = fresh_tmp("hl-add");
        init_guild_at(&dir, Some("hl-add".into())).unwrap();
        let c = local_backend(&dir);

        let Backend::Local(l) = &c else {
            unreachable!()
        };
        let q =
            l.rt.block_on(openguild_core::ops::quests::create_quest(
                &l.store,
                openguild_core::models::CreateQuestRequest {
                    quest_type_id: 1,
                    title: "칠할 퀘스트".into(),
                    description: Some("**굵은** 글과 [[dev-1]] 링크\n".into()),
                    status_slug: "open".into(),
                    urgency: Some(3),
                    parent_quest_id: None,
                },
            ))
            .unwrap();
        let add = |text: &str| {
            run_highlight_cmd(
                &c,
                HighlightScope::Quest,
                HighlightCmd::Add {
                    id: q.quest_id.clone(),
                    text: text.into(),
                    part: "body".into(),
                    nth: None,
                },
                false,
            )
        };
        assert!(
            add("**굵은** 글").is_err(),
            "화면에 없는 원문 기호째를 받았다"
        );
        add("굵은 글과 DEV-1 링크").unwrap();
        add("굵은 글과 DEV-1 링크").unwrap();

        let target = format!("quest:{}", q.quest_id);
        let got = c.highlight_list(&target).unwrap();
        assert_eq!(got.len(), 1, "같은 자리를 또 칠해 늘었다");
        assert_eq!(
            (got[0].part.as_str(), got[0].exact.as_str()),
            ("body", "굵은 글과 DEV-1 링크")
        );
        // BUG-412: 안쪽을 또 칠해도 늘지 않고, 겹치게 칠하면 하나로 합친다.
        add("글과").unwrap();
        add("링크").unwrap();
        assert_eq!(
            c.highlight_list(&target).unwrap().len(),
            1,
            "안쪽을 칠해 늘었다"
        );
        add("굵은 글").unwrap();
        let got = c.highlight_list(&target).unwrap();
        assert_eq!(got.len(), 1, "겹쳐 칠해 늘었다");
        assert_eq!(got[0].exact, "굵은 글과 DEV-1 링크");

        let remove = |hl: &str| {
            run_highlight_cmd(
                &c,
                HighlightScope::Quest,
                HighlightCmd::Remove {
                    id: q.quest_id.clone(),
                    highlight_id: hl.into(),
                },
                false,
            )
        };
        remove(&got[0].id).unwrap();
        assert!(
            remove(&got[0].id).is_err(),
            "없는 형광펜을 지웠는데 오류가 아니다"
        );
        assert!(c.highlight_list(&target).unwrap().is_empty());

        add("굵은 글과").unwrap();
        add("과 DEV-1").unwrap();
        let got = c.highlight_list(&target).unwrap();
        assert_eq!(
            got.iter().map(|h| h.exact.as_str()).collect::<Vec<_>>(),
            ["굵은 글과 DEV-1"],
            "겹친 둘이 하나로 합쳐지지 않았다"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-501: 이 문서를 참고하는 문서 — 만들 때 적은 본문의 링크도 reindex 없이 바로 나온다.
    #[test]
    fn backlinks_list_documents_linking_here_right_after_create() {
        let dir = fresh_tmp("backlinks");
        init_guild_at(&dir, Some("backlinks".into())).unwrap();
        let c = local_backend(&dir);
        let Backend::Local(l) = &c else {
            unreachable!()
        };
        let new = |title: &str, body: Option<String>| {
            l.rt.block_on(openguild_core::ops::quests::create_quest(
                &l.store,
                openguild_core::models::CreateQuestRequest {
                    quest_type_id: 1,
                    title: title.into(),
                    description: body,
                    status_slug: "open".into(),
                    urgency: Some(3),
                    parent_quest_id: None,
                },
            ))
            .unwrap()
        };
        let a = new("대상", None);
        let b = new(
            "참고하는 쪽",
            Some(format!("[[{}]] 을 본다\n", a.quest_id.to_lowercase())),
        );

        let got = c.backlinks("quest", &a.quest_id).unwrap();
        assert_eq!(
            got.iter()
                .map(|x| (x.kind.as_str(), x.id.as_str(), x.title.as_str()))
                .collect::<Vec<_>>(),
            [("quest", b.quest_id.as_str(), "참고하는 쪽")],
            "만들 때 적은 링크가 안 나왔다"
        );
        assert!(c.backlinks("quest", &b.quest_id).unwrap().is_empty());
        run_backlinks(&c, HighlightScope::Quest, &a.quest_id, false).unwrap();
        assert!(run_backlinks(&c, HighlightScope::Quest, "NOPE-9", false).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-295 후속(admin): **요약에서는 개수만.** 이름·경로까지 늘어놓으면 세 줄짜리
    /// 요약이 첨부 목록에 묻힌다. 목록은 `--full` 과 `quest attach list` 가 맡는다.
    #[test]
    fn the_summary_says_how_many_attachments_not_which() {
        let att = |n: usize| -> QuestDetail {
            let mut d = qd("첨부 시험");
            d.attachments = (0..n)
                .map(|i| openguild_core::models::quest::QuestAttachment {
                    path: format!("attachments/x{i}.md"),
                    name: format!("x{i}.md"),
                })
                .collect();
            d
        };
        let summary = quest_summary_lines(&att(3)).join("\n");
        assert!(summary.contains("attachments : 3"), "{summary}");
        assert!(
            !summary.contains("x0.md"),
            "요약에 목록이 들어갔다:\n{summary}"
        );
        // 라벨은 한 줄로 선다 — 콜론 자리가 같아야 눈이 안 흔들린다.
        for label in ["status", "urgency", "attachments"] {
            assert!(
                summary
                    .lines()
                    .any(|l| l.starts_with(&format!("  {label:<11} : "))),
                "`{label}` 줄의 콜론이 안 맞는다:\n{summary}"
            );
        }
        // 전체 보기는 그대로 목록을 낸다.
        let full = attachment_lines(&att(3).attachments, "  ").join("\n");
        assert!(full.contains("x0.md"), "{full}");

        // 첨부가 없으면 그 줄 자체가 없다.
        let none = quest_summary_lines(&att(0)).join("\n");
        assert!(!none.contains("attachments"), "{none}");
    }

    /// **보여주기만 하는 단계가 있어야 한다.** 임의 코드를 돌리는 동의를
    /// 이름만 치고 받아 버리면 무엇에 동의했는지 모른 채 도는 것과 같다.
    #[test]
    fn allow_shows_first_and_only_grants_with_yes() {
        let _g = plugin_env_lock();
        let (dir, home) = guild_with_plugin("allow");
        unsafe { std::env::set_var("OPENGUILD_HOME", &home) };
        let c = local_backend(&dir);

        handle_plugin(
            &c,
            false,
            PluginCmd::Allow {
                name: Some("ai-notify".into()),
                all: false,
                yes: false,
            },
        )
        .unwrap();
        assert_eq!(
            openguild_core::plugins::load_all(&dir).active.len(),
            0,
            "--yes 없이 허용돼 버렸다"
        );

        handle_plugin(
            &c,
            false,
            PluginCmd::Allow {
                name: Some("ai-notify".into()),
                all: false,
                yes: true,
            },
        )
        .unwrap();
        assert_eq!(openguild_core::plugins::load_all(&dir).active.len(), 1);

        // 철회하면 다시 대기로.
        handle_plugin(
            &c,
            false,
            PluginCmd::Revoke {
                name: Some("ai-notify".into()),
                all: false,
            },
        )
        .unwrap();
        let after = openguild_core::plugins::load_all(&dir);
        assert!(after.active.is_empty());
        assert_eq!(after.needs_consent.len(), 1);

        drop(c);
        unsafe { std::env::remove_var("OPENGUILD_HOME") };
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **scope 가 이 컴포넌트가 아니어도 관리는 된다.** 위 플러그인은
    /// `["gui"]` 다 — 관리에서 scope 로 걸러 버리면 GUI 전용 플러그인은
    /// CLI 로 허용할 방법이 없어진다(그리고 GUI 동의 UI 는 아직 없다).
    #[test]
    fn management_covers_plugins_of_other_scopes() {
        let _g = plugin_env_lock();
        let (dir, home) = guild_with_plugin("otherscope");
        unsafe { std::env::set_var("OPENGUILD_HOME", &home) };
        let c = local_backend(&dir);

        // CLI 실행 관점에서는 scope 밖이다.
        let cli_only = openguild_core::plugins::load_for(&dir, openguild_core::plugins::Scope::Cli);
        assert_eq!(cli_only.out_of_scope, vec!["ai-notify"]);
        assert!(cli_only.needs_consent.is_empty());

        // 그런데도 허용은 된다.
        handle_plugin(
            &c,
            false,
            PluginCmd::Allow {
                name: Some("ai-notify".into()),
                all: false,
                yes: true,
            },
        )
        .unwrap();
        let all = openguild_core::plugins::load_all(&dir);
        assert_eq!(all.active.len(), 1, "scope 밖이라 허용조차 못 했다");

        drop(c);
        unsafe { std::env::remove_var("OPENGUILD_HOME") };
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **종료 직전에 유예를 준다.** CLI 는 곧 끝나는 프로세스라 이걸 안 하면
    /// 전송이 도중에 끊긴다 — 명령은 성공했는데 훅만 조용히 사라진다.
    #[test]
    fn dropping_the_backend_drains_pending_deliveries() {
        use openguild_core::plugins::runtime::{Delivery, PluginRuntime};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let _g = plugin_env_lock();
        let (dir, home) = guild_with_plugin("drain");
        unsafe { std::env::set_var("OPENGUILD_HOME", &home) };
        openguild_core::plugins::consent::enable_auto_allow(&dir).unwrap();

        struct Slow(std::sync::Arc<AtomicUsize>);
        impl Delivery for Slow {
            fn deliver(
                &self,
                _p: &openguild_core::plugins::Plugin,
                _a: &openguild_core::plugins::Action,
                _e: &openguild_core::events::Event,
                _b: &serde_json::Value,
                _v: &std::collections::BTreeMap<String, String>,
            ) -> Result<(), String> {
                std::thread::sleep(std::time::Duration::from_millis(200));
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }
        let n = std::sync::Arc::new(AtomicUsize::new(0));
        let c = local_backend(&dir);
        let Backend::Local(l) = &c else { panic!() };
        let loaded = openguild_core::plugins::load_all(&dir);
        assert_eq!(loaded.active.len(), 1);
        l.store
            .events
            .set_sink(std::sync::Arc::new(PluginRuntime::new(
                loaded.active,
                std::sync::Arc::new(Slow(n.clone())),
            )));
        l.rt.block_on(openguild_core::ops::quests::create_quest(
            &l.store,
            openguild_core::models::CreateQuestRequest {
                quest_type_id: 1,
                title: "훅".into(),
                description: None,
                status_slug: "open".into(),
                urgency: Some(3),
                parent_quest_id: None,
            },
        ))
        .unwrap();
        // 아직 안 나갔다 — mutation 은 기다리지 않는다.
        assert_eq!(n.load(Ordering::SeqCst), 0);

        drop(c); // 여기서 유예
        assert_eq!(n.load(Ordering::SeqCst), 1, "종료하며 전송을 버렸다");

        unsafe { std::env::remove_var("OPENGUILD_HOME") };
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// BUG-288: `allow --all` 은 보여주기만 하고(--yes 없이), `revoke --all` 뒤에는 개별
    /// 허용이 먹는다. 둘 다 모드가 아니다.
    #[test]
    fn allow_all_and_revoke_all() {
        let _g = plugin_env_lock();
        let (dir, home) = guild_with_plugin("bulk");
        unsafe { std::env::set_var("OPENGUILD_HOME", &home) };
        let c = local_backend(&dir);
        let active = || openguild_core::plugins::load_all(&dir).active.len();

        handle_plugin(
            &c,
            false,
            PluginCmd::Allow {
                name: None,
                all: true,
                yes: false,
            },
        )
        .unwrap();
        assert_eq!(active(), 0, "--yes 없이 전체 허용돼 버렸다");
        handle_plugin(
            &c,
            false,
            PluginCmd::Allow {
                name: None,
                all: true,
                yes: true,
            },
        )
        .unwrap();
        assert_eq!(active(), 1);

        // 자동 허용 중에도 전체 해제가 먹는다.
        handle_plugin(&c, false, PluginCmd::Trust { yes: true }).unwrap();
        handle_plugin(
            &c,
            false,
            PluginCmd::Revoke {
                name: None,
                all: true,
            },
        )
        .unwrap();
        assert_eq!(active(), 0, "자동 허용이 전체 해제를 덮었다");
        handle_plugin(
            &c,
            false,
            PluginCmd::Allow {
                name: Some("ai-notify".into()),
                all: false,
                yes: true,
            },
        )
        .unwrap();
        assert_eq!(active(), 1);

        drop(c);
        unsafe { std::env::remove_var("OPENGUILD_HOME") };
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// 이름도 `--all` 도 없으면 무엇을 할지 모른다 — 파싱에서 거절한다.
    #[test]
    fn allow_and_revoke_need_a_name_or_all() {
        assert!(Cli::try_parse_from(["openguild", "plugin", "allow"]).is_err());
        assert!(Cli::try_parse_from(["openguild", "plugin", "revoke"]).is_err());
        assert!(Cli::try_parse_from(["openguild", "plugin", "allow", "x", "--all"]).is_err());
        assert!(Cli::try_parse_from(["openguild", "plugin", "allow", "--all", "--yes"]).is_ok());
        assert!(Cli::try_parse_from(["openguild", "plugin", "revoke", "x"]).is_ok());
    }

    /// 자동 허용은 보지 않은 코드를 돌리게 한다 — 확인 없이 받지 않는다.
    #[test]
    fn trust_requires_an_explicit_yes() {
        let _g = plugin_env_lock();
        let (dir, home) = guild_with_plugin("trust");
        unsafe { std::env::set_var("OPENGUILD_HOME", &home) };
        let c = local_backend(&dir);

        assert!(handle_plugin(&c, false, PluginCmd::Trust { yes: false }).is_err());
        assert_eq!(openguild_core::plugins::load_all(&dir).active.len(), 0);
        handle_plugin(&c, false, PluginCmd::Trust { yes: true }).unwrap();
        assert_eq!(openguild_core::plugins::load_all(&dir).active.len(), 1);

        drop(c);
        unsafe { std::env::remove_var("OPENGUILD_HOME") };
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// 동의는 **이 기계**에 남는다. 원격 모드에는 남길 곳이 없다.
    #[test]
    fn management_is_refused_in_remote_mode() {
        let c = Backend::Http(HttpClient::new("http://example.test".into()));
        let e = handle_plugin(&c, false, PluginCmd::List)
            .unwrap_err()
            .to_string();
        assert!(e.contains("로컬") || e.contains("local"), "{e}");
        // events 는 길드도 백엔드도 안 본다 — 원격에서도 나와야 한다.
        assert!(handle_plugin(&c, false, PluginCmd::Events).is_ok());
    }

    /// DEV-489: `event list` 는 원격에서도 나오고, `event fire` 는 이름 · `--data` 를 받는다.
    #[test]
    fn event_commands_parse_and_list_works_anywhere() {
        let c = Backend::Http(HttpClient::new("http://example.test".into()));
        assert!(handle_event(&c, false, EventCmd::List).is_ok());
        assert!(handle_event(&c, true, EventCmd::List).is_ok());
        let cli = Cli::try_parse_from([
            "openguild",
            "event",
            "fire",
            "custom.todo",
            "--data",
            r#"{"a":1}"#,
            "--timeout",
            "5",
        ])
        .unwrap();
        match cli.command {
            Command::Event {
                sub:
                    EventCmd::Fire {
                        name,
                        data,
                        timeout,
                    },
            } => {
                assert_eq!(name, "custom.todo");
                assert_eq!(data.as_deref(), Some(r#"{"a":1}"#));
                assert_eq!(timeout, 5);
            }
            _ => panic!("event fire 로 읽히지 않았다"),
        }
    }

    /// **플러그인이 없으면 sink 를 안 꽂는다** — `ops` 가 이벤트를 만들지도
    /// 않는다([[DEV-374]]). 안 쓰는 사람이 비용을 치르면 안 된다.
    #[test]
    fn a_guild_without_plugins_gets_no_sink() {
        let _g = plugin_env_lock();
        let dir = fresh_tmp("nosink");
        let home = fresh_tmp("nosink-home");
        init_guild_at(&dir, Some("nosink".into())).unwrap();
        unsafe { std::env::set_var("OPENGUILD_HOME", &home) };

        let c = local_backend(&dir);
        install_plugins_for_cli(&c, true);
        let Backend::Local(l) = &c else { panic!() };
        assert!(!l.store.events.has_sink());

        drop(c);
        unsafe { std::env::remove_var("OPENGUILD_HOME") };
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&home);
    }

    // ───────── init_guild_at — tempdir 기반 ─────────

    fn fresh_tmp(label: &str) -> std::path::PathBuf {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("og-cli-{label}-{ns}-{}", {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        }));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn init_creates_guild_file_with_default_name() {
        let dir = fresh_tmp("default");
        // 디렉토리 이름이 default name 으로 쓰이도록 하위 디렉토리 사용
        let sub = dir.join("monitor");
        std::fs::create_dir_all(&sub).unwrap();

        let (path, name) = init_guild_at(&sub, None).unwrap();
        assert_eq!(name, "monitor");
        assert!(path.exists());
        assert_eq!(path.file_name().unwrap(), "monitor.guild");

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("name = \"monitor\""));
        assert!(content.contains("version = \"1.0\""));
        assert!(content.contains("created_at = "));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_uses_name_arg_when_provided() {
        let dir = fresh_tmp("named");
        let (path, name) = init_guild_at(&dir, Some("커스텀이름".into())).unwrap();
        assert_eq!(name, "커스텀이름");
        assert_eq!(path.file_name().unwrap(), "커스텀이름.guild");
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("name = \"커스텀이름\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-102: init 직후 index.db 의 statuses 가 파일 시드와 일치해야 한다.
    /// init 이 reindex 를 안 하면 migration(0001)의 구식 기본 5개 셋이 DB 에
    /// 남아 파일(7개 — testing/returned 포함)과 첫날부터 drift — statuses
    /// 목록이 5개로 보이다가 restore/reindex 시점에 7개로 "바뀌는" 증상.
    #[test]
    fn init_syncs_index_db_statuses_with_seed_files() {
        let dir = fresh_tmp("bug102-statuses");
        init_guild_at(&dir, Some("t".into())).unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let n: i64 = rt.block_on(async {
            let store = openguild_core::Store::open(&dir).await.unwrap();
            sqlx::query_scalar("SELECT COUNT(*) FROM quest_statuses")
                .fetch_one(&store.index_pool)
                .await
                .unwrap()
        });
        assert_eq!(
            n as usize,
            openguild_core::repo::default_statuses().len(),
            "init 직후 DB statuses 수가 파일 시드와 달라 drift (BUG-102)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_preserves_existing_guild_name() {
        // 기존 마커 보존 + --name 인자 무시 (안내 stderr).
        let dir = fresh_tmp("preserve");
        std::fs::write(
            dir.join("existing.guild"),
            "name = \"X\"\nversion = \"1.0\"\ncreated_at = \"2026-01-01\"\n",
        )
        .unwrap();

        let (path, name) = init_guild_at(&dir, Some("new".into())).unwrap();
        assert_eq!(name, "X", "기존 이름 보존");
        assert_eq!(path.file_name().unwrap(), "existing.guild");
        // "new" 라는 새 파일 안 생김
        assert!(!dir.join("new.guild").exists());
        // .guild/ 시드가 추가됨 (idempotent upgrade)
        assert!(dir.join(".guild/types/DEV.toml").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_idempotent_on_full_state() {
        let dir = fresh_tmp("idem");
        let first = init_guild_at(&dir, Some("alpha".into())).unwrap();
        let second = init_guild_at(&dir, None).unwrap();
        assert_eq!(first, second, "두 번째 호출도 같은 결과");
        // 한 마커만 존재
        let guild_files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file() && e.file_name().to_string_lossy().ends_with(".guild"))
            .collect();
        assert_eq!(guild_files.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_creates_dot_guild_structure() {
        let dir = fresh_tmp("dotguild");
        init_guild_at(&dir, Some("test".into())).unwrap();

        assert!(dir.join("test.guild").is_file());
        assert!(dir.join(".guild").is_dir());
        assert!(dir.join(".guild/quests").is_dir());
        assert!(dir.join(".guild/types").is_dir());
        assert!(dir.join(".guild/statuses").is_dir());
        assert!(dir.join(".guild/backups").is_dir());
        assert!(dir.join(".guild/.gitignore").is_file());
        assert!(dir.join(".guild/types/DEV.toml").is_file());
        assert!(dir.join(".guild/statuses/1-open.toml").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-261: 예전엔 `serde_json::json!(...)` 로 만든 값을 `println!` 로
    /// 바로 Display 하는 곳이 곳곳에 있었는데, serde_json::Value 의 Display
    /// 가 항상 compact 라 `--compact` 플래그(JSON_COMPACT) 여부와 무관하게
    /// 늘 한 줄로 나오는 버그 경로였다(json_str 미경유). 새로 추가되는
    /// println 이 이 함정에 다시 빠지지 않게, 자기 소스를 스캔해 회귀를 잡는다.
    #[test]
    fn no_bare_println_json_value_regression() {
        let src = include_str!("main.rs");
        let re_bare = find_bare_println_json_lines(src);
        assert!(
            re_bare.is_empty(),
            "println!(\"{{}}\", serde_json::json!(...)) 직접 사용 발견 (json_str 미경유,\n\
             --compact 무시됨) — json_println!(...) 매크로로 바꾸세요:\n{}",
            re_bare.join("\n")
        );
    }

    /// 위 테스트 전용 — 정규식 크레이트 의존 없이 간단한 상태 기계로
    /// `println!(` 뒤에 (공백 무관) `"{}"` , (공백 무관) `serde_json::json!(`
    /// 이 이어지는 위치를 찾아 그 줄 번호 목록을 반환.
    fn find_bare_println_json_lines(src: &str) -> Vec<String> {
        let mut hits = Vec::new();
        let bytes = src.as_bytes();
        let needle = "println!(";
        let mut i = 0;
        while let Some(rel) = src[i..].find(needle) {
            let start = i + rel;
            let mut j = start + needle.len();
            // 공백/개행 skip.
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if src[j..].starts_with("\"{}\"") {
                let mut k = j + 4;
                while k < bytes.len() && (bytes[k].is_ascii_whitespace() || bytes[k] == b',') {
                    k += 1;
                }
                if src[k..].starts_with("serde_json::json!(") {
                    let line = src[..start].matches('\n').count() + 1;
                    hits.push(format!("line {line}"));
                }
            }
            i = start + needle.len();
        }
        hits
    }

    /// BUG-016: clap doc comment (`/// ...`) 에 적힌 quest 번호가 사용자
    /// 노출되는 help 출력에 leak 한 적 있음. 회귀 방지 — 모든 subcommand 의
    /// about / long_about / help 출력에 `<PREFIX>-<숫자>` 패턴 0건 보장.
    #[test]
    fn help_output_has_no_quest_id_leaks() {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let mut violations: Vec<String> = Vec::new();
        check_help_recursive(&cmd, cmd.get_name(), &mut violations);
        assert!(
            violations.is_empty(),
            "quest id 가 help 출력에 leak:\n{}",
            violations.join("\n")
        );
    }

    /// admin 지적(2026-07-05): 규칙 slug 는 일반 단어와 형식이 같아
    /// `<PREFIX>-<숫자>` 패턴으로는 못 잡는다 — 대신 **이 repo 의 실제
    /// `.guild/rules/*.md` slug 목록**을 읽어 help 에 등장하는지 직접 검사.
    /// (개발 repo 밖에서 실행되면 rules 디렉토리가 없어 자연 skip.)
    #[test]
    fn help_output_has_no_rule_slug_leaks() {
        use clap::CommandFactory;
        let rules_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.guild/rules");
        let Ok(rd) = std::fs::read_dir(&rules_dir) else {
            return; // dogfood 길드 없음 — skip.
        };
        let slugs: Vec<String> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.strip_suffix(".md").map(str::to_string)
            })
            .collect();

        let cmd = Cli::command();
        let mut violations: Vec<String> = Vec::new();
        check_rule_slugs_recursive(&cmd, cmd.get_name(), &slugs, &mut violations);
        assert!(
            violations.is_empty(),
            "규칙 slug 가 help 출력에 leak:\n{}",
            violations.join("\n")
        );
    }

    fn check_rule_slugs_recursive(
        cmd: &clap::Command,
        path: &str,
        slugs: &[String],
        violations: &mut Vec<String>,
    ) {
        let mut owned = cmd.clone();
        let help = owned.render_long_help().to_string().to_lowercase();
        for slug in slugs {
            if help.contains(&slug.to_lowercase()) {
                violations.push(format!("[{path}] '{slug}' in help"));
            }
        }
        for sub in cmd.get_subcommands() {
            let sub_path = format!("{path} {}", sub.get_name());
            check_rule_slugs_recursive(sub, &sub_path, slugs, violations);
        }
    }

    fn check_help_recursive(cmd: &clap::Command, path: &str, violations: &mut Vec<String>) {
        let mut owned = cmd.clone();
        let help = owned.render_long_help().to_string();
        if let Some(found) = find_quest_id(&help) {
            violations.push(format!("[{path}] '{found}' in help"));
        }
        for sub in cmd.get_subcommands() {
            let sub_path = format!("{path} {}", sub.get_name());
            check_help_recursive(sub, &sub_path, violations);
        }
    }

    /// quest ID 형식과 겹치지만 help 에 써도 되는 기술 용어 (오탐 방지).
    const HELP_ID_ALLOWLIST: &[&str] = &["UTF-8", "ISO-8601", "RFC-3339", "SHA-256"];

    /// 처음 발견된 `<PREFIX>-<숫자>` substring (PREFIX 는 ASCII 대문자 2~5).
    /// 단 HELP_ID_ALLOWLIST 의 기술 용어는 건너뜀.
    fn find_quest_id(s: &str) -> Option<&str> {
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            // dash 위치 찾기.
            let Some(dash_rel) = s[i..].find('-') else {
                break;
            };
            let dash = i + dash_rel;
            // dash 앞 — ASCII 대문자 2~5자.
            let prefix_end = dash;
            let mut prefix_start = prefix_end;
            while prefix_start > 0
                && bytes[prefix_start - 1].is_ascii_uppercase()
                && prefix_end - prefix_start < 5
            {
                prefix_start -= 1;
            }
            let prefix_len = prefix_end - prefix_start;
            // dash 뒤 — ASCII 숫자 1자 이상.
            let after = dash + 1;
            let mut digits = after;
            while digits < bytes.len() && bytes[digits].is_ascii_digit() {
                digits += 1;
            }
            // prefix 1자도 잡음 — 캠페인 slug(C-001) leak 도 가드 대상 (admin 지적).
            // 길드 규칙 slug(소문자 단어)는 일반 텍스트와 형식이 같아 패턴으로
            // 원리적으로 구분 불가 — help_output_has_no_rule_slug_leaks 가 실제 slug 목록으로 커버.
            if prefix_len >= 1 && digits > after {
                let candidate = &s[prefix_start..digits];
                // 기술 용어 오탐 skip — 더 긴 용어(ISO-8601 등)의 부분 매칭도
                // 흡수하도록 allowlist 항목이 candidate 를 포함하는지로 검사.
                let allowed = HELP_ID_ALLOWLIST.iter().any(|t| t.contains(candidate));
                if !allowed {
                    return Some(candidate);
                }
            }
            i = dash + 1;
        }
        None
    }

    #[test]
    fn find_quest_id_detects_patterns() {
        assert!(find_quest_id("foo (DEV-001) bar").is_some());
        assert!(find_quest_id("BUG-44 trailing").is_some());
        assert!(find_quest_id("REQ-7").is_some());
        assert!(find_quest_id("no quest id here").is_none());
        assert_eq!(find_quest_id("캠페인 C-001 참고"), Some("C-001")); // 캠페인도 가드.
        assert!(find_quest_id("DEV-").is_none()); // 숫자 없음.
        assert!(find_quest_id("dev-001").is_none()); // 소문자 (규칙 slug 는 별도 테스트가 실제 목록으로 검사).
        // 기술 용어 allowlist — 오탐 아님.
        assert!(find_quest_id("본문을 UTF-8 파일에서 읽기").is_none());
        assert!(find_quest_id("ISO-8601 UTC").is_none());
        // allowlist 용어와 quest id 가 같이 있으면 quest id 는 잡아야 함.
        assert_eq!(find_quest_id("UTF-8 그리고 DEV-001"), Some("DEV-001"));
    }

    /// DEV-263: `openguild docs show <name>` 도 help 와 같은 leak 경로 —
    /// 리포의 md 문서를 컴파일 타임 embed 해 그대로 stdout 출력하므로
    /// 문서 본문의 quest ID 도 다른 길드 에이전트에겐 오인 소지가 있다.
    /// CHANGELOG.md 는 성격상 quest ID 인용이 본문 핵심이라 이 가드에서
    /// 의도적으로 제외(문서 자체가 "이 프로젝트의 변경 이력"임을 전제로
    /// 하므로 이슈/PR 번호를 다는 여느 오픈소스 CHANGELOG 관례와 동일) —
    /// usage/readme 만 검사한다.
    #[test]
    fn embedded_docs_have_no_quest_id_leaks() {
        // "DEV-001" 류는 실제 leak 이 아니라 범용 예시 — 어떤 길드든 그
        // 길드의 첫 DEV quest 는 실제로 DEV-001 이 되므로 특정 정보 노출이
        // 아님. 이 목록 밖의 새 ID 가 나타나면 이 repo 고유 서사("BUG-041
        // 후속" 류)일 가능성이 높으므로 테스트를 실패시켜 사람이 판단하게 함.
        const DOC_ID_ALLOWLIST: &[&str] = &[
            "DEV-001", "DEV-1", "BUG-003", "BUG-045", "C-001", "C-003", "BOOK-002",
        ];

        for (name, body) in [
            ("USAGE.md", include_str!("../../docs/USAGE.md")),
            ("README.md", include_str!("../../README.md")),
            // DEV-496: 플러그인 설명서도 다른 길드의 에이전트가 읽는다.
            (
                "plugins.md",
                include_str!("../../skills/openguild-plugin/skills/openguild/reference/plugins.md"),
            ),
            (
                "openguild-plugins/SKILL.md",
                include_str!("../../skills/openguild-plugin/skills/openguild-plugins/SKILL.md"),
            ),
        ] {
            let mut offset = 0usize;
            loop {
                let rest = &body[offset..];
                let Some(found) = find_quest_id(rest) else {
                    break;
                };
                assert!(
                    DOC_ID_ALLOWLIST.contains(&found),
                    "{name} 에 허용되지 않은 quest id '{found}' 발견 — 이 repo 고유 \
                     서사(historical citation)인지 확인해 제거하거나, 정말 범용 \
                     예시면 DOC_ID_ALLOWLIST 에 추가하세요.",
                );
                let idx = rest
                    .find(found)
                    .expect("find_quest_id 가 찾은 문자열은 반드시 존재");
                offset += idx + found.len();
            }
        }
    }

    #[test]
    fn init_writes_parsable_toml() {
        let dir = fresh_tmp("toml");
        let (path, _) = init_guild_at(&dir, Some("길드 이름".into())).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        // toml 파싱 가능 + 정확한 값
        let parsed: toml::Value = toml::from_str(&content).unwrap();
        assert_eq!(parsed["name"].as_str().unwrap(), "길드 이름");
        assert_eq!(parsed["version"].as_str().unwrap(), "1.0");
        // created_at 은 YYYY-MM-DD 형식
        let date = parsed["created_at"].as_str().unwrap();
        assert_eq!(date.len(), 10);
        assert_eq!(&date[4..5], "-");
        assert_eq!(&date[7..8], "-");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ─── DEV-062: types / statuses subcommand 파싱 ───

    /// DEV-227: quest/campaign/template/backup/check/index/journal/rule 은
    /// sub 없인 에러(list 조차 명시 필요) — type/status 도 동일하게 맞춤.
    /// bare 호출이 조용히 list 로 떨어지던 DEV-062 관행 제거.
    #[test]
    fn cli_types_and_statuses_require_explicit_sub() {
        assert!(Cli::try_parse_from(["openguild", "type"]).is_err());
        assert!(Cli::try_parse_from(["openguild", "status"]).is_err());
    }

    /// DEV-227: type/status 단수형이 canonical, 복수형은 alias 로 계속
    /// 동작해야(기존 스크립트 호환) — sub 는 다른 그룹처럼 필수.
    #[test]
    fn cli_singular_type_status_parse_same_as_plural_alias() {
        for args in [
            ["openguild", "type", "list"],
            ["openguild", "types", "list"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert!(matches!(
                cli.command,
                Command::Types {
                    sub: TypesCmd::List { .. }
                }
            ));
        }
        for args in [
            ["openguild", "status", "list"],
            ["openguild", "statuses", "list"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert!(matches!(
                cli.command,
                Command::Statuses {
                    sub: StatusesCmd::List { .. }
                }
            ));
        }
    }

    /// DEV-231: rule 은 type/status 와 달리 복수형 alias 를 아예 남기지
    /// 않기로 함(사용자 지시) — `rules` 는 이제 unknown subcommand 에러.
    #[test]
    fn cli_rule_singular_only_no_plural_alias() {
        let cli = Cli::try_parse_from(["openguild", "rule", "list"]).unwrap();
        match cli.command {
            Command::Rules { sub } => assert!(matches!(sub, RulesCmd::List { .. })),
            _ => panic!(),
        }
        assert!(
            Cli::try_parse_from(["openguild", "rules", "list"]).is_err(),
            "rules alias 는 완전히 제거됐어야"
        );
    }

    /// 도서관 명령 파싱 — 단수형 top-level + sub 필수 규칙 준수, new/update
    /// 의 --title/--file 조합, delete --yes.
    #[test]
    fn cli_library_subcommands_parse() {
        assert!(
            Cli::try_parse_from(["openguild", "library"]).is_err(),
            "sub 필수"
        );
        let cli = Cli::try_parse_from(["openguild", "library", "list"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Library {
                sub: LibraryCmd::List { .. }
            }
        ));

        let cli = Cli::try_parse_from(["openguild", "library", "show", "BOOK-001"]).unwrap();
        match cli.command {
            Command::Library {
                sub: LibraryCmd::Show { id },
            } => assert_eq!(id, "BOOK-001"),
            _ => panic!(),
        }

        // BUG-281: 옛 이름 `--path` 는 **계속 통해야 한다.** canonical 을
        // `--folder` 로 바꾼 이유가 발견 가능성이지, 남의 스크립트를 깨는 게
        // 아니다. alias 는 조용히 사라지기 쉬워서 둘 다 못 박는다.
        for flag in ["--folder", "--path"] {
            let args = [
                "openguild",
                "library",
                "new",
                "--title",
                "제목",
                flag,
                "아키텍처",
            ];
            match Cli::try_parse_from(args).unwrap().command {
                Command::Library {
                    sub: LibraryCmd::New { folder, .. },
                } => {
                    assert_eq!(folder.as_deref(), Some("아키텍처"), "{flag}");
                }
                _ => panic!("{flag}"),
            }
        }

        // 이동도 마찬가지.
        for flag in ["--folder", "--path"] {
            let args = ["openguild", "library", "update", "BOOK-002", flag, "운영"];
            match Cli::try_parse_from(args).unwrap().command {
                Command::Library {
                    sub: LibraryCmd::Update { folder, .. },
                } => {
                    assert_eq!(folder.as_deref(), Some("운영"), "{flag}");
                }
                _ => panic!("{flag}"),
            }
        }

        // BUG-281: 폴더에 넣을 수 있으면 그 폴더로 찾을 수도 있어야 한다.
        let args = ["openguild", "library", "list", "--folder", "아키텍처"];
        match Cli::try_parse_from(args).unwrap().command {
            Command::Library {
                sub: LibraryCmd::List { folder, .. },
            } => {
                assert_eq!(folder.as_deref(), Some("아키텍처"));
            }
            _ => panic!(),
        }

        let cli = Cli::try_parse_from([
            "openguild",
            "library",
            "update",
            "BOOK-002",
            "--title",
            "t2",
        ])
        .unwrap();
        match cli.command {
            Command::Library {
                sub:
                    LibraryCmd::Update {
                        id,
                        title,
                        file,
                        folder,
                        ..
                    },
            } => {
                assert_eq!(id, "BOOK-002");
                assert_eq!(title.as_deref(), Some("t2"));
                assert!(file.is_none());
                assert!(folder.is_none());
            }
            _ => panic!(),
        }

        let cli =
            Cli::try_parse_from(["openguild", "library", "delete", "BOOK-003", "--yes"]).unwrap();
        match cli.command {
            Command::Library {
                sub: LibraryCmd::Delete { id, yes },
            } => {
                assert_eq!(id, "BOOK-003");
                assert!(yes);
            }
            _ => panic!(),
        }

        let cli =
            Cli::try_parse_from(["openguild", "library", "folder", "new", "아키텍처"]).unwrap();
        match cli.command {
            Command::Library {
                sub:
                    LibraryCmd::Folder {
                        sub: LibraryFolderCmd::New { path },
                    },
            } => {
                assert_eq!(path, "아키텍처");
            }
            _ => panic!(),
        }
        assert!(matches!(
            Cli::try_parse_from(["openguild", "library", "folder", "list"])
                .unwrap()
                .command,
            Command::Library {
                sub: LibraryCmd::Folder {
                    sub: LibraryFolderCmd::List
                }
            }
        ));

        let cli = Cli::try_parse_from([
            "openguild",
            "library",
            "folder",
            "delete",
            "아키텍처/서브",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Command::Library {
                sub:
                    LibraryCmd::Folder {
                        sub: LibraryFolderCmd::Delete { path, yes },
                    },
            } => {
                assert_eq!(path, "아키텍처/서브");
                assert!(yes);
            }
            _ => panic!(),
        }
    }

    /// DEV-397: `library folder move <from> <to>` — 둘 다 위치 인자(새 전체 경로).
    #[test]
    fn cli_library_folder_move_parses() {
        let cli = Cli::try_parse_from([
            "openguild",
            "library",
            "folder",
            "move",
            "설계",
            "보관/설계",
        ])
        .unwrap();
        match cli.command {
            Command::Library {
                sub:
                    LibraryCmd::Folder {
                        sub: LibraryFolderCmd::Move { from, to },
                    },
            } => {
                assert_eq!((from.as_str(), to.as_str()), ("설계", "보관/설계"));
            }
            _ => panic!(),
        }
        assert!(Cli::try_parse_from(["openguild", "library", "folder", "move", "설계"]).is_err());
    }

    /// DEV-399: 플러그인 소스 명령의 모양.
    #[test]
    fn cli_plugin_source_commands_parse() {
        for argv in [
            vec![
                "openguild",
                "plugin",
                "source",
                "add",
                "/tmp/x",
                "--name",
                "mine",
            ],
            vec!["openguild", "plugin", "source", "list"],
            vec!["openguild", "plugin", "source", "remove", "mine"],
            vec!["openguild", "plugin", "available"],
            vec!["openguild", "plugin", "add", "hello@mine"],
            vec!["openguild", "plugin", "remove", "hello"],
            vec!["openguild", "plugin", "reload"],
            vec![
                "openguild",
                "plugin",
                "reload",
                "--remote",
                "http://127.0.0.1:3000",
            ],
        ] {
            assert!(Cli::try_parse_from(argv.clone()).is_ok(), "{argv:?}");
        }
        assert!(
            Cli::try_parse_from(["openguild", "plugin", "source"]).is_err(),
            "sub 필수"
        );
        assert!(
            Cli::try_parse_from(["openguild", "plugin", "add"]).is_err(),
            "대상 필수"
        );
    }

    /// DEV-319: `guild` 는 하위 명령 필수(다른 명사 그룹과 동일 컨벤션).
    #[test]
    fn cli_guild_list_parses() {
        assert!(
            Cli::try_parse_from(["openguild", "guild"]).is_err(),
            "sub 필수"
        );
        let cli = Cli::try_parse_from(["openguild", "guild", "list"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Guild {
                sub: GuildCmd::List
            }
        ));
    }

    /// DEV-187: 새 버전 확인은 최상위 `update` — 길드 점검 묶음(`check`)에 두지 않는다.
    #[test]
    fn cli_update_check_is_top_level() {
        let cli = Cli::try_parse_from(["openguild", "update", "--check"]).unwrap();
        assert!(matches!(cli.command, Command::Update { check: true }));
        let cli = Cli::try_parse_from(["openguild", "update"]).unwrap();
        assert!(matches!(cli.command, Command::Update { check: false }));
        assert!(Cli::try_parse_from(["openguild", "check", "update"]).is_err());
    }

    /// 작업 기록 명령 파싱 — show 의 date/from-to 상호배타, note sub 필수.
    #[test]
    fn cli_worklog_subcommands_parse() {
        assert!(
            Cli::try_parse_from(["openguild", "worklog"]).is_err(),
            "sub 필수"
        );
        let cli = Cli::try_parse_from(["openguild", "worklog", "show"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Worklog {
                sub: WorklogCmd::Show {
                    date: None,
                    from: None,
                    to: None
                }
            }
        ));

        let cli =
            Cli::try_parse_from(["openguild", "worklog", "show", "--date", "2026-07-05"]).unwrap();
        match cli.command {
            Command::Worklog {
                sub: WorklogCmd::Show { date, .. },
            } => {
                assert_eq!(date.as_deref(), Some("2026-07-05"));
            }
            _ => panic!(),
        }
        // --date 와 --from 동시 지정 거부, --from 은 --to 필수.
        assert!(
            Cli::try_parse_from([
                "openguild",
                "worklog",
                "show",
                "--date",
                "2026-07-05",
                "--from",
                "2026-07-01",
                "--to",
                "2026-07-05",
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from(["openguild", "worklog", "show", "--from", "2026-07-01"]).is_err()
        );

        let cli = Cli::try_parse_from([
            "openguild",
            "worklog",
            "note",
            "set",
            "2026-07-05",
            "--file",
            "n.md",
        ])
        .unwrap();
        match cli.command {
            Command::Worklog {
                sub:
                    WorklogCmd::Note {
                        sub: WorklogNoteCmd::Set { date, file },
                    },
            } => {
                assert_eq!(date, "2026-07-05");
                assert!(file.is_some());
            }
            _ => panic!(),
        }
        let cli =
            Cli::try_parse_from(["openguild", "worklog", "note", "clear", "2026-07-05"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Worklog {
                sub: WorklogCmd::Note {
                    sub: WorklogNoteCmd::Clear { .. }
                }
            }
        ));
    }

    /// BUG-111: quest/campaign/template/backup 은 전부 `new` 가 canonical 인데
    /// rules 만 `create` 가 canonical 이라 `rule --help` 에 create 로 나왔음 —
    /// new 를 canonical 로 스왑. DEV-232: create alias 도 사용자 지시로 완전
    /// 제거(rules 복수형 alias 와 동일한 판단 — 남길 이유 없음).
    #[test]
    fn cli_rule_new_is_canonical_create_removed() {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let rule_cmd = cmd
            .get_subcommands()
            .find(|c| c.get_name() == "rule")
            .expect("rule top-level 존재");
        let new_sub = rule_cmd
            .get_subcommands()
            .find(|c| c.get_name() == "new")
            .expect("new 가 canonical 이어야 (help 에 new 로 표시)");
        let aliases: Vec<&str> = new_sub.get_all_aliases().collect();
        assert!(
            aliases.is_empty(),
            "create alias 는 완전히 제거됐어야: {aliases:?}"
        );

        let cli = Cli::try_parse_from(["openguild", "rule", "new", "t1", "--empty"]).unwrap();
        match cli.command {
            Command::Rules {
                sub: RulesCmd::Create { slug, empty, .. },
            } => {
                assert_eq!(slug, "t1");
                assert!(empty);
            }
            _ => panic!(),
        }
        assert!(
            Cli::try_parse_from(["openguild", "rule", "create", "t1", "--empty"]).is_err(),
            "create 는 이제 unknown subcommand 에러여야"
        );
    }

    /// BUG-110: 예전엔 bare `openguild types`/`statuses` 가 list 로 떨어졌는데
    /// DEV-227 의 sub 필수화가 alias 에도 그대로 적용돼 이 하위호환이 깨졌음.
    /// canonical(`type`/`status`)은 sub 필수 유지, legacy alias 만 rewrite 로
    /// list 를 끼워 넣어 예전 동작 복원.
    #[test]
    fn rewrite_legacy_plural_bare_appends_list() {
        let out = rewrite_legacy_plural_bare_invocation(vec!["openguild".into(), "types".into()]);
        assert_eq!(out, vec!["openguild", "types", "list"]);
        let out2 =
            rewrite_legacy_plural_bare_invocation(vec!["openguild".into(), "statuses".into()]);
        assert_eq!(out2, vec!["openguild", "statuses", "list"]);
    }

    #[test]
    fn rewrite_legacy_plural_leaves_canonical_and_explicit_sub_untouched() {
        // canonical 단수형은 안 건드림 — sub 필수 그대로.
        let out = rewrite_legacy_plural_bare_invocation(vec!["openguild".into(), "type".into()]);
        assert_eq!(out, vec!["openguild", "type"]);
        // 이미 서브커맨드가 있으면 안 건드림.
        let out2 = rewrite_legacy_plural_bare_invocation(vec![
            "openguild".into(),
            "types".into(),
            "add".into(),
            "FOO".into(),
        ]);
        assert_eq!(out2, vec!["openguild", "types", "add", "FOO"]);
    }

    #[test]
    fn rewrite_legacy_plural_skips_global_flags() {
        let out = rewrite_legacy_plural_bare_invocation(vec![
            "openguild".into(),
            "--json".into(),
            "statuses".into(),
        ]);
        assert_eq!(out, vec!["openguild", "--json", "statuses", "list"]);
    }

    /// end-to-end: rewrite 를 거치면 legacy plural bare 호출이 실제로 List 로
    /// 파싱되지만, canonical 단수형은 여전히 sub 없인 에러.
    #[test]
    fn cli_legacy_plural_bare_parses_as_list_via_rewrite() {
        let rewritten =
            rewrite_legacy_plural_bare_invocation(vec!["openguild".into(), "types".into()]);
        let cli = Cli::try_parse_from(rewritten).unwrap();
        assert!(matches!(
            cli.command,
            Command::Types {
                sub: TypesCmd::List { .. }
            }
        ));

        let rewritten2 =
            rewrite_legacy_plural_bare_invocation(vec!["openguild".into(), "statuses".into()]);
        let cli2 = Cli::try_parse_from(rewritten2).unwrap();
        assert!(matches!(
            cli2.command,
            Command::Statuses {
                sub: StatusesCmd::List { .. }
            }
        ));

        assert!(Cli::try_parse_from(["openguild", "type"]).is_err());
    }

    #[test]
    fn cli_types_add() {
        let cli = Cli::try_parse_from([
            "openguild",
            "types",
            "add",
            "FOO",
            "--color",
            "#abcdef",
            "--description",
            "x",
        ])
        .unwrap();
        match cli.command {
            Command::Types {
                sub:
                    TypesCmd::Add {
                        prefix,
                        color,
                        description,
                    },
            } => {
                assert_eq!(prefix, "FOO");
                assert_eq!(color, "#abcdef");
                assert_eq!(description.as_deref(), Some("x"));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn cli_types_update_with_clear() {
        let cli =
            Cli::try_parse_from(["openguild", "types", "update", "DEV", "--clear-description"])
                .unwrap();
        match cli.command {
            Command::Types {
                sub:
                    TypesCmd::Update {
                        prefix,
                        new_prefix,
                        clear_description,
                        description,
                        color,
                    },
            } => {
                assert_eq!(prefix, "DEV");
                assert!(new_prefix.is_none());
                assert!(clear_description);
                assert!(description.is_none());
                assert!(color.is_none());
            }
            _ => panic!(),
        }
    }

    /// BUG-018: 'types update --prefix' 가 rename 트리거.
    #[test]
    fn cli_types_update_with_prefix_triggers_rename() {
        let cli = Cli::try_parse_from(["openguild", "types", "update", "DEV", "--prefix", "CORE"])
            .unwrap();
        match cli.command {
            Command::Types {
                sub: TypesCmd::Update {
                    prefix, new_prefix, ..
                },
            } => {
                assert_eq!(prefix, "DEV");
                assert_eq!(new_prefix.as_deref(), Some("CORE"));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn cli_statuses_add_with_name_ko_and_sort_order() {
        let cli = Cli::try_parse_from([
            "openguild",
            "statuses",
            "add",
            "Blocked",
            "--color",
            "#ff0000",
            "--name-ko",
            "막힘",
            "--sort-order",
            "9",
        ])
        .unwrap();
        match cli.command {
            Command::Statuses {
                sub:
                    StatusesCmd::Add {
                        name_en,
                        color,
                        name_ko,
                        sort_order,
                    },
            } => {
                assert_eq!(name_en, "Blocked");
                assert_eq!(color, "#ff0000");
                assert_eq!(name_ko.as_deref(), Some("막힘"));
                assert_eq!(sort_order, Some(9));
            }
            _ => panic!(),
        }
    }

    /// BUG-018: resolve_status_slug 가 name_en / name_ko 도 매칭.
    #[test]
    fn resolve_status_slug_matches_name_en_and_ko() {
        // helper 자체는 Backend 메서드라 unit-test 어려움 — 매칭 헬퍼 match_status_id
        // 가 비슷한 알고리즘 검증을 이미 함. 본 테스트는 알고리즘 정합 확인 (case-
        // insensitive name_en + 공백→언더스코어).
        let list = vec![
            QuestStatus {
                id: 1,
                slug: "open".into(),
                name_en: "Open".into(),
                name_ko: "게시됨".into(),
                color: "".into(),
                sort_order: 1,
                counts_as_done: false,
            },
            QuestStatus {
                id: 2,
                slug: "in_progress".into(),
                name_en: "In Progress".into(),
                name_ko: "진행 중".into(),
                color: "".into(),
                sort_order: 2,
                counts_as_done: false,
            },
        ];
        // 기존 match_status_id 가 name_en 만. 본 quest 가 추가한 name_ko fallback
        // 은 Backend::resolve_status_slug 안에 있음 — integration 테스트는
        // 다음 sprint 의 fixture 기반. 여기선 placeholder.
        assert_eq!(match_status_id("Open", &list), Some(1));
        assert_eq!(match_status_id("In Progress", &list), Some(2));
        assert_eq!(match_status_id("in_progress", &list), Some(2));
    }

    /// BUG-018: 'statuses update --slug' 가 rename 트리거.
    #[test]
    fn cli_statuses_update_with_slug_triggers_rename() {
        let cli = Cli::try_parse_from([
            "openguild",
            "statuses",
            "update",
            "open",
            "--slug",
            "backlog",
        ])
        .unwrap();
        match cli.command {
            Command::Statuses {
                sub: StatusesCmd::Update { slug, new_slug, .. },
            } => {
                assert_eq!(slug, "open");
                assert_eq!(new_slug.as_deref(), Some("backlog"));
            }
            _ => panic!(),
        }
    }
}

/// DEV-441: 원격 도서관 내보내기 — 받은 zip 을 풀 때의 이름 규칙.
#[cfg(test)]
mod remote_export_tests {
    use super::{safe_zip_rel, unique_path};
    use std::path::PathBuf;

    #[test]
    fn zip_names_stay_inside_the_destination() {
        assert_eq!(
            safe_zip_rel("설계/결정/기록.md"),
            Some(PathBuf::from("설계").join("결정").join("기록.md"))
        );
        assert_eq!(safe_zip_rel("./a.md"), Some(PathBuf::from("a.md")));
        // 밖을 가리키는 것은 버린다.
        assert_eq!(safe_zip_rel("../밖.md"), None);
        assert_eq!(safe_zip_rel("설계/../../밖.md"), None);
        assert_eq!(safe_zip_rel("C:/Windows/x.md"), None);
        assert_eq!(safe_zip_rel("..\\밖.md"), None);
        assert_eq!(safe_zip_rel(""), None);
        // 맨 앞 `/` 는 절대 경로가 아니라 dest 아래로 붙는다.
        assert_eq!(safe_zip_rel("/a.md"), Some(PathBuf::from("a.md")));
    }

    #[test]
    fn existing_files_are_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("og-remote-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("문서.md");
        assert_eq!(unique_path(&p), p);
        std::fs::write(&p, "x").unwrap();
        assert_eq!(unique_path(&p), dir.join("문서 (2).md"));
        std::fs::write(dir.join("문서 (2).md"), "y").unwrap();
        assert_eq!(unique_path(&p), dir.join("문서 (3).md"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
