//! DEV-375: 적재된 플러그인을 이벤트에 연결한다.
//!
//! [`PluginRuntime`] 이 [`EventSink`](crate::events::EventSink) 을 구현하고,
//! `Store` 에 꽂히면 그때부터 `ops` 의 emit 이 여기로 들어온다.
//!
//! # 인라인 + 비동기 (admin 결정)
//!
//! mutation 직후 **그 프로세스가** 띄우되 **기다리지 않는다**. AI 호출이 몇
//! 초 걸린다고 `openguild comment add` 가 그만큼 멈추면 안 된다. 그래서
//! [`dispatch`](PluginRuntime::dispatch) 는 일감을 전용 스레드로 넘기고 바로
//! 돌아온다 — mutation 응답 시간은 전달 시간과 무관하다.
//!
//! 스레드 하나로 충분하다. 전달은 대부분 대기(HTTP 응답)이고, 순서가 보존되면
//! 플러그인 쪽에서 이벤트 순서를 다시 맞출 필요가 없다. 여기서 스레드 풀까지
//! 만들면 얻는 것 없이 실패 모드만 늘어난다.
//!
//! 대가는 CLI 에서 드러난다 — 명령이 곧 끝나므로 전송이 도중에 끊길 수 있다.
//! [`drain`](PluginRuntime::drain) 으로 짧은 유예를 두고 못 끝내면 포기한다.
//! 여기서 재시도 큐까지 만들면 범위가 터진다. 필요해지면 journal 커서 방식을
//! 얹을 수 있다(구조상 가능하다 — 이벤트가 이미 이름과 페이로드를 갖고 있다).
//!
//! # 실패는 격리한다
//!
//! 플러그인 하나가 죽어도 다른 플러그인과 길드 동작은 멀쩡해야 한다. 전달은
//! 애초에 다른 스레드라 길드 동작을 막을 수 없고, 그 스레드 안에서도 플러그인
//! 단위로 [`catch_unwind`](std::panic::catch_unwind) 로 끊는다.

use crate::events::{Event, EventSink, Phase};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::script::CommandKind;
use super::{Action, Plugin};

/// 이벤트를 실제로 밖으로 내보내는 쪽. [[DEV-377]] 이 HTTP/프로세스 구현을
/// 넣는다. 여기서 분리해 두는 이유는 **적재와 전달을 따로 검증**하기
/// 위해서다 — 이 파일의 테스트는 네트워크 없이 돈다.
pub trait Delivery: Send + Sync {
    /// 한 건을 내보낸다. 전용 스레드에서 불리므로 **여기서는 기다려도 된다** —
    /// mutation 경로는 이미 지나갔다. 대신 무한정 붙들면
    /// [`drain`](PluginRuntime::drain) 이 포기하게 되므로 시한은 둬야 한다.
    ///
    /// `action` 은 정의에 적힌 동작 하나(DEV-403 — 한 플러그인이 여러 동작을 갖는다).
    /// `body` 는 스크립트([[DEV-376]])가 `send`/`run` 에 넘긴 값이거나, 줄에 동작을 바로
    /// 적었으면 이벤트 JSON 그대로다. `event` 는 이름·phase·origin 같은 메타를 볼 때 쓴다.
    ///
    /// 실패는 **돌려준다**. 여기서 삼키면 왜 안 갔는지 알 길이 없어진다 —
    /// [`PluginRuntime`] 이 받아서 문제 목록에 남긴다.
    ///
    /// REQ-021: `values` 는 사용자가 설정 화면에서 넣은 값을 **치환용 문자열로**
    /// 편 것이다. `${...}` 를 풀 때 프로세스 환경변수보다 먼저 본다. 여기서
    /// 다시 읽지 않고 받아 쓰는 이유는, 같은 이벤트에 대해 스크립트가 본 값과
    /// 전달이 쓰는 값이 **어긋나면 안 되기** 때문이다(그 사이에 사용자가 값을
    /// 고칠 수 있다).
    fn deliver(
        &self,
        plugin: &Plugin,
        action: &Action,
        event: &Event,
        body: &serde_json::Value,
        values: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), String>;

    /// 스크립트의 `query()` — 함수가 도는 **도중에** 불린다. 기본은 "이 컴포넌트는 길드를 모른다" 다.
    /// 코어가 `Store` 를 들고 감싸 준다([`crate::Store::install_plugins`]).
    fn query(&self, _of: &str, _q: &str, _fresh: bool) -> Result<serde_json::Value, String> {
        Err(crate::tf!(
            "여기서는 길드를 읽을 수 없습니다",
            "the guild cannot be read here"
        ))
    }

    /// DEV-479: 스크립트의 `ask()` — 함수 **도중에** 불려 답을 기다린다. 기본은 물을 곳이 없다 — 아니요.
    fn ask(
        &self,
        _plugin: &str,
        _text: &str,
        _options: &super::guild::AskOptions,
        _client: Option<&str>,
    ) -> Result<bool, String> {
        Ok(false)
    }

    /// DEV-406: 스크립트가 시킨 **길드 일**(알림·백업). 함수가 끝난 뒤, 길드 잠금 밖에서 불린다.
    ///
    /// 기본은 "이 컴포넌트는 못 한다" 다 — 시험용 구현이 전부 이걸 쓴다. 코어가 `Store` 를 들고
    /// 감싸 준다([`crate::Store::install_plugins`]).
    fn guild_command(
        &self,
        _plugin: &Plugin,
        _kind: CommandKind,
        _body: &serde_json::Value,
        _event: &Event,
    ) -> Result<(), String> {
        Err(crate::tf!(
            "이 컴포넌트는 길드 명령을 실행하지 않습니다",
            "this component does not run guild commands"
        ))
    }
}

