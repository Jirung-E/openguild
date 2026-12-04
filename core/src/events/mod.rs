//! DEV-374: 플러그인이 구독하는 **이벤트**.
//!
//! `ops` 계층이 성공/실패 지점에서 직접 낸다(emit). journal 을 훔쳐보는 값싼
//! 방법을 먼저 검토했다가 접었다 — 자세한 배경은 [[DEV-373]] 이지만 요점은
//! 셋이다:
//!
//! 1. journal 은 **의도**를 하기 전에 쓴다. 뒤에서 실패해도 남으므로 구독하면
//!    실패한 시도까지 나간다.
//! 2. `journal::append` 54곳 중 53곳이 `result` 를 `None` 으로 넘긴다 —
//!    **결과가 없다**. `create_quest` 의 args 에는 새로 부여된 `DEV-007` 이 없다.
//! 3. journal 은 AOF(복구 replay)라 스냅샷 때 truncate 되고 replay 억제가
//!    붙는다. 겸용하면 **복원 중 과거 이벤트가 쏟아진다**.
//!
//! 무엇보다 journal 로는 `pre`/`post` 를 구분할 자리가 없다.
//!
//! # 공개 계약
//!
//! **내부 함수명을 그대로 노출하지 않는다.** 이름과 페이로드 모두 여기서
//! 정의한 것이 계약이고, 내부 구조는 자유롭게 바꿀 수 있다. 내부 op 이름은
//! 동사 위치가 뒤섞이고(`add_attachment` vs `campaign_checklist_add`) 같은
//! 개념을 다르게 부르며(`add_comment_entry` vs `add_campaign_comment`),
//! `toggle_*` 6종은 해결/해제를 구분조차 못 한다.
//!
//! # 구독자가 없으면 아무 일도 안 한다
//!
//! [`Events::wants`] 가 false 면 페이로드를 **만들지도 않는다**. 그래서 플러그인을
//! 쓰지 않는 사용자와 기존 테스트가 비용을 치르지 않는다.

pub mod catalog;
pub mod fire;
pub mod names;
pub mod origin;
pub mod payload;
#[cfg(test)]
mod tests;

use serde_json::{Map, Value, json};
use std::sync::{Arc, RwLock};

/// 이벤트가 mutation 의 어느 쪽에서 났는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// mutation 직전. **관찰만 한다** — 거부(veto)는 지원하지 않는다.
    /// 훅이 죽으면 길드가 멈추기 때문이다(로컬 우선 도구에서 치명적).
    Pre,
    /// mutation 이 끝난 뒤. 성공/실패가 `ok` 로 실린다.
    Post,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Pre => "pre",
            Phase::Post => "post",
        }
    }
}

/// DEV-404: 이 이벤트가 **무엇에 대한 일인지**.
///
/// 댓글·첨부처럼 여러 문서에 달리는 것은 달린 문서(`target`), 나머지는 이름의 앞부분이
/// 가리키는 것이다. 플러그인이 "이 일과 연결된 것" 을 받을 때([[DEV-405]]) 이 하나의 규칙으로
/// 찾는다 — 이벤트 55개마다 받을 수 있는 것을 따로 외우지 않게.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    /// [`SUBJECT_KINDS`] 중 하나.
    pub kind: &'static str,
    /// 사람이 쓰는 식별자 — `DEV-007`, `C-001`, `BOOK-003`, 규칙 slug, 폴더 경로, 날짜 …
    pub id: String,
}

/// 대상의 종류. 앞의 넷이 **문서**이고, 연결된 데이터를 받을 수 있는 것도 이 넷이다.
pub const SUBJECT_KINDS: &[&str] = &[
    "quest", "campaign", "book", "rule", "folder", "type", "status", "tag", "worklog", "backup",
];

/// DEV-405: 이 이름의 이벤트가 가질 수 있는 대상 종류 — 적재 때 `with` 를 검사하는 데 쓴다.
/// 댓글은 퀘스트·캠페인에, 첨부는 퀘스트·캠페인·도서관 문서에 달린다.
pub fn subject_kinds_of(name: &str) -> &'static [&'static str] {
    match name.split_once('.').map(|(r, _)| r) {
        Some("comment") => &["quest", "campaign"],
        Some("attachment") => &["quest", "campaign", "book"],
        Some("quest") => &["quest"],
        Some("campaign") => &["campaign"],
        Some("book") => &["book"],
        Some("rule") => &["rule"],
        Some("folder") => &["folder"],
        Some("type") => &["type"],
        Some("status") => &["status"],
        Some("tag") => &["tag"],
        Some("worklog") => &["worklog"],
        Some("backup") => &["backup"],
        _ => &[],
    }
}

