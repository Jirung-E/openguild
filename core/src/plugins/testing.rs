//! DEV-412: `openguild plugin test` — 플러그인의 **시험 스크립트**를 돌린다.
//!
//! ```rhai
//! // main.test.rhai
//! fn test_done_goes_out() {
//!     let r = fire("quest.status_changed",
//!                  #{ quest: #{ id: "DEV-1" }, change: #{ from: "open", to: "done" } });
//!     assert_eq(r.commands.len(), 1);
//!     assert_eq(r.commands[0].action, "telegram");
//!     assert(r.lines.contains("보내기"), "그 줄이 안 불렸다");
//! }
//! ```
//!
//! # 실제와 같은 길로 돈다
//!
//! `fire` 는 줄 고르기·`when`·`with`·순서를 [`super::runtime::run_lines`] 그대로 쓴다. 시험용
//! 실행기를 따로 만들면 **시험은 통과하는데 실제로는 안 도는** 일이 생긴다.
//!
//! 다른 것은 둘뿐이다.
//!
//! - 나가는 것이 없다. 명령은 실행하지 않고 [`Recorder`] 가 적기만 한다.
//! - `with` 는 길드 파일 대신 시험이 넘긴 값을 쓴다 — 길드 없이 돌 수 있어야 한다.
//!
//! # 시험 파일
//!
//! 플러그인 폴더의 `*.test.rhai`. `test_` 로 시작하는 인자 없는 함수가 시험 하나다. 시험 파일은
//! `scripts` 에 적지 않는다 — 적으면 진짜로 도는 코드가 된다.

use super::runtime::{Delivery, Probe, run_lines};
use super::script::{self, CommandKind, Hooks};
use super::{Action, Plugin};
use crate::events::{Event, Phase};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// 시험 파일 이름의 끝.
pub const TEST_SUFFIX: &str = ".test.rhai";
/// 시험 함수의 이름 앞.
pub const TEST_PREFIX: &str = "test_";

/// 나가는 것을 **적기만** 하는 전달. 시험이 진짜로 HTTP 를 쏘면 시험이 아니다.
#[derive(Default)]
pub struct Recorder {
    seen: Mutex<Vec<Value>>,
}

impl Recorder {
    pub(super) fn take(&self) -> Vec<Value> {
        self.seen
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    }

    fn push(&self, v: Value) {
        if let Ok(mut s) = self.seen.lock() {
            s.push(v);
        }
    }
}

impl Delivery for Recorder {
    fn deliver(
        &self,
        plugin: &Plugin,
        action: &Action,
        _event: &Event,
        body: &Value,
        _values: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        // 동작의 **이름**을 돌려줘야 시험이 읽기 좋다. 정의에서 같은 것을 찾아 이름을 얻는다.
        let name = plugin
            .def
            .all_actions()
            .into_iter()
            .find(|(_, a)| std::ptr::eq(*a, action))
            .map(|(n, _)| n)
            .unwrap_or_default();
        self.push(json!({
            "kind": match action {
                Action::Post { .. } => "send",
                Action::Run { .. } => "run",
            },
            "action": name,
            "target": target(action),
            "body": body,
        }));
        Ok(())
    }

    fn guild_command(
        &self,
        _plugin: &Plugin,
        kind: CommandKind,
        body: &Value,
        _event: &Event,
    ) -> Result<(), String> {
        self.push(json!({ "kind": kind.verb(), "action": "", "target": "", "body": body }));
        Ok(())
    }
}

fn target(a: &Action) -> String {
    match a {
        Action::Post { url, .. } => url.clone(),
        Action::Run { .. } => a
            .run_command()
            .map(|(c, args)| format!("{c} {}", args.join(" ")).trim_end().to_string())
            .unwrap_or_default(),
    }
}

/// 시험 하나가 `fire` 를 부를 때 돌아가는 것. 엔진에 등록되는 값이라 빌려 쓸 수 없어(엔진은
/// `'static` 을 요구한다) 적재된 플러그인을 통째로 들고 있는다 — 시험 한 번의 일이라 싸다.
struct Fire {
    plugin: Plugin,
    /// 이 시험 하나 동안만 먹는 설정값. 시험마다 비운다 — 앞 시험이 켠 것이 다음 시험에
    /// 남아 있으면 "따로 돌리면 실패하는 시험" 이 된다.
    overrides: Mutex<BTreeMap<String, Value>>,
    /// `set_query` 가 정한 목록. 설정값과 같은 이유로 시험마다 비운다.
    queries: std::sync::Arc<GivenQueries>,
    /// DEV-479: `set_answer` 가 정한 `ask()` 의 답. 시험마다 아니요로 돌린다.
    answer: std::sync::Arc<GivenAnswer>,
}