/// 아무 데도 안 보내는 구현 — 테스트와, 전달을 끄고 싶을 때.
pub struct DropDelivery;
impl Delivery for DropDelivery {
    fn deliver(
        &self,
        _plugin: &Plugin,
        _action: &Action,
        _event: &Event,
        _body: &serde_json::Value,
        _values: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// 아직 안 나간 건수. 0 이 되면 기다리던 쪽을 깨운다.
#[derive(Default)]
struct Pending {
    n: Mutex<usize>,
    idle: Condvar,
}

impl Pending {
    fn enqueued(&self) {
        if let Ok(mut n) = self.n.lock() {
            *n += 1;
        }
    }

    fn finished(&self) {
        if let Ok(mut n) = self.n.lock() {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.idle.notify_all();
            }
        }
    }

    /// 다 나갈 때까지, 늦어도 `budget` 까지 기다린다.
    fn wait_idle(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        let Ok(mut n) = self.n.lock() else {
            return true; // 잠금이 오염됐으면 기다릴 근거가 없다
        };
        while *n > 0 {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let Ok((next, t)) = self.idle.wait_timeout(n, left) else {
                return false;
            };
            n = next;
            if t.timed_out() && *n > 0 {
                return false;
            }
        }
        true
    }
}

/// 전용 스레드로 넘기는 일감. 플러그인은 인덱스로 넘긴다 — `Plugin` 을 매번
/// 복제하지 않기 위해서다.
struct Job {
    plugin: usize,
    event: Event,
    /// BUG-339: 연결 데이터(`with`)를 **변경 순간**(길드 잠금 안)에 읽어 둔 것. 줄이 도는 때는 잠금이
    /// 풀린 뒤라, 그때 파일을 읽으면 그사이 다른 변경이 고친 모습을 본다.
    with: WithSnap,
}

/// 줄 이름(`with` 에 적은 것) → 그 데이터.
type WithSnap = std::collections::BTreeMap<String, serde_json::Value>;

/// BUG-339: 이 이벤트에서 `pick` 에 걸리는 줄들이 받을 연결 데이터를 **지금** 읽는다.
/// 줄마다 따로 읽지 않는다 — 같은 이름은 한 번(DEV-405 와 같다).
fn snapshot_with(p: &Plugin, event: &Event, pick: impl Fn(&super::Handler) -> bool) -> WithSnap {
    let mut out = WithSnap::new();
    let Some(sub) = event.subject() else {
        return out; // 대상이 없는 이벤트 — 줄은 전부 `null` 을 받는다(예전과 같다).
    };
    for h in &p.def.handlers {
        if !h.wants(event.name, event.phase) || !pick(h) {
            continue;
        }
        for w in &h.with {
            out.entry(w.clone())
                .or_insert_with(|| super::related::load(&p.guild_root, &sub, w));
        }
    }
    out
}

/// 플러그인이 하나라도 있을 때만 만든다 — 안 쓰는 길드가 스레드를 갖지 않게.
struct Worker {
    tx: Sender<Job>,
    pending: Arc<Pending>,
}

/// REQ-021: 이 이벤트가 볼 설정값을 **한 번만** 읽는다. 스크립트와 치환이 같은 값을 봐야 한다 —
/// 두 번 읽으면 그 사이에 사용자가 고친 값이 반쪽만 반영된다.
pub(super) type Values = (
    std::collections::BTreeMap<String, serde_json::Value>,
    std::collections::BTreeMap<String, String>,
);

pub(super) fn values_for(p: &Plugin) -> Values {
    let resolved = super::values::resolve(&p.guild_root, &p.def);
    let cfg = resolved
        .iter()
        .filter_map(|(k, r)| r.value.clone().map(|v| (k.clone(), v)))
        .collect();
    let subst = resolved
        .iter()
        .filter_map(|(k, r)| r.as_str().map(|s| (k.clone(), s)))
        .collect();
    (cfg, subst)
}

/// DEV-407: 바뀌기 전 단계에서 한 플러그인의 답 — 막을 이유와 바꿀 칸.
fn ask_handlers(
    p: &Plugin,
    event: &Event,
    cfg: &std::collections::BTreeMap<String, serde_json::Value>,
    subst: &std::collections::BTreeMap<String, String>,
    delivery: &dyn Delivery,
    log: &Problems,
    out: &mut crate::events::PreOutcome,
) {
    run_lines(p, event, cfg, subst, delivery, log, Some(out), None, |h| {
        h.phase() == Phase::Pre
    });
}

/// DEV-403: 한 플러그인의 줄을 **순서대로**(DEV-414: `run_after` · `run_before`, 없으면 적힌 순서) 본다. 걸린 줄마다 함수를 부르고 그 함수가 적은
/// 일을 차례로 실행하거나, 줄에 적힌 동작을 실행한다. 한 줄의 실패는 기록하고 다음 줄로 간다.
fn run_handlers(
    p: &Plugin,
    event: &Event,
    cfg: &std::collections::BTreeMap<String, serde_json::Value>,
    subst: &std::collections::BTreeMap<String, String>,
    delivery: &dyn Delivery,
    log: &Problems,
    with: &WithSnap,
) {
    // 전용 스레드에서 도는 몫 — 기다리는 줄(`wait`)은 잠금이 풀린 뒤 따로 돈다(BUG-339).
    // 연결 데이터는 변경 순간에 읽어 둔 것을 쓴다 — `plugin test` 가 값을 넘기는 자리와 같은 길.
    let mut given = Probe {
        lines: Vec::new(),
        given: Some(with),
    };
    run_lines(
        p,
        event,
        cfg,
        subst,
        delivery,
        log,
        None,
        Some(&mut given),
        |h| h.phase() == Phase::Post && !h.wait,
    );
}

/// DEV-412: `plugin test` 가 끼어드는 자리. 실행 규칙(줄 고르기·조건·순서)을 시험용으로 다시
/// 쓰면 **시험과 실제가 갈라진다** — 그래서 같은 함수를 쓰고, 여기서만 두 가지를 바꾼다.
#[derive(Default)]
pub(super) struct Probe<'a> {
    /// 걸린 줄의 이름 — 시험이 "이 줄이 불렸나" 를 본다.
    pub lines: Vec<String>,
    /// 연결 데이터(`with`)를 파일에서 읽는 대신 이걸 쓴다. 시험은 길드 없이 돈다.
    pub given: Option<&'a std::collections::BTreeMap<String, serde_json::Value>>,
}