/// REQ-025: 이벤트 JSON 에 **늘 있는** 칸.
pub const COMMON_FIELDS: &[&str] = &[
    "event", "phase", "ts", "guild", "ok", "error", "origin", "subject",
];

/// REQ-025: 그 이름의 이벤트가 실을 수 있는 칸(위 공통 칸 제외). 조건(`when`)의 경로를 적재 때
/// 검사하는 데 쓴다 — 오타 난 경로가 조용히 "안 맞음" 이 되면 왜 안 도는지 알 수 없다.
///
/// 종류별 합집합이라 조금 넉넉하다(`quest.created` 에 `change` 를 적어도 통과한다). 표가 실제와
/// 어긋나면 `events::tests` 가 잡는다 — 실제로 낸 이벤트의 칸이 전부 여기 있어야 한다.
pub fn payload_roots_of(name: &str) -> &'static [&'static str] {
    match name.split_once('.').map(|(r, _)| r) {
        Some("quest") => &["quest", "change", "renamed", "prerequisite", "cascade_ids"],
        Some("comment") => &["comment", "target"],
        Some("campaign") => &["campaign", "quest", "item", "banner"],
        Some("book") => &["book", "change"],
        Some("folder") => &["folder", "from", "books"],
        Some("rule") => &["rule", "change"],
        Some("attachment") => &["attachment", "target"],
        Some("type") => &["type", "change"],
        Some("status") => &["status", "change"],
        Some("tag") => &["tag"],
        Some("worklog") => &["date", "note", "change"],
        Some("backup") => &["path", "timestamp", "size_bytes", "automatic"],
        // DEV-489: 들어감 — 누가(`app` / `web`). 커스텀 — `event fire --data` 로 실려 온 값.
        Some("guild") => &["via"],
        Some("custom") => &["data"],
        _ => &[],
    }
}

/// 플러그인에게 전달되는 한 건.
#[derive(Debug, Clone)]
pub struct Event {
    /// 공개 이름 — `quest.created` 처럼 `리소스.동사`.
    pub name: &'static str,
    pub phase: Phase,
    /// ISO 8601 + TZ offset.
    pub ts: String,
    /// 길드 이름(길드 루트 디렉터리명).
    pub guild: String,
    /// `Phase::Post` 에서만 실린다. **`pre` 에는 아예 없다** — 아직 결과가
    /// 없는데 `false` 를 실으면 실패로 오해된다.
    pub ok: Option<bool>,
    /// 실패했을 때의 메시지. 성공이면 없다.
    pub error: Option<String>,
    /// 리소스별 본문 — `{"quest": {...}, "comment": {...}}`.
    pub data: Map<String, Value>,
    /// DEV-401: 누가 일으켰나 — 거쳐 온 플러그인들. 이 목록에 있는 플러그인에는 안 보낸다.
    pub origin: origin::Origin,
    /// DEV-433: 이 변경이 쓴 파일의 번호 — 그 문서를 openguild 가 몇 번 고쳤나. **순서를 알리는 데만** 쓴다:
    /// 프로세스가 다르면 알림이 늦게 도착할 수 있으니, 받는 쪽이 "더 큰 번호를 이미 봤으면 버린다" 를 한다.
    /// 본문 파일과 댓글 파일은 **따로** 센다 — `comment.*` 는 댓글 파일의 번호다. 없으면(바뀌기 전 단계,
    /// 첨부 · 메모 · 일지 · 백업 · 정의들) 싣지 않는다. 자세한 것은 `repo::version`.
    pub version: Option<u64>,
}

impl Event {
    /// DEV-404: 대상. 모든 공개 이벤트에 있어야 한다 — `events::tests` 가 실제로 낸 이벤트 전부로
    /// 확인한다.
    pub fn subject(&self) -> Option<Subject> {
        let text = |v: &Value, key: &str| {
            v.get(key)
                .and_then(|x| x.as_str())
                .filter(|x| !x.is_empty())
                .map(str::to_string)
        };
        // 댓글·첨부 — 어디에 달렸나.
        if let Some(t) = self.data.get("target") {
            let kind = match t.get("kind").and_then(|k| k.as_str())? {
                "quest" => "quest",
                "campaign" => "campaign",
                "book" => "book",
                "rule" => "rule",
                _ => return None,
            };
            return text(t, "id").map(|id| Subject { kind, id });
        }
        let (resource, _) = self.name.split_once('.')?;
        let (kind, field, key) = match resource {
            "quest" => ("quest", "quest", "id"),
            "campaign" => ("campaign", "campaign", "id"),
            "book" => ("book", "book", "id"),
            "rule" => ("rule", "rule", "slug"),
            "folder" => ("folder", "folder", "path"),
            "type" => ("type", "type", "prefix"),
            "status" => ("status", "status", "slug"),
            "tag" => ("tag", "tag", "slug"),
            // 노트와 백업은 본문이 곧 대상이라 싸개가 없다.
            "worklog" => {
                return self
                    .data
                    .get("date")
                    .and_then(|d| d.as_str())
                    .map(|d| Subject {
                        kind: "worklog",
                        id: d.to_string(),
                    });
            }
            "backup" => {
                return self
                    .data
                    .get("timestamp")
                    .and_then(|d| d.as_str())
                    .map(|d| Subject {
                        kind: "backup",
                        id: d.to_string(),
                    });
            }
            _ => return None,
        };
        let id = text(self.data.get(field)?, key)?;
        Some(Subject { kind, id })
    }