impl Fire {
    fn reset(&self) {
        if let Ok(mut o) = self.overrides.lock() {
            o.clear();
        }
        if let Ok(mut q) = self.queries.0.lock() {
            q.clear();
        }
        self.answer
            .0
            .store(false, std::sync::atomic::Ordering::SeqCst);
        // DEV-494: 시험마다 어디서 도는지 모르는 상태에서 시작한다 — 앞 시험의 `set_runtime` 이 새지 않게.
        if let Some(sc) = self.plugin.compiled.as_deref() {
            sc.clear_runtime();
        }
    }
}

/// 시험의 `ask()` — 묻지 않고 시험이 `set_answer` 로 정한 답을 돌려준다(정하지 않으면 아니요).
#[derive(Default)]
struct GivenAnswer(std::sync::atomic::AtomicBool);

impl script::Asker for GivenAnswer {
    fn ask(
        &self,
        _text: &str,
        _options: &super::guild::AskOptions,
        _client: Option<&str>,
    ) -> Result<bool, String> {
        Ok(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
}

/// 시험의 `query()` — 길드 없이, 시험이 `set_query` 로 정한 목록을 돌려준다.
#[derive(Default)]
struct GivenQueries(Mutex<BTreeMap<(String, String), Value>>);

impl script::QuerySource for GivenQueries {
    fn query(&self, of: &str, q: &str, _fresh: bool) -> Result<Value, String> {
        super::schedule::Of::parse(of)?;
        self.0
            .lock()
            .ok()
            .and_then(|m| m.get(&(of.to_string(), q.to_string())).cloned())
            .ok_or_else(|| {
                crate::tf!(
                    "시험이 정하지 않은 쿼리입니다 — `set_query(\"{of}\", \"{q}\", [...])` 로 결과를 정하세요",
                    "this query has no result in the test — set one with `set_query(\"{of}\", \"{q}\", [...])`"
                )
            })
    }
}

impl Hooks for Fire {
    fn fire(&self, name: &str, payload: Value, with: Value) -> Result<Value, String> {
        let over = self.overrides.lock().map(|o| o.clone()).unwrap_or_default();
        fire_with(&self.plugin, name, payload, with, &over)
    }

    fn set_config(&self, key: &str, value: Value) {
        if let Ok(mut o) = self.overrides.lock() {
            o.insert(key.to_string(), value);
        }
    }

    fn set_query(&self, of: &str, q: &str, items: Value) {
        if let Ok(mut m) = self.queries.0.lock() {
            m.insert((of.to_string(), q.to_string()), items);
        }
    }

    fn set_runtime(&self, scope: super::Scope) {
        if let Some(sc) = self.plugin.compiled.as_deref() {
            sc.set_runtime(scope);
        }
    }
    fn set_answer(&self, yes: bool) {
        self.answer
            .0
            .store(yes, std::sync::atomic::Ordering::SeqCst);
    }

    fn tick(&self, line: &str) -> Result<Value, String> {
        let over = self.overrides.lock().map(|o| o.clone()).unwrap_or_default();
        tick_with(&self.plugin, line, &over)
    }
}

/// DEV-458: 시간마다 도는 줄(`every`) 하나를 돌린다 — 함수의 `query()` 는 시험이 `set_query` 로 정한 목록을 받는다.
pub fn tick_with(
    p: &Plugin,
    line: &str,
    config: &BTreeMap<String, Value>,
) -> Result<Value, String> {
    let Some(i) = p
        .def
        .handlers
        .iter()
        .position(|h| h.every.is_some() && h.id.as_deref() == Some(line))
    else {
        return Err(crate::tf!(
            "`{line}` 은 시간마다 도는 줄(`every`)의 `id` 가 아닙니다",
            "`{line}` is not the `id` of a scheduled (`every`) line"
        ));
    };
    let recorder = Recorder::default();
    let log = super::runtime::Problems::default();
    let mut probe = Probe::default();
    let mut cfg: BTreeMap<String, Value> = super::values::resolve(&p.guild_root, &p.def)
        .into_iter()
        .filter_map(|(k, r)| r.value.map(|v| (k, v)))
        .collect();
    cfg.extend(config.iter().map(|(k, v)| (k.clone(), v.clone())));
    super::schedule::run_line(
        p,
        i,
        &p.def.name,
        &cfg,
        &BTreeMap::new(),
        &recorder,
        &log,
        Some(&mut probe),
    );
    let problems = log.lock().map(|l| l.clone()).unwrap_or_default();
    Ok(json!({
        "lines": probe.lines,
        "commands": recorder.take(),
        "problems": problems,
    }))
}

/// 이벤트 하나를 흘려 보고 무슨 일이 났는지 돌려준다.
pub fn fire(p: &Plugin, name: &str, payload: Value, with: Value) -> Result<Value, String> {
    fire_with(p, name, payload, with, &BTreeMap::new())
}

/// 위와 같되 설정값을 덮어쓴다(`set_config`).
pub fn fire_with(
    p: &Plugin,
    name: &str,
    payload: Value,
    with: Value,
    config: &BTreeMap<String, Value>,
) -> Result<Value, String> {
    let (phase, bare) = match name.strip_prefix("pre:") {
        Some(rest) => (Phase::Pre, rest),
        None => (Phase::Post, name),
    };
    let known: &[&'static str] = match phase {
        Phase::Pre => crate::events::names::PRE_CAPABLE,
        Phase::Post => crate::events::names::ALL,
    };
    // DEV-489: 들어감 · 커스텀도 시험에서 일으킬 수 있다(바뀐 뒤 단계만).
    let quiet = (phase == Phase::Post
        && (crate::events::names::LIFECYCLE.contains(&bare)
            || crate::events::names::is_custom(bare)))
    .then(|| crate::events::names::intern(bare));
    let Some(event_name) = quiet.or_else(|| known.iter().find(|n| **n == bare).copied()) else {
        return Err(crate::tf!(
            "`{name}` 은 {} 단계의 이벤트가 아닙니다 — `openguild event list` 로 확인하세요",
            "`{name}` is not a {} event — check with `openguild event list`",
            if phase == Phase::Pre {
                crate::tf!("바뀌기 전", "before-change")
            } else {
                crate::tf!("바뀐 뒤", "after-change")
            }
        ));
    };
    let data = match payload {
        Value::Object(m) => m,
        Value::Null => serde_json::Map::new(),
        other => {
            return Err(crate::tf!(
                "이벤트 값은 표여야 합니다 (받은 것: {other})",
                "the event value must be a table (got: {other})"
            ));
        }
    };
    let given: BTreeMap<String, Value> = match with {
        Value::Object(m) => m.into_iter().collect(),
        _ => BTreeMap::new(),
    };
    let event = Event {
        name: event_name,
        phase,
        ts: crate::time::now_local_iso8601(),
        guild: p.def.name.clone(),
        ok: Some(true),
        error: None,
        data,
        origin: Default::default(),
        version: None,
    };

    let recorder = Recorder::default();
    let log = super::runtime::Problems::default();
    let mut probe = Probe {
        given: Some(&given),
        ..Default::default()
    };
    let mut answer = crate::events::PreOutcome::default();
    let mut cfg: BTreeMap<String, Value> = super::values::resolve(&p.guild_root, &p.def)
        .into_iter()
        .filter_map(|(k, r)| r.value.map(|v| (k, v)))
        .collect();
    cfg.extend(config.iter().map(|(k, v)| (k.clone(), v.clone())));
    let subst: BTreeMap<String, String> = BTreeMap::new();
    let want = phase;
    run_lines(
        p,
        &event,
        &cfg,
        &subst,
        &recorder,
        &log,
        (phase == Phase::Pre).then_some(&mut answer),
        Some(&mut probe),
        |h| h.phase() == want,
    );
    let problems = log.lock().map(|l| l.clone()).unwrap_or_default();
    Ok(json!({
        "lines": probe.lines,
        "commands": recorder.take(),
        "blocked": answer.blocked,
        "instead": answer.instead,
        "changes": answer.changes,
        // 조용히 넘어간 실패(권한 없음, 없는 동작 이름, 스크립트가 던짐)도 보여야 한다 —
        // 안 보이면 "왜 명령이 없지" 에서 멈춘다.
        "problems": problems,
    }))
}

/// 시험 하나의 결과.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TestResult {
    pub file: String,
    pub name: String,
    pub failure: Option<String>,
}

/// 한 폴더의 시험을 다 돌린다. 시험 파일이 없으면 빈 목록(오류가 아니다).
pub fn run_tests(p: &Plugin) -> Result<Vec<TestResult>, String> {
    let files = test_files(&p.dir);
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let mut sources: Vec<(String, String)> = Vec::new();
    for f in &files {
        let src = std::fs::read_to_string(p.dir.join(f))
            .map_err(|e| crate::tf!("{f} 를 읽지 못했습니다: {e}", "could not read {f}: {e}"))?;
        sources.push((f.clone(), src));
    }
    // 시험 파일은 플러그인 스크립트와 **한 공간**이다 — 도우미 함수를 그대로 부를 수 있어야
    // 시험을 쓸 수 있다.
    for s in &p.def.scripts {
        let src = std::fs::read_to_string(p.dir.join(s))
            .map_err(|e| crate::tf!("{s} 를 읽지 못했습니다: {e}", "could not read {s}: {e}"))?;
        sources.push((s.clone(), src));
    }
    let queries = std::sync::Arc::new(GivenQueries::default());
    if let Some(sc) = p.compiled.as_deref()
        && p.def.permissions.iter().any(|x| x == "query")
    {
        sc.set_query_source(queries.clone());
    }
    let answer = std::sync::Arc::new(GivenAnswer::default());
    if let Some(sc) = p.compiled.as_deref()
        && p.def.permissions.iter().any(|x| x == "ask")
    {
        sc.set_asker(answer.clone());
    }
    let hooks = std::sync::Arc::new(Fire {
        plugin: p.clone(),
        overrides: Mutex::new(BTreeMap::new()),
        queries,
        answer,
    });
    let script =
        script::Script::compile_test(&sources, hooks.clone()).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (name, arity) in script.function_names() {
        if arity != 0 || !name.starts_with(TEST_PREFIX) {
            continue;
        }
        let file = files
            .iter()
            .find(|f| {
                std::fs::read_to_string(p.dir.join(f))
                    .map(|s| s.contains(&format!("fn {name}(")))
                    .unwrap_or(false)
            })
            .cloned()
            .unwrap_or_default();
        hooks.reset();
        script.clear_runtime();
        out.push(TestResult {
            file,
            name: name.clone(),
            failure: script.call_test(&name).err(),
        });
    }
    Ok(out)
}

/// 폴더 안의 시험 파일들(이름순).
pub fn test_files(dir: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|f| f.ends_with(TEST_SUFFIX))
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{MANIFEST, load_all, plugins_dir};