/// 줄을 고르는 조건만 다르고 나머지는 같다 — 바뀌기 전(답을 모은다), 기다리는 줄, 나머지.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_lines(
    p: &Plugin,
    event: &Event,
    cfg: &std::collections::BTreeMap<String, serde_json::Value>,
    subst: &std::collections::BTreeMap<String, String>,
    delivery: &dyn Delivery,
    log: &Problems,
    mut answer: Option<&mut crate::events::PreOutcome>,
    mut probe: Option<&mut Probe<'_>>,
    pick: impl Fn(&super::Handler) -> bool,
) {
    let name = &p.def.name;
    // DEV-405: 연결 데이터는 이 이벤트에 대해 한 번만 읽는다 — 여러 줄이 같은 것을 받아도.
    let subject = event.subject();
    let mut related_cache: std::collections::HashMap<String, serde_json::Value> =
        Default::default();
    // 이벤트 JSON 은 조건이 있는 줄이 하나라도 있을 때만 만든다.
    let mut event_json: Option<serde_json::Value> = None;
    // DEV-414: `run_after` · `run_before` 를 따른 순서(적지 않은 줄끼리는 적힌 순서). 적재가 검증했으므로
    // 실패하지 않는다 — 시험이 정의를 손으로 바꾼 경우만 적힌 순서로 돈다.
    let order =
        super::order::run_order(&p.def).unwrap_or_else(|_| (0..p.def.handlers.len()).collect());
    for i in order {
        let h = &p.def.handlers[i];
        if !h.wants(event.name, event.phase) || !pick(h) {
            continue;
        }
        // 이미 막혔으면(DEV-465: 대신 처리했어도) 뒤 줄은 묻지 않는다 — 첫 거절에서 멈춘다.
        if answer.as_ref().is_some_and(|a| a.stops()) {
            return;
        }
        // DEV-469: 댓글 명령 줄은 본문이 그 명령일 때만.
        if let Some(c) = &h.command {
            let json = event_json.get_or_insert_with(|| event.to_json());
            if !super::order::command_matches(c, json, cfg) {
                continue;
            }
        }
        let who = h.label(i);
        // REQ-025: 조건이 먼저다 — 통과해야 함수가 불리고 동작이 돈다.
        let needs: Vec<String> = h
            .with
            .iter()
            .cloned()
            .chain(h.when.keys().filter_map(|k| {
                let head = k.split('.').next().unwrap_or(k).to_string();
                h.with.contains(&head).then_some(head)
            }))
            .collect();
        let mut extra_map: std::collections::BTreeMap<String, serde_json::Value> =
            Default::default();
        for w in needs {
            let v = match probe.as_ref().and_then(|t| t.given) {
                // DEV-412: 시험이 직접 넘긴 값 — 없는 이름은 `null`(실제와 같다).
                Some(g) => g.get(&w).cloned().unwrap_or(serde_json::Value::Null),
                None => match &subject {
                    None => serde_json::Value::Null,
                    Some(sub) => related_cache
                        .entry(w.clone())
                        .or_insert_with(|| super::related::load(&p.guild_root, sub, &w))
                        .clone(),
                },
            };
            extra_map.insert(w, v);
        }
        if !h.when.is_empty() {
            let json = event_json.get_or_insert_with(|| event.to_json());
            if !super::when::matches(&h.when, json, &extra_map) {
                continue;
            }
        }
        if let Some(t) = probe.as_deref_mut() {
            t.lines.push(who.clone());
        }
        if let Some(func) = &h.call {
            let Some(sc) = p.compiled.as_deref() else {
                note(
                    log,
                    crate::tf!(
                        "플러그인 '{name}' {who} — 스크립트가 적재되지 않았습니다",
                        "plugin '{name}' {who} — the script is not loaded"
                    ),
                );
                continue;
            };
            let extra: Vec<serde_json::Value> = h
                .with
                .iter()
                .map(|w| extra_map.get(w).cloned().unwrap_or(serde_json::Value::Null))
                .collect();
            let started = std::time::Instant::now();
            let called = if h.every.is_some() {
                sc.call_timed(func, cfg)
            } else {
                sc.call_handler_with(func, event, &extra, cfg)
            };
            // DEV-479: `ask()` 로 사람의 답을 기다린 시간 — 줄의 시한에 세지 않는다(늦게 답했다고 막히면 안 된다).
            let waited = sc.time_asking();
            let (value, cmds) = match called {
                Ok(v) => v,
                Err(e) => {
                    note(
                        log,
                        crate::tf!(
                            "플러그인 '{name}' {who} 스크립트 — {e}",
                            "plugin '{name}' {who} script — {e}"
                        ),
                    );
                    // DEV-407: 던졌을 때 막을지는 정의가 정한다(기본은 그냥 진행).
                    if let Some(a) = answer.as_deref_mut()
                        && h.blocks_on(false)
                    {
                        a.blocked = Some(crate::tf!(
                            "{name}: {who} 가 실패했습니다 — {e}",
                            "{name}: {who} failed — {e}"
                        ));
                    }
                    continue;
                }
            };
            // DEV-407: 바뀌기 전 단계의 답 — 글자면 막을 이유, 표면 바꿀 칸.
            if let Some(a) = answer.as_deref_mut() {
                match &value {
                    serde_json::Value::String(reason) if !reason.trim().is_empty() => {
                        a.blocked = Some(reason.clone());
                    }
                    serde_json::Value::Bool(false) => {
                        a.blocked = Some(crate::tf!(
                            "{name}: {who} 가 막았습니다",
                            "{name}: {who} blocked it"
                        ));
                    }
                    // DEV-465: `#{instead: "..."}` — 바꾸지 않고 대신 처리했다. 다른 칸은 보지 않는다.
                    serde_json::Value::Object(m)
                        if m.get("instead")
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| !s.trim().is_empty()) =>
                    {
                        a.instead = m
                            .get("instead")
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                    }
                    serde_json::Value::Object(m) => {
                        for (k, v) in m {
                            a.changes.insert(k.clone(), v.clone());
                        }
                    }
                    _ => {}
                }
            }
            for c in cmds {
                let verb = c.kind.verb();
                // DEV-406: 길드에 시키는 일은 정의가 밝힌 권한 안에서만.
                if c.kind.needs_permission() {
                    if !p.def.permissions.iter().any(|x| x == verb) {
                        note(
                            log,
                            crate::tf!(
                                "플러그인 '{name}' {who} — `{verb}()` 는 권한에 없습니다. \
                                 정의에 `permissions = [\"{verb}\"]` 를 적으면 다시 묻고 돕니다",
                                "plugin '{name}' {who} — `{verb}()` is not in its permissions. \
                                 Add `permissions = [\"{verb}\"]` to the definition; it will ask again and then run"
                            ),
                        );
                        continue;
                    }
                    if let Err(e) = delivery.guild_command(p, c.kind, &c.body, event) {
                        note(
                            log,
                            crate::tf!(
                                "플러그인 '{name}' {who} — {verb}(): {e}",
                                "plugin '{name}' {who} — {verb}(): {e}"
                            ),
                        );
                    }
                    continue;
                }
                let action = match p.def.actions.get(&c.action) {
                    None => {
                        note(
                            log,
                            crate::tf!(
                                "플러그인 '{name}' {who} — {verb}(\"{}\"): [actions] 에 그 이름이 없습니다",
                                "plugin '{name}' {who} — {verb}(\"{}\"): no such name in [actions]",
                                c.action
                            ),
                        );
                        continue;
                    }
                    Some(a) => a,
                };
                let fits = matches!(
                    (c.kind, action),
                    (CommandKind::Send, Action::Post { .. })
                        | (CommandKind::Run, Action::Run { .. })
                );
                if !fits {
                    note(
                        log,
                        crate::tf!(
                            "플러그인 '{name}' {who} — {verb}(\"{}\"): 그 동작은 {} 입니다 \
                             (send 는 post 동작, run 은 run 동작에 씁니다)",
                            "plugin '{name}' {who} — {verb}(\"{}\"): that action is a {} action \
                             (send is for post actions, run is for run actions)",
                            c.action,
                            action.kind()
                        ),
                    );
                    continue;
                }
                if let Err(e) = delivery.deliver(p, action, event, &c.body, subst) {
                    note(
                        log,
                        crate::tf!(
                            "플러그인 '{name}' {who} — {e}",
                            "plugin '{name}' {who} — {e}"
                        ),
                    );
                }
            }
            // DEV-407: 시간이 넘었으면 정의가 정한 대로. 스크립트에는 자체 상한이 있고 동작에도
            // 시한이 있으므로, 여기서는 **다 끝난 뒤** 넘었는지 본다.
            let spent = started.elapsed().saturating_sub(waited);
            if spent > h.timeout() {
                note(
                    log,
                    crate::tf!(
                        "플러그인 '{name}' {who} — {}ms 걸렸습니다(시한 {}ms)",
                        "plugin '{name}' {who} — took {}ms (limit {}ms)",
                        spent.as_millis(),
                        h.timeout().as_millis()
                    ),
                );
                if let Some(a) = answer.as_deref_mut()
                    && h.blocks_on(true)
                {
                    a.blocked = Some(crate::tf!(
                        "{name}: {who} 가 시한을 넘겼습니다",
                        "{name}: {who} ran past its time limit"
                    ));
                }
            }
        } else if let Some(r) = &h.action {
            let Some(action) = p.def.action_of(r) else {
                continue; // 검증이 막는다 — 여기 올 일은 없다.
            };
            // DEV-391: 스크립트 없이 바로 보내는 줄도 `with` 로 읽은 것을 **받는 쪽에** 넘긴다 — 본문의
            // `with` 칸에 이름별로. 예전엔 조건(`when`)에만 쓰고 버려서, 웹훅은 "notify 퀘스트의 댓글" 만
            // 받기는 해도 그 퀘스트의 제목조차 몰랐다(스크립트에는 I/O 가 없어 받는 쪽이 되물을 수도 없다).
            // 이름을 `subject` 처럼 맨 위에 두지 않는 것은 이벤트의 `subject`({kind, id})와 부딪혀서다.
            let body = if h.with.is_empty() {
                event.to_json()
            } else {
                let mut b = event.to_json();
                if let Some(o) = b.as_object_mut() {
                    let given: serde_json::Map<String, serde_json::Value> = h
                        .with
                        .iter()
                        .map(|w| {
                            (
                                w.clone(),
                                extra_map.get(w).cloned().unwrap_or(serde_json::Value::Null),
                            )
                        })
                        .collect();
                    o.insert("with".into(), serde_json::Value::Object(given));
                }
                b
            };
            if let Err(e) = delivery.deliver(p, action, event, &body, subst) {
                note(
                    log,
                    crate::tf!(
                        "플러그인 '{name}' {who} — {e}",
                        "plugin '{name}' {who} — {e}"
                    ),
                );
            }
        }
    }
}