    /// 플러그인이 받는 JSON. **이 모양이 계약이다** — 내부 구조체를 그대로
    /// 흘리지 않는다(필드를 바꾸면 플러그인이 깨진다).
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("event".into(), json!(self.name));
        m.insert("phase".into(), json!(self.phase.as_str()));
        m.insert("ts".into(), json!(self.ts));
        m.insert("guild".into(), json!(self.guild));
        if let Some(ok) = self.ok {
            m.insert("ok".into(), json!(ok));
        }
        if let Some(e) = &self.error {
            m.insert("error".into(), json!(e));
        }
        m.insert("origin".into(), self.origin.to_json());
        if let Some(v) = self.version {
            m.insert("version".into(), json!(v));
        }
        if let Some(sub) = self.subject() {
            m.insert("subject".into(), json!({ "kind": sub.kind, "id": sub.id }));
        }
        for (k, v) in &self.data {
            m.insert(k.clone(), v.clone());
        }
        Value::Object(m)
    }
}

/// DEV-407: 바뀌기 **전** 단계의 답.
///
/// 플러그인이 변경을 막거나 들어갈 값을 고칠 수 있다. 막으면 mutation 은 그 이유와 함께 실패한다
/// — 사용자가 화면에서 그 문장을 본다.
#[derive(Debug, Clone, Default)]
pub struct PreOutcome {
    /// 막은 이유. `None` 이면 통과.
    pub blocked: Option<String>,
    /// 바꿀 칸 — 그 이벤트의 주된 문서(`quest`/`comment`)의 필드 이름.
    pub changes: Map<String, Value>,
    /// DEV-465: 플러그인이 **대신 처리했다** — 변경은 하지 않지만 실패도 아니다(예: 댓글 `/session` 이
    /// 댓글 대신 세션을 연다). 사용자에게 보일 문장. 막은 것과 같이 뒤 플러그인은 묻지 않는다.
    pub instead: Option<String>,
}

impl PreOutcome {
    pub fn is_blocked(&self) -> bool {
        self.blocked.is_some()
    }

    /// DEV-465: 막았거나 대신 처리했다 — 어느 쪽이든 여기서 멈춘다.
    pub fn stops(&self) -> bool {
        self.blocked.is_some() || self.instead.is_some()
    }

    /// DEV-465: 변경을 멈춰야 하면 그 오류 — 막았으면 `BadRequest`, 대신 처리했으면 `Instead`.
    pub fn refusal(&self) -> Option<crate::error::AppError> {
        use crate::error::AppError;
        if let Some(r) = &self.blocked {
            return Some(AppError::BadRequest(r.clone()));
        }
        self.instead.clone().map(AppError::Instead)
    }

    /// 바뀐 글자 하나 — 없거나 글자가 아니면 `None`.
    pub fn text(&self, field: &str) -> Option<String> {
        self.changes.get(field)?.as_str().map(str::to_string)
    }

    /// 바뀐 정수 하나.
    pub fn int(&self, field: &str) -> Option<i64> {
        self.changes.get(field)?.as_i64()
    }

    /// DEV-498: 바뀐 참/거짓 하나.
    pub fn flag(&self, field: &str) -> Option<bool> {
        self.changes.get(field)?.as_bool()
    }
}

/// 이벤트를 실제로 받아 처리하는 쪽. 플러그인 적재기가 구현한다([[DEV-375]]).
pub trait EventSink: Send + Sync {
    /// 이 이벤트를 구독하는 곳이 있나. **페이로드를 만들기 전에** 물어본다.
    fn wants(&self, name: &str, phase: Phase) -> bool;
    /// 전달. **여기서 오래 붙들면 안 된다** — 호출자는 mutation 경로이고 길드 잠금을 쥐고 있다.
    /// (BUG-339: `wait` 를 적은 줄도 여기서 돌리지 않는다 — 모아 두었다가 [`after_unlock`](Self::after_unlock).)
    fn dispatch(&self, event: Event);