    fn guild(label: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let g = std::env::temp_dir().join(format!("og-test-{label}-{ns}-{}", crate::test_seq()));
        let dir = plugins_dir(&g).join("p");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, body) in files {
            std::fs::write(dir.join(name), body).unwrap();
        }
        g
    }

    const DEF: &str = r#"
name = "p"
scope = ["cli"]
scripts = ["main.rhai"]

[actions.out.post]
url = "https://example.test/hook"

[[handlers]]
id = "보내기"
post = ["quest.status_changed"]
call = "on_status"
[handlers.when]
"change.to" = ["done"]

[[handlers]]
id = "막기"
pre = ["quest.deleted"]
call = "guard"
"#;

    const SCRIPT: &str = r#"
fn on_status(e) { send("out", #{ id: e.quest.id }); }
fn guard(e) { if e.quest.id == "DEV-9" { return "지우지 마세요" } }
"#;

    fn loaded(g: &std::path::Path) -> Plugin {
        let mut l = load_all(g);
        assert!(l.errors.is_empty(), "{:?}", l.errors);
        l.needs_consent.remove(0)
    }

    /// 조건이 걸린 줄은 맞을 때만 불리고, 나간 것은 **적히기만** 한다.
    #[test]
    fn firing_an_event_runs_the_matching_lines_only() {
        let g = guild("fire", &[(MANIFEST, DEF), ("main.rhai", SCRIPT)]);
        let p = loaded(&g);
        let hit = fire(
            &p,
            "quest.status_changed",
            json!({ "quest": { "id": "DEV-1" }, "change": { "from": "open", "to": "done" } }),
            Value::Null,
        )
        .unwrap();
        assert_eq!(hit["lines"], json!(["보내기"]));
        assert_eq!(hit["commands"][0]["action"], "out");
        assert_eq!(hit["commands"][0]["target"], "https://example.test/hook");
        assert_eq!(hit["commands"][0]["body"]["id"], "DEV-1");

        // 조건에 안 맞으면 줄 자체가 안 불린다.
        let miss = fire(
            &p,
            "quest.status_changed",
            json!({ "quest": { "id": "DEV-1" }, "change": { "to": "open" } }),
            Value::Null,
        )
        .unwrap();
        assert_eq!(miss["lines"], json!([]));
        assert_eq!(miss["commands"], json!([]));
        let _ = std::fs::remove_dir_all(&g);
    }

    /// DEV-414: 줄은 `run_after` · `run_before` 를 따른다 — 적지 않은 줄끼리는 적힌 순서. 바뀌기 전 줄 둘이 같은
    /// 칸을 고치면 이 순서에서 뒤에 도는 줄의 값이 남는다.
    #[test]
    fn lines_run_in_the_declared_order() {
        let def = r#"
name = "p"
scope = ["cli"]
scripts = ["main.rhai"]

[[handlers]]
id = "a"
run_after = ["c"]
post = ["quest.created"]
call = "noop"

[[handlers]]
id = "b"
post = ["quest.created"]
call = "noop"

[[handlers]]
id = "c"
post = ["quest.created"]
call = "noop"

[[handlers]]
id = "제목1"
run_after = ["제목2"]
pre = ["quest.created"]
call = "title_one"

[[handlers]]
id = "제목2"
pre = ["quest.created"]
call = "title_two"
"#;
        let script = r#"
fn noop(e) { }
fn title_one(e) { #{ title: "하나" } }
fn title_two(e) { #{ title: "둘" } }
"#;
        let g = guild("order", &[(MANIFEST, def), ("main.rhai", script)]);
        let p = loaded(&g);
        let post = fire(
            &p,
            "quest.created",
            json!({ "quest": { "id": "DEV-1" } }),
            Value::Null,
        )
        .unwrap();
        assert_eq!(post["lines"], json!(["b", "c", "a"]));
        let pre = fire(
            &p,
            "pre:quest.created",
            json!({ "quest": { "id": "DEV-1" } }),
            Value::Null,
        )
        .unwrap();
        assert_eq!(pre["lines"], json!(["제목2", "제목1"]));
        assert_eq!(
            pre["changes"]["title"], "하나",
            "뒤에 도는 줄의 값이 남아야 한다"
        );
        let _ = std::fs::remove_dir_all(&g);
    }

    /// DEV-458: `tick` 은 시간마다 도는 줄을 돌리고, 그 안의 `query()` 는 시험이 정한 목록을 받는다.
    #[test]
    fn tick_runs_a_scheduled_line_with_the_given_query_result() {
        let def = r#"
name = "p"
scope = ["gui"]
scripts = ["main.rhai"]
permissions = ["notify", "query"]

[[handlers]]
id = "마감"
every = "1h"
call = "late"
"#;
        let script = r#"
fn late() { for q in query("quest", "due:overdue") { notify(q.id + " 마감 지남"); } }
"#;
        let test_src = r#"
fn test_two_late() {
    set_query("quest", "due:overdue", [#{ id: "DEV-1" }, #{ id: "DEV-2" }]);
    let r = tick("마감");
    assert_eq(r.commands.len(), 2);
    assert_eq(r.commands[0].body, "DEV-1 마감 지남");
}
fn test_none_late() {
    set_query("quest", "due:overdue", []);
    assert_eq(tick("마감").commands.len(), 0);
}
fn test_a_query_the_test_did_not_set_is_reported() {
    let r = tick("마감");
    assert_eq(r.commands.len(), 0);
    assert(r.problems[0].contains("set_query"));
}
"#;
        let g = guild(
            "tick",
            &[
                (MANIFEST, def),
                ("main.rhai", script),
                ("main.test.rhai", test_src),
            ],
        );
        let p = loaded(&g);
        assert!(tick_with(&p, "없음", &BTreeMap::new()).is_err());
        let results = run_tests(&p).unwrap();
        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|t| t.failure.is_none()), "{results:?}");
        let _ = std::fs::remove_dir_all(&g);
    }

    /// DEV-479: 시험에서 `ask()` 는 묻지 않고 `set_answer` 로 정한 답을 받는다 — 정하지 않으면 아니요.
    #[test]
    fn ask_gets_the_answer_the_test_set() {
        let def = r#"
name = "p"
scope = ["gui"]
scripts = ["main.rhai"]
permissions = ["ask"]

[[handlers]]
pre = ["quest.deleted"]
call = "guard"
"#;
        let script = r#"
fn guard(e) { if !ask(`${e.quest.id} 을 지울까요?`, #{ yes: "지우기", danger: true }) { "그만뒀습니다" } }
"#;
        let test_src = r#"
fn test_yes_lets_it_through() {
    set_answer(true);
    let r = fire("pre:quest.deleted", #{ quest: #{ id: "DEV-1" } });
    assert_eq(r.blocked, ());
}
fn test_no_by_default() {
    let r = fire("pre:quest.deleted", #{ quest: #{ id: "DEV-1" } });
    assert_eq(r.blocked, "그만뒀습니다");
}
"#;
        let g = guild(
            "ask",
            &[
                (MANIFEST, def),
                ("main.rhai", script),
                ("main.test.rhai", test_src),
            ],
        );
        let p = loaded(&g);
        let results = run_tests(&p).unwrap();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|t| t.failure.is_none()), "{results:?}");
        let _ = std::fs::remove_dir_all(&g);
    }

    /// DEV-494: 시험에서 `set_runtime` 으로 어디서 도는 셈 칠지 정한다 — 플러그인 스크립트의 `runtime()` 도
    /// 그 값이고, 시험마다 처음(빈 글)으로 돌아간다.
    #[test]
    fn set_runtime_reaches_the_plugin_script_and_resets_per_test() {
        let def = r#"
name = "p"
scope = ["cli", "gui"]
scripts = ["main.rhai"]
permissions = ["notify"]

[[handlers]]
post = ["quest.created"]
call = "h"
"#;
        let script = r#"
fn h(e) { if runtime() == "gui" { notify("앱에서") } }
"#;
        let test_src = r#"
fn test_a_gui() {
    set_runtime("gui");
    assert_eq(runtime(), "gui");
    assert_eq(fire("quest.created", #{ quest: #{ id: "DEV-1" } }).commands.len(), 1);
}
fn test_b_unset_again() {
    assert_eq(runtime(), "");
    assert_eq(fire("quest.created", #{ quest: #{ id: "DEV-1" } }).commands.len(), 0);
}
fn test_c_cli() {
    set_runtime("cli");
    assert_eq(fire("quest.created", #{ quest: #{ id: "DEV-1" } }).commands.len(), 0);
}
fn test_d_bad_name() {
    set_runtime("web");
}
"#;
        let g = guild(
            "runtime",
            &[
                (MANIFEST, def),
                ("main.rhai", script),
                ("main.test.rhai", test_src),
            ],
        );
        let p = loaded(&g);
        let results = run_tests(&p).unwrap();
        assert_eq!(results.len(), 4);
        for t in &results {
            if t.name == "test_d_bad_name" {
                assert!(
                    t.failure.as_deref().unwrap_or("").contains("set_runtime"),
                    "{t:?}"
                );
            } else {
                assert!(t.failure.is_none(), "{t:?}");
            }
        }
        let _ = std::fs::remove_dir_all(&g);
    }

    /// 바뀌기 전 줄은 막은 이유를 돌려준다.
    #[test]
    fn a_pre_line_reports_what_it_blocked() {
        let g = guild("block", &[(MANIFEST, DEF), ("main.rhai", SCRIPT)]);
        let p = loaded(&g);
        let r = fire(
            &p,
            "pre:quest.deleted",
            json!({ "quest": { "id": "DEV-9" } }),
            Value::Null,
        )
        .unwrap();
        assert_eq!(r["blocked"], "지우지 마세요");
        let ok = fire(
            &p,
            "pre:quest.deleted",
            json!({ "quest": { "id": "DEV-1" } }),
            Value::Null,
        )
        .unwrap();
        assert_eq!(ok["blocked"], Value::Null);
        let _ = std::fs::remove_dir_all(&g);
    }

    #[test]
    fn an_unknown_event_name_is_an_error_not_silence() {
        let g = guild("unknown", &[(MANIFEST, DEF), ("main.rhai", SCRIPT)]);
        let p = loaded(&g);
        let e = fire(&p, "quest.crated", json!({}), Value::Null).unwrap_err();
        assert!(e.contains("quest.crated"), "{e}");
        // 바뀌기 전 단계에 없는 이름도 그 자리에서 말해 준다.
        let e2 = fire(&p, "pre:backup.created", json!({}), Value::Null).unwrap_err();
        assert!(e2.contains("바뀌기 전"), "{e2}");
        let _ = std::fs::remove_dir_all(&g);
    }

    /// 시험 파일이 도는지 — 통과와 실패가 둘 다 제대로 잡혀야 한다.
    #[test]
    fn test_files_run_and_failures_say_why() {
        let test_src = r#"
fn test_passes() {
    let r = fire("quest.status_changed",
                 #{ quest: #{ id: "DEV-1" }, change: #{ to: "done" } });
    assert_eq(r.commands.len(), 1);
    assert(r.lines.len() == 1, "줄이 안 불렸다");
}
fn test_fails() {
    let r = fire("quest.status_changed", #{ quest: #{ id: "DEV-1" }, change: #{ to: "open" } });
    assert_eq(r.commands.len(), 1);
}
"#;
        let g = guild(
            "run",
            &[
                (MANIFEST, DEF),
                ("main.rhai", SCRIPT),
                ("main.test.rhai", test_src),
            ],
        );
        let p = loaded(&g);
        let out = run_tests(&p).unwrap();
        assert_eq!(out.len(), 2, "{out:?}");
        let passed = out.iter().find(|t| t.name == "test_passes").unwrap();
        assert!(passed.failure.is_none(), "{passed:?}");
        let failed = out.iter().find(|t| t.name == "test_fails").unwrap();
        let why = failed.failure.clone().unwrap();
        assert!(why.contains("assert_eq"), "{why}");
        // 무엇이 달랐는지 보여야 한다.
        assert!(why.contains('0') && why.contains('1'), "{why}");
        let _ = std::fs::remove_dir_all(&g);
    }

    /// `set_config` 는 **그 시험 하나**에만 먹는다 — 앞 시험이 켠 것이 남으면 따로 돌릴 때만
    /// 실패하는 시험이 된다.
    #[test]
    fn a_config_override_does_not_leak_into_the_next_test() {
        let def = r#"
name = "p"
scope = ["cli"]
scripts = ["main.rhai"]

[actions.out.post]
url = "https://example.test/hook"

[[handlers]]
post = ["quest.created"]
call = "on_created"

[[inputs]]
key = "ON"
type = "checkbox"
default = false
"#;
        let script = r#"fn on_created(e) { if config("ON") { send("out", 1) } }"#;
        // 이름 순서상 `test_a_...` 가 먼저 돈다 — 그게 켠 값이 뒤 시험에 남으면 안 된다.
        let tests = r#"
fn test_a_turns_it_on() {
    set_config("ON", true);
    assert_eq(fire("quest.created", #{ quest: #{ id: "DEV-1" } }).commands.len(), 1);
}
fn test_b_sees_the_default() {
    assert_eq(fire("quest.created", #{ quest: #{ id: "DEV-1" } }).commands.len(), 0);
}
"#;
        let g = guild(
            "leak",
            &[
                (MANIFEST, def),
                ("main.rhai", script),
                ("main.test.rhai", tests),
            ],
        );
        let p = loaded(&g);
        let out = run_tests(&p).unwrap();
        assert_eq!(out.len(), 2);
        for t in &out {
            assert!(t.failure.is_none(), "{t:?}");
        }
        let _ = std::fs::remove_dir_all(&g);
    }

    /// 시험 파일이 없으면 오류가 아니라 "없음" 이다.
    #[test]
    fn no_test_file_is_not_a_failure() {
        let g = guild("none", &[(MANIFEST, DEF), ("main.rhai", SCRIPT)]);
        let p = loaded(&g);
        assert!(run_tests(&p).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&g);
    }
}