/// 적재된 플러그인 + 전달 방법.
pub struct PluginRuntime {
    plugins: Arc<Vec<Plugin>>,
    /// DEV-407: 바뀌기 전 단계와 기다리는 줄은 **부른 자리에서** 돈다 — 전용 스레드가 아니라.
    delivery: Option<Arc<dyn Delivery>>,
    /// 전달 중 발생한 문제 — 조용히 삼키지 않는다. 어디에 보여줄지는
    /// 컴포넌트가 정한다(GUI 토스트는 CLI 에 없다).
    problems: Arc<Problems>,
    worker: Option<Worker>,
    /// BUG-339: 끝날 때까지 기다리라고 적은 줄 — 변경 안에서 모아 두고 길드 잠금이 풀린 뒤 돌린다.
    ///
    /// DEV-432: **모은 작업(tokio task)별로** 둔다. 문서 잠금이면 여러 변경이 동시에 잠금을 쥔다 —
    /// 한 줄에 모으면 먼저 끝난 변경이 아직 잠금을 쥔 남의 줄까지 돌려서, 그 줄이 남의 문서를 고치려다
    /// 기다리게 된다(BUG-339 가 없앤 것이 돌아온다). 작업 밖(CLI 의 `block_on`)은 `None` 한 칸이다.
    waiting: Mutex<Vec<(Option<tokio::task::Id>, Job)>>,
    /// DEV-458: 시간마다 도는 줄의 스레드 — 이 실행기가 버려지면(다시 불러오기 · 길드 바꾸기) 함께 멈춘다.
    ticker: Option<super::schedule::Ticker>,
}

/// DEV-381: 문제 목록의 상한. 서버는 몇 달씩 도는 프로세스라 상한이 없으면
/// 끝없이 자란다. 오래된 것부터 버린다 — 최근 것이 고치는 데 쓸모 있다.
const MAX_PROBLEMS: usize = 200;

/// 전달 중 생긴 문제 목록. DEV-478: 듣는 쪽이 있으면 생기는 즉시 넘긴다 — 앱이 알림함에 올린다.
/// 문제가 생길 때마다 부를 것.
pub type ProblemListener = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
pub struct Problems {
    list: Mutex<Vec<String>>,
    listener: std::sync::OnceLock<ProblemListener>,
}

impl Problems {
    pub(super) fn note(&self, msg: String) {
        if let Some(f) = self.listener.get() {
            f(&msg);
        }
        if let Ok(mut p) = self.list.lock() {
            if p.len() >= MAX_PROBLEMS {
                p.remove(0);
            }
            p.push(msg);
        }
    }

    pub(super) fn lock(&self) -> std::sync::LockResult<std::sync::MutexGuard<'_, Vec<String>>> {
        self.list.lock()
    }
}

fn note(problems: &Problems, msg: String) {
    problems.note(msg);
}

/// 스크립트의 `query()` 를 전달 구현으로 잇는다.
struct ViaDelivery(Arc<dyn Delivery>);

impl super::script::QuerySource for ViaDelivery {
    fn query(&self, of: &str, q: &str, fresh: bool) -> Result<serde_json::Value, String> {
        self.0.query(of, q, fresh)
    }
}

/// DEV-479: 스크립트의 `ask()` 를 전달 구현으로 잇는다 — 누가 묻는지(플러그인 이름)를 붙여서.
struct AskVia {
    delivery: Arc<dyn Delivery>,
    plugin: String,
}

impl super::script::Asker for AskVia {
    fn ask(
        &self,
        text: &str,
        options: &super::guild::AskOptions,
        client: Option<&str>,
    ) -> Result<bool, String> {
        self.delivery.ask(&self.plugin, text, options, client)
    }
}

impl PluginRuntime {
    pub fn new(plugins: Vec<Plugin>, delivery: Arc<dyn Delivery>) -> Self {
        // `query()` · `ask()` 는 권한을 적은 플러그인에게만 열린다.
        for p in &plugins {
            let Some(sc) = p.compiled.as_deref() else {
                continue;
            };
            if p.def.permissions.iter().any(|x| x == "query") {
                sc.set_query_source(Arc::new(ViaDelivery(delivery.clone())));
            }
            if p.def.permissions.iter().any(|x| x == "ask") {
                sc.set_asker(Arc::new(AskVia {
                    delivery: delivery.clone(),
                    plugin: p.def.name.clone(),
                }));
            }
        }
        let plugins = Arc::new(plugins);
        let problems = Arc::new(Problems::default());
        let worker = if plugins.is_empty() {
            None
        } else {
            Some(Self::spawn(&plugins, delivery.clone(), &problems))
        };
        Self {
            plugins,
            delivery: Some(delivery),
            problems,
            worker,
            waiting: Mutex::new(Vec::new()),
            ticker: None,
        }
    }