    /// BUG-339: 길드 잠금이 풀린 뒤에 불린다. `dispatch` 가 모아 둔 "끝날 때까지 기다리는" 일을 여기서
    /// 한다 — `dispatch` 는 잠금 안에서 불리므로 거기서 기다리면 그 일이 길드를 다시 잠글 수 없다.
    fn after_unlock(&self) {}

    /// DEV-407: 바뀌기 **전**에 묻는다 — 막을지, 값을 고칠지. 여기서는 **기다린다**(그게 요점이다).
    /// 기본은 "아무도 안 막는다".
    fn ask(&self, _event: Event) -> PreOutcome {
        PreOutcome::default()
    }
    /// 아직 나가지 못한 것들에 짧은 유예를 준다. 곧 끝나는 프로세스(CLI)가
    /// 종료 직전에 부른다. 시간 안에 다 나갔으면 `true`.
    ///
    /// 기본값은 "붙들 게 없다" — 동기 구현은 이걸 그대로 쓰면 된다.
    fn drain(&self, _budget: std::time::Duration) -> bool {
        true
    }
    /// 전달 중 쌓인 문제. **조용히 삼키지 않기 위한 것**이라 누군가 읽어야
    /// 의미가 있다 — 컴포넌트가 사용자에게 보여준다([[DEV-381]]).
    fn problems(&self) -> Vec<String> {
        Vec::new()
    }
}

/// `Store` 가 들고 다니는 이벤트 출구. sink 가 없으면 전부 no-op.
#[derive(Clone, Default)]
pub struct Events(Arc<RwLock<Option<Arc<dyn EventSink>>>>);

impl std::fmt::Debug for Events {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.has_sink() {
            "Events(sink)"
        } else {
            "Events(none)"
        })
    }
}

impl Events {
    /// 플러그인 적재기가 자기를 꽂는다. 없으면 이벤트는 만들어지지도 않는다.
    pub fn set_sink(&self, sink: Arc<dyn EventSink>) {
        if let Ok(mut w) = self.0.write() {
            *w = Some(sink);
        }
    }

    pub fn clear_sink(&self) {
        if let Ok(mut w) = self.0.write() {
            *w = None;
        }
    }

    pub fn has_sink(&self) -> bool {
        self.0.read().map(|r| r.is_some()).unwrap_or(false)
    }

    pub fn wants(&self, name: &str, phase: Phase) -> bool {
        match self.0.read() {
            Ok(r) => r.as_ref().is_some_and(|s| s.wants(name, phase)),
            // 잠금이 오염됐으면 이벤트를 포기한다 — 길드 동작을 막지 않는다.
            Err(_) => false,
        }
    }

    /// DEV-407: 바뀌기 전 단계의 답을 받는다. sink 가 없으면 통과.
    pub fn ask(&self, event: Event) -> PreOutcome {
        match self.0.read() {
            Ok(r) => r.as_ref().map(|s| s.ask(event)).unwrap_or_default(),
            Err(_) => PreOutcome::default(),
        }
    }

    /// BUG-339: 길드 잠금이 풀린 뒤 — 기다리는 줄을 돌린다. sink 를 꺼내 들고 읽기 잠금은 놓은 뒤에
    /// 부른다(길게 걸릴 수 있어서, 그동안 플러그인을 다시 꽂는 쪽을 막지 않게).
    pub fn after_unlock(&self) {
        let sink = match self.0.read() {
            Ok(r) => r.as_ref().cloned(),
            Err(_) => None,
        };
        if let Some(s) = sink {
            s.after_unlock();
        }
    }

    pub fn dispatch(&self, event: Event) {
        if let Ok(r) = self.0.read()
            && let Some(s) = r.as_ref()
        {
            s.dispatch(event);
        }
    }

    /// 전달 중 쌓인 문제 — sink 가 없으면 빈 목록.
    pub fn problems(&self) -> Vec<String> {
        match self.0.read() {
            Ok(r) => r.as_ref().map(|s| s.problems()).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    /// 종료 직전에 부른다. sink 가 없으면 기다릴 것도 없다.
    pub fn drain(&self, budget: std::time::Duration) -> bool {
        match self.0.read() {
            Ok(r) => r.as_ref().is_none_or(|s| s.drain(budget)),
            Err(_) => true,
        }
    }
}