    /// DEV-458: 시간마다 도는 줄을 돌리기 시작한다 — 앱 · 서버만 부른다(CLI 는 명령이 끝나면 꺼진다). 그런 줄이
    /// 없으면 아무것도 안 띄운다.
    pub fn start_schedule(&mut self, store: crate::Store) {
        if let Some(d) = self.delivery.clone() {
            self.ticker =
                super::schedule::start(store, self.plugins.clone(), d, self.problems.clone());
        }
    }

    fn spawn(
        plugins: &Arc<Vec<Plugin>>,
        delivery: Arc<dyn Delivery>,
        problems: &Arc<Problems>,
    ) -> Worker {
        let (tx, rx) = channel::<Job>();
        let pending = Arc::new(Pending::default());
        let (ps, log, done) = (plugins.clone(), problems.clone(), pending.clone());
        let spawned = std::thread::Builder::new()
            .name("openguild-plugins".into())
            .spawn(move || {
                // 송신부가 떨어지면 recv 가 끝나고 스레드도 끝난다.
                while let Ok(job) = rx.recv() {
                    let p = &ps[job.plugin];
                    // 하나가 패닉해도 다음 일감은 계속 간다. 플러그인 정의는
                    // 사용자 입력이고 전달 구현은 외부와 말한다 — 둘 다 믿을 수
                    // 없다. 스크립트도 사용자 코드라 같은 울타리 안에 둔다.
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let (cfg, subst) = values_for(p);
                        run_handlers(
                            p,
                            &job.event,
                            &cfg,
                            &subst,
                            delivery.as_ref(),
                            &log,
                            &job.with,
                        );
                    }));
                    if r.is_err() {
                        note(
                            &log,
                            crate::tf!(
                                "플러그인 '{}' 전달 중 패닉 — 이 이벤트는 건너뜁니다",
                                "plugin '{}' panicked while delivering — this event is skipped",
                                p.def.name
                            ),
                        );
                    }
                    done.finished();
                }
            });
        if let Err(e) = &spawned {
            note(
                problems,
                crate::tf!(
                    "플러그인 전달 스레드를 못 띄웠습니다: {e}",
                    "could not start the plugin delivery thread: {e}"
                ),
            );
        }
        Worker { tx, pending }
    }

    pub fn plugin_count(&self) -> usize {
        self.plugins.len()
    }

    pub fn problems(&self) -> Vec<String> {
        self.problems.lock().map(|p| p.clone()).unwrap_or_default()
    }

    /// DEV-478: 문제가 생길 때마다 부를 것 — 한 번만 정한다.
    pub fn on_problem(&self, f: ProblemListener) {
        let _ = self.problems.listener.set(f);
    }

    /// 아직 안 나간 것들을 기다린다. 시간 안에 다 나갔으면 `true`.
    pub fn drain(&self, budget: Duration) -> bool {
        self.worker
            .as_ref()
            .is_none_or(|w| w.pending.wait_idle(budget))
    }
}

impl EventSink for PluginRuntime {
    fn wants(&self, name: &str, phase: Phase) -> bool {
        self.plugins.iter().any(|p| p.wants(name, phase))
    }

    /// DEV-407: 바뀌기 전 단계 — **여기서 기다린다.** 첫 거절에서 멈춘다.
    fn ask(&self, event: Event) -> crate::events::PreOutcome {
        let mut out = crate::events::PreOutcome::default();
        let Some(delivery) = self.delivery.as_ref() else {
            return out;
        };
        for p in self.plugins.iter() {
            if !p.wants(event.name, event.phase) || event.origin.has(&p.def.name) {
                continue;
            }
            let (cfg, subst) = values_for(p);
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut mine = crate::events::PreOutcome::default();
                ask_handlers(
                    p,
                    &event,
                    &cfg,
                    &subst,
                    delivery.as_ref(),
                    &self.problems,
                    &mut mine,
                );
                mine
            }));
            match r {
                Ok(mine) => {
                    out.changes.extend(mine.changes);
                    if let Some(reason) = mine.blocked {
                        out.blocked = Some(reason);
                        return out; // 하나라도 막으면 거기서 끝난다.
                    }
                    // DEV-465: 대신 처리한 것도 거기서 끝난다 — 뒤 플러그인이 또 처리하지 않게.
                    if mine.instead.is_some() {
                        out.instead = mine.instead;
                        return out;
                    }
                }
                Err(_) => note(
                    &self.problems,
                    crate::tf!(
                        "플러그인 '{}' 가 바뀌기 전 단계에서 패닉했습니다",
                        "plugin '{}' panicked in the before-change stage",
                        p.def.name
                    ),
                ),
            }
        }
        out
    }

    fn dispatch(&self, event: Event) {
        // DEV-407: 바뀌기 전 단계는 `ask` 가 답까지 받아 처리한다 — 여기서는 아무것도 안 한다.
        if event.phase == Phase::Pre {
            return;
        }
        // BUG-339: 기다리라고 적은 줄은 **여기서 돌리지 않는다.** 여기는 변경이 길드 잠금을 쥔 자리라,
        // 그 줄이 `openguild` 로 같은 길드를 고치려 하면 자기 자신을 기다리다 시한에 잘렸다(실측 8초).
        // 모아 두면 잠금이 풀린 뒤 `after_unlock` 이 돌린다 — 명령은 여전히 그게 끝나야 끝난다.
        if self.delivery.is_some() {
            for (i, p) in self.plugins.iter().enumerate() {
                if !p.wants(event.name, event.phase) || event.origin.has(&p.def.name) {
                    continue;
                }
                let waits = |h: &super::Handler| h.wait && h.wants(event.name, event.phase);
                if !p.def.handlers.iter().any(waits) {
                    continue;
                }
                let with = snapshot_with(p, &event, |h| h.wait);
                if let Ok(mut q) = self.waiting.lock() {
                    q.push((
                        tokio::task::try_id(),
                        Job {
                            plugin: i,
                            event: event.clone(),
                            with,
                        },
                    ));
                }
            }
        }
        let Some(w) = self.worker.as_ref() else {
            return;
        };
        for (i, p) in self.plugins.iter().enumerate() {
            if !p.wants(event.name, event.phase) {
                continue;
            }
            // 기다리는 줄만 있는 플러그인은 이미 끝났다.
            if !p
                .def
                .handlers
                .iter()
                .any(|h| !h.wait && h.wants(event.name, event.phase))
            {
                continue;
            }
            // DEV-401: 이 플러그인이 일으킨(또는 거쳐 온) 변경이면 다시 보내지 않는다 — 무한 반복 막기.
            if event.origin.has(&p.def.name) {
                continue;
            }
            // BUG-339: 연결 데이터는 **지금**(잠금 안에서) 읽어 싣는다.
            let with = snapshot_with(p, &event, |h| !h.wait);
            w.pending.enqueued();
            if w.tx
                .send(Job {
                    plugin: i,
                    event: event.clone(),
                    with,
                })
                .is_err()
            {
                w.pending.finished();
                note(
                    &self.problems,
                    crate::tf!(
                        "플러그인 '{}' — 전달 스레드가 없어 이 이벤트를 버립니다",
                        "plugin '{}' — no delivery thread, this event is dropped",
                        p.def.name
                    ),
                );
            }
        }
    }

    /// BUG-339: 길드 잠금이 풀린 뒤 — 모아 둔 "기다리는" 줄을 돌린다. 부른 쪽(명령)은 여기가 끝나야
    /// 끝난다. 이 줄이 길드를 고쳐도 잠금이 풀려 있으므로 막히지 않는다.
    fn after_unlock(&self) {
        // DEV-432: 이 작업이 모은 것만 — 남의 것은 그 변경이 잠금을 풀 때 돈다.
        let me = tokio::task::try_id();
        let jobs: Vec<Job> = match self.waiting.lock() {
            Ok(mut q) => {
                let (mine, rest) = std::mem::take(&mut *q)
                    .into_iter()
                    .partition(|(t, _)| *t == me);
                *q = rest;
                mine.into_iter().map(|(_, j)| j).collect()
            }
            Err(_) => return,
        };
        let Some(delivery) = self.delivery.as_ref() else {
            return;
        };
        for job in jobs {
            let p = &self.plugins[job.plugin];
            let (cfg, subst) = values_for(p);
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut given = Probe {
                    lines: Vec::new(),
                    given: Some(&job.with),
                };
                run_lines(
                    p,
                    &job.event,
                    &cfg,
                    &subst,
                    delivery.as_ref(),
                    &self.problems,
                    None,
                    Some(&mut given),
                    |h| h.phase() == Phase::Post && h.wait,
                );
            }));
            if r.is_err() {
                note(
                    &self.problems,
                    crate::tf!(
                        "플러그인 '{}' 기다리는 줄에서 패닉 — 이 이벤트는 건너뜁니다",
                        "plugin '{}' panicked in a waiting line — this event is skipped",
                        p.def.name
                    ),
                );
            }
        }
    }

    fn drain(&self, budget: Duration) -> bool {
        PluginRuntime::drain(self, budget)
    }

    fn problems(&self) -> Vec<String> {
        PluginRuntime::problems(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::names as ev;
    use crate::plugins::{Action, ActionRef, Handler, PluginDef, Scope};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn out() -> Action {
        Action::Post {
            url: "https://example.test".into(),
            headers: Default::default(),
            body_env: Default::default(),
            timeout_ms: None,
        }
    }

    /// `on` 은 옛 표기(`pre:` 접두어)로 받아 줄 하나로 옮긴다 — 시험을 짧게 쓰려고.
    fn handler(on: &[&str], call: Option<&str>) -> Handler {
        let pre: Vec<String> = on
            .iter()
            .filter_map(|s| s.strip_prefix("pre:").map(str::to_string))
            .collect();
        let post: Vec<String> = on
            .iter()
            .filter(|s| !s.starts_with("pre:"))
            .map(|s| s.to_string())
            .collect();
        Handler {
            id: None,
            wait: false,
            timeout_ms: None,
            on_timeout: None,
            on_error: None,
            when: Default::default(),
            with: Vec::new(),
            pre,
            post,
            call: call.map(str::to_string),
            action: match call {
                Some(_) => None,
                None => Some(ActionRef::Inline(out())),
            },
            ..Default::default()
        }
    }

    fn plugin(name: &str, on: &[&str]) -> Plugin {
        Plugin {
            def: PluginDef {
                description: None,
                name: name.into(),
                scope: vec![Scope::Cli],
                permissions: Vec::new(),
                run_after: Vec::new(),
                run_before: Vec::new(),
                scripts: Vec::new(),
                actions: Default::default(),
                handlers: vec![handler(on, None)],
                inputs: Vec::new(),
                groups: Vec::new(),
            },
            dir: std::path::PathBuf::from("/tmp/none"),
            guild_root: std::env::temp_dir(),
            compiled: None,
            script_src: None,
            imports: Vec::new(),
            folder: Default::default(),
            source: None,
            runtime: None,
        }
    }

    /// 스크립트 플러그인 — 줄 하나가 `h` 를 부르고, 스크립트는 `send("out", …)` 로 보낸다.
    fn scripted(name: &str, on: &[&str], src: &str) -> Plugin {
        let mut p = plugin(name, on);
        p.def.scripts = vec!["main.rhai".into()];
        p.def.actions.insert("out".into(), out());
        p.def.handlers = vec![handler(on, Some("h"))];
        p.compiled = Some(Arc::new(
            crate::plugins::script::Script::compile_source(src).unwrap(),
        ));
        p
    }

    fn event(name: &'static str, phase: Phase) -> Event {
        Event {
            name,
            phase,
            ts: "2026-09-07T00:00:00+09:00".into(),
            guild: "g".into(),
            ok: Some(true),
            error: None,
            data: Default::default(),
            origin: Default::default(),
            version: None,
        }
    }

    #[derive(Default)]
    struct Counter(AtomicUsize);
    impl Delivery for Counter {
        fn deliver(
            &self,
            _p: &Plugin,
            _a: &Action,
            _e: &Event,
            _b: &serde_json::Value,
            _v: &std::collections::BTreeMap<String, String>,
        ) -> Result<(), String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct Exploding;
    impl Delivery for Exploding {
        fn deliver(
            &self,
            _p: &Plugin,
            _a: &Action,
            _e: &Event,
            _b: &serde_json::Value,
            _v: &std::collections::BTreeMap<String, String>,
        ) -> Result<(), String> {
            panic!("전달 실패");
        }
    }

    #[test]
    fn only_subscribed_plugins_are_called() {
        let c = Arc::new(Counter::default());
        let rt = PluginRuntime::new(
            vec![
                plugin("a", &["quest.created"]),
                plugin("b", &["comment.added"]),
            ],
            c.clone(),
        );
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)), "유예 안에 못 나갔다");
        assert_eq!(
            c.0.load(Ordering::SeqCst),
            1,
            "구독하지 않은 플러그인까지 불렸다"
        );
    }

    /// DEV-401: 이미 거쳐 온 플러그인에는 보내지 않는다 — 나머지는 받는다.
    #[test]
    fn a_plugin_never_hears_a_change_it_already_caused() {
        #[derive(Default)]
        struct Who(Mutex<Vec<String>>);
        impl Delivery for Who {
            fn deliver(
                &self,
                p: &Plugin,
                _a: &Action,
                _e: &Event,
                _b: &serde_json::Value,
                _v: &std::collections::BTreeMap<String, String>,
            ) -> Result<(), String> {
                self.0.lock().unwrap().push(p.def.name.clone());
                Ok(())
            }
        }
        let got = Arc::new(Who::default());
        let rt = PluginRuntime::new(
            vec![
                plugin("a", &["quest.created"]),
                plugin("b", &["quest.created"]),
                plugin("c", &["quest.created"]),
            ],
            got.clone(),
        );
        let mut e = event(ev::QUEST_CREATED, Phase::Post);
        // a 가 일으키고 b 를 거쳐 온 변경 — c 만 받는다.
        e.origin = crate::events::origin::Origin::from_chain(["a", "b"]);
        rt.dispatch(e);
        // 사람이 일으킨 변경 — 모두 받는다.
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        let mut names = got.0.lock().unwrap().clone();
        names.sort();
        assert_eq!(names, vec!["a", "b", "c", "c"]);
    }

    #[test]
    fn wants_is_false_when_nobody_subscribes() {
        let rt = PluginRuntime::new(
            vec![plugin("a", &["comment.added"])],
            Arc::new(DropDelivery),
        );
        assert!(!rt.wants(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.wants(ev::COMMENT_ADDED, Phase::Post));
    }

    /// `pre:` 없이 등록하면 pre 이벤트를 받지 않는다.
    #[test]
    fn phase_is_part_of_the_subscription() {
        let rt = PluginRuntime::new(
            vec![plugin("a", &["comment.added"])],
            Arc::new(DropDelivery),
        );
        assert!(!rt.wants(ev::COMMENT_ADDED, Phase::Pre));
        let rt2 = PluginRuntime::new(
            vec![plugin("a", &["pre:comment.added"])],
            Arc::new(DropDelivery),
        );
        assert!(rt2.wants(ev::COMMENT_ADDED, Phase::Pre));
        assert!(!rt2.wants(ev::COMMENT_ADDED, Phase::Post));
    }

    /// **하나가 죽어도 나머지는 돈다.** 플러그인 정의는 사용자 입력이다.
    #[test]
    fn a_panicking_plugin_does_not_stop_the_others() {
        struct Mixed(Arc<AtomicUsize>);
        impl Delivery for Mixed {
            fn deliver(
                &self,
                p: &Plugin,
                _a: &Action,
                _e: &Event,
                _b: &serde_json::Value,
                _v: &std::collections::BTreeMap<String, String>,
            ) -> Result<(), String> {
                if p.def.name == "bad" {
                    panic!("펑");
                }
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }
        let n = Arc::new(AtomicUsize::new(0));
        let rt = PluginRuntime::new(
            vec![plugin("bad", &["quest.*"]), plugin("good", &["quest.*"])],
            Arc::new(Mixed(n.clone())),
        );
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        assert_eq!(
            n.load(Ordering::SeqCst),
            1,
            "앞 플러그인이 죽자 뒤가 안 돌았다"
        );
        assert_eq!(rt.problems().len(), 1, "문제를 조용히 삼켰다");
    }

    #[test]
    fn panic_is_recorded_not_swallowed() {
        let rt = PluginRuntime::new(vec![plugin("a", &["*"])], Arc::new(Exploding));
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        assert!(rt.problems()[0].contains("a"));
    }

    /// **mutation 이 플러그인을 기다리지 않는다.** 이게 무너지면 AI 호출
    /// 하나가 `openguild comment add` 를 몇 초씩 세운다.
    #[test]
    fn dispatch_does_not_wait_for_delivery() {
        struct Slow(Arc<AtomicUsize>);
        impl Delivery for Slow {
            fn deliver(
                &self,
                _p: &Plugin,
                _a: &Action,
                _e: &Event,
                _b: &serde_json::Value,
                _v: &std::collections::BTreeMap<String, String>,
            ) -> Result<(), String> {
                std::thread::sleep(Duration::from_millis(400));
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }
        let n = Arc::new(AtomicUsize::new(0));
        let rt = PluginRuntime::new(vec![plugin("slow", &["*"])], Arc::new(Slow(n.clone())));

        let t = Instant::now();
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        let handed_off = t.elapsed();
        assert!(
            handed_off < Duration::from_millis(100),
            "dispatch 가 전달을 기다렸다 ({handed_off:?})"
        );
        assert_eq!(n.load(Ordering::SeqCst), 0, "동기로 이미 끝나 있다");

        // 그래도 버려지지는 않는다 — 유예를 주면 나간다.
        assert!(rt.drain(Duration::from_secs(5)));
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    // ── 판단·가공 ([[DEV-376]]) ─────────────────────────

    /// 받은 본문을 그대로 적어 두는 전달 구현.
    #[derive(Default)]
    struct Body(Mutex<Vec<serde_json::Value>>);
    impl Delivery for Body {
        fn deliver(
            &self,
            _p: &Plugin,
            _a: &Action,
            _e: &Event,
            b: &serde_json::Value,
            _v: &std::collections::BTreeMap<String, String>,
        ) -> Result<(), String> {
            self.0.lock().unwrap().push(b.clone());
            Ok(())
        }
    }

    /// **함수가 아무것도 적지 않으면 아무것도 안 나간다** — 줄에 걸렸어도 판단에서 걸러진다.
    #[test]
    fn a_script_can_veto_a_subscribed_event() {
        let b = Arc::new(Body::default());
        let rt = PluginRuntime::new(
            vec![scripted(
                "veto",
                &["*"],
                "fn h(e) { if false { send(\"out\", e) } }",
            )],
            b.clone(),
        );
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        assert!(b.0.lock().unwrap().is_empty(), "거른 이벤트가 나갔다");
        assert!(rt.problems().is_empty(), "정상 거름을 문제로 적었다");
    }

    /// **스크립트가 `send` 에 넘긴 모양이 그대로 전달된다.**
    #[test]
    fn the_body_is_what_the_script_built() {
        let b = Arc::new(Body::default());
        let rt = PluginRuntime::new(
            vec![scripted(
                "shape",
                &["*"],
                r#"fn h(e) { send("out", #{ kind: e.event, mine: 42 }) }"#,
            )],
            b.clone(),
        );
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        let got = b.0.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["kind"], "quest.created");
        assert_eq!(got[0]["mine"], 42);
    }

    /// 줄에 동작을 바로 적으면 이벤트 JSON 이 그대로 간다.
    #[test]
    fn without_a_script_the_event_json_is_the_body() {
        let b = Arc::new(Body::default());
        let rt = PluginRuntime::new(vec![plugin("plain", &["*"])], b.clone());
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        assert_eq!(b.0.lock().unwrap()[0]["event"], "quest.created");
    }

    /// **스크립트가 던져도 다른 플러그인은 멀쩡하다.** 그리고 조용히 삼키지
    /// 않는다.
    #[test]
    fn a_throwing_script_does_not_take_the_others_down() {
        let b = Arc::new(Body::default());
        let rt = PluginRuntime::new(
            vec![
                scripted("bad", &["*"], r#"fn h(e) { throw "터짐" }"#),
                plugin("good", &["*"]),
            ],
            b.clone(),
        );
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        assert_eq!(
            b.0.lock().unwrap().len(),
            1,
            "앞 스크립트가 죽자 뒤가 안 갔다"
        );
        assert_eq!(rt.problems().len(), 1, "스크립트 오류를 조용히 삼켰다");
        assert!(rt.problems()[0].contains("터짐"), "{:?}", rt.problems());
    }

    /// 폭주하는 스크립트도 그 이벤트만 잃는다 — 길드도 다른 플러그인도 안 멈춘다.
    #[test]
    fn a_runaway_script_only_loses_its_own_event() {
        let b = Arc::new(Body::default());
        let rt = PluginRuntime::new(
            vec![
                scripted("loop", &["*"], "fn h(e) { let i = 0; loop { i += 1; } }"),
                plugin("good", &["*"]),
            ],
            b.clone(),
        );
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(20)), "상한에 안 걸렸다");
        assert_eq!(b.0.lock().unwrap().len(), 1);
        assert_eq!(rt.problems().len(), 1);
    }

    /// **전달 실패를 조용히 삼키지 않는다.** 어디에 보여줄지는 컴포넌트가
    /// 정하지만, 남기지 않으면 왜 안 갔는지 알 길이 없다.
    #[test]
    fn a_delivery_failure_is_recorded() {
        struct Refusing;
        impl Delivery for Refusing {
            fn deliver(
                &self,
                _p: &Plugin,
                _a: &Action,
                _e: &Event,
                _b: &serde_json::Value,
                _v: &std::collections::BTreeMap<String, String>,
            ) -> Result<(), String> {
                Err("받는 쪽이 죽어 있습니다".into())
            }
        }
        let rt = PluginRuntime::new(vec![plugin("a", &["*"])], Arc::new(Refusing));
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        assert_eq!(rt.problems().len(), 1, "실패를 삼켰다");
        assert!(
            rt.problems()[0].contains("죽어 있습니다"),
            "{:?}",
            rt.problems()
        );
    }

    /// **문제 목록은 누가 읽어야 의미가 있다.** 조용히 삼키지 않으려고 모은
    /// 것인데 아무도 안 읽으면 삼킨 것과 같다 — sink 를 통해 올라오는지 본다.
    /// 그리고 장수 프로세스에서 무한히 자라면 안 된다.
    #[test]
    fn problems_reach_the_sink_and_stay_bounded() {
        use crate::events::EventSink as _;
        struct Refusing;
        impl Delivery for Refusing {
            fn deliver(
                &self,
                _p: &Plugin,
                _a: &Action,
                _e: &Event,
                _b: &serde_json::Value,
                _v: &std::collections::BTreeMap<String, String>,
            ) -> Result<(), String> {
                Err("받는 쪽이 죽어 있습니다".into())
            }
        }
        let rt = PluginRuntime::new(vec![plugin("a", &["*"])], Arc::new(Refusing));
        for _ in 0..(MAX_PROBLEMS + 50) {
            rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        }
        assert!(rt.drain(Duration::from_secs(10)));
        // 트레이트 경유로 읽힌다 — Store/Events 가 이 길로 가져간다.
        let via_sink = EventSink::problems(&rt);
        assert!(!via_sink.is_empty(), "sink 로 안 올라온다");
        assert_eq!(via_sink.len(), MAX_PROBLEMS, "상한 없이 자란다");
        assert!(via_sink[0].contains("죽어 있습니다"));
    }

    /// 유예가 짧으면 포기한다 — 무한정 붙들려 CLI 가 안 끝나면 안 된다.
    #[test]
    fn drain_gives_up_when_the_budget_runs_out() {
        struct Stuck;
        impl Delivery for Stuck {
            fn deliver(
                &self,
                _p: &Plugin,
                _a: &Action,
                _e: &Event,
                _b: &serde_json::Value,
                _v: &std::collections::BTreeMap<String, String>,
            ) -> Result<(), String> {
                std::thread::sleep(Duration::from_secs(3));
                Ok(())
            }
        }
        let rt = PluginRuntime::new(vec![plugin("stuck", &["*"])], Arc::new(Stuck));
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        let t = Instant::now();
        assert!(
            !rt.drain(Duration::from_millis(150)),
            "안 끝났는데 끝났다고 했다"
        );
        assert!(t.elapsed() < Duration::from_secs(1), "유예를 넘겨 기다렸다");
    }

    /// DEV-403: **한 플러그인이 이벤트마다 다른 일을 한다** — 줄은 적힌 순서대로, 걸린 것만.
    #[test]
    fn one_plugin_does_different_things_per_event_in_written_order() {
        #[derive(Default)]
        struct Where(Mutex<Vec<String>>);
        impl Delivery for Where {
            fn deliver(
                &self,
                _p: &Plugin,
                a: &Action,
                _e: &Event,
                b: &serde_json::Value,
                _v: &std::collections::BTreeMap<String, String>,
            ) -> Result<(), String> {
                let Action::Post { url, .. } = a else {
                    panic!()
                };
                self.0.lock().unwrap().push(format!("{url} {}", b["n"]));
                Ok(())
            }
        }
        let post = |u: &str| Action::Post {
            url: u.into(),
            headers: Default::default(),
            body_env: Default::default(),
            timeout_ms: None,
        };
        let mut p = plugin("multi", &["quest.created"]);
        p.def.scripts = vec!["main.rhai".into()];
        p.def
            .actions
            .insert("slack".into(), post("https://slack.test"));
        p.def.actions.insert("tg".into(), post("https://tg.test"));
        p.def.handlers = vec![
            handler(&["quest.created"], Some("first")),
            Handler {
                action: Some(ActionRef::Named("tg".into())),
                ..handler(&["comment.added"], None)
            },
            handler(&["quest.*"], Some("second")),
        ];
        p.compiled = Some(Arc::new(
            crate::plugins::script::Script::compile_source(
                r#"
                fn first(e)  { send("slack", #{ n: 1 }); send("tg", #{ n: 2 }) }
                fn second(e) { send("slack", #{ n: 3 }) }
            "#,
            )
            .unwrap(),
        ));
        let got = Arc::new(Where::default());
        let rt = PluginRuntime::new(vec![p], got.clone());
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        rt.dispatch(event(ev::COMMENT_ADDED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        assert_eq!(
            got.0.lock().unwrap().clone(),
            vec![
                "https://slack.test 1",
                "https://tg.test 2",
                "https://slack.test 3",
                "https://tg.test null",
            ]
        );
        assert!(rt.problems().is_empty(), "{:?}", rt.problems());
    }

    /// 스크립트가 없는 이름을 부르거나, 보내기 동작을 `run` 으로 부르면 그 일만 기록하고 건너뛴다.
    #[test]
    fn a_command_for_a_missing_or_mismatched_action_is_recorded() {
        let b = Arc::new(Body::default());
        let rt = PluginRuntime::new(
            vec![scripted(
                "typo",
                &["*"],
                r#"fn h(e) { send("nope", 1); run("out", 2); send("out", 3) }"#,
            )],
            b.clone(),
        );
        rt.dispatch(event(ev::QUEST_CREATED, Phase::Post));
        assert!(rt.drain(Duration::from_secs(5)));
        assert_eq!(b.0.lock().unwrap().clone(), vec![serde_json::json!(3)]);
        let probs = rt.problems();
        assert_eq!(probs.len(), 2, "{probs:?}");
        assert!(probs[0].contains("nope"), "{probs:?}");
        assert!(probs[1].contains("post"), "{probs:?}");
    }
}
