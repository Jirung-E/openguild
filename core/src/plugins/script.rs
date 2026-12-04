//! DEV-376: 플러그인의 **스크립트 계층**. rhai 함수가 "이 이벤트에서 무엇을 할지" 를 정한다.
//!
//! # 왜 스크립트가 필요한가
//!
//! 정의 파일만으로는 "미해결 토론 댓글만 AI 에 보낸다" 를 못 적는다. 여기서 조건
//! 문법을 발명하기 시작하면 결국 DSL 을 만들게 된다.
//!
//! # 핵심 제약 — 스크립트는 직접 밖으로 못 나간다
//!
//! ```text
//! rhai   판단하고, 할 일을 "적는다". 파일도 네트워크도 없다.
//! 코어   적힌 일을 함수가 끝난 뒤에 실행한다(post/run).  ← [[DEV-377]]
//! ```
//!
//! 스크립트가 부르는 `send("이름", 본문)` / `run("이름", 입력)` 은 **그 자리에서 아무것도
//! 하지 않는다** — 할 일 목록에 적을 뿐이다([[DEV-403]]). 어디로 보내고 무엇을 띄우는지는
//! 정의 파일의 `[actions]` 에만 있고, 스크립트는 이름만 안다. 그래서 스크립트가 폭주해도 밖으로
//! 못 나가고, 허용 화면은 정의 파일만 보고 "어디로 나가나" 를 다 보여 줄 수 있다.
//!
//! 샌드박스는 두 겹이다. 엔진에는 우리가 등록한 함수 외에는 아무것도 없고 — 파일도 프로세스도
//! 소켓도 이름이 없다 — `import` 는 **메모리 안에서만** 풀린다([[DEV-408]]). 코어가 적재 때
//! 파일을 읽어 넘기므로, 엔진 자신은 디스크를 모른다(기본 해석기는 디스크를 읽는다).
//!
//! # 계약
//!
//! ```rhai
//! fn 댓글_알림(e) {
//!     if e.comment.discussion {
//!         send("ai", #{ text: `[${e.quest.id}] ${e.comment.body}` });
//!     }
//! }
//! ```
//!
//! 함수 이름은 자유이고, 정의 파일의 `call` 이 가리킨다. 인자는 이벤트 하나. 반환값은 쓰지
//! 않는다(바뀌기 전 단계의 막기·값 바꾸기는 [[DEV-407]]).

use crate::error::{AppError, AppResult};
use crate::events::Event;
use rhai::{AST, Dynamic, Engine, Scope};
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 연산 상한. **안 걸면 스크립트 하나가 CLI 를 멈춘다.** 넉넉하되 무한 루프는
/// 초 단위 안에 잡히는 값.
const MAX_OPERATIONS: u64 = 500_000;
/// 벽시계 상한. 연산 상한만으로 충분해야 정상이지만(등록한 함수가 없으므로
/// 연산 수가 곧 시간이다), 상한을 하나만 두면 그 하나가 틀렸을 때 막을 게
/// 없다.
const MAX_WALL_TIME: Duration = Duration::from_secs(2);
/// 값 크기 상한. rhai 는 **안에 든 것까지 모두 더해** 잰다 — 낮으면 큰 목록을 받자마자 `.len()` · `.filter()` 가 실패한다.
/// 퀘스트 수만 건에 본문이 긴 댓글을 받아도 남게 잡되, 연산 상한 안에서 메모리를 다 쓰지는 못하게 둔다.
const MAX_ARRAY_SIZE: usize = 1 << 20;
const MAX_MAP_SIZE: usize = 1 << 20;
const MAX_STRING_SIZE: usize = 64 << 20;
/// 한 번 부를 때 적을 수 있는 일의 수 — 반복문 하나가 보내기를 만 번 쌓지 못하게.
pub const MAX_COMMANDS: usize = 32;

/// 스크립트가 적은 할 일 하나.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub kind: CommandKind,
    /// `[actions]` 의 이름.
    pub action: String,
    /// `post` 면 본문, `run` 이면 stdin 으로 넘길 값.
    pub body: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    /// `send(이름, 본문)` — `post` 동작.
    Send,
    /// `run(이름, 입력)` — `run` 동작.
    Run,
    /// DEV-406: `notify(글[, 옵션])` — 이 기계에 알린다(앱은 알림, CLI 는 stderr, 서버는 로그).
    Notify,
    /// DEV-406: `backup()` — 길드 백업을 만든다.
    Backup,
}

impl CommandKind {
    pub fn verb(self) -> &'static str {
        match self {
            CommandKind::Send => "send",
            CommandKind::Run => "run",
            CommandKind::Notify => "notify",
            CommandKind::Backup => "backup",
        }
    }

    /// DEV-406: 길드에 일을 시키는 명령인가 — 정의가 권한으로 밝혀야 하는 것들.
    /// `send`/`run` 은 어디로 나가는지가 `[actions]` 에 다 보이므로 따로 안 밝힌다.
    pub fn needs_permission(self) -> bool {
        matches!(self, CommandKind::Notify | CommandKind::Backup)
    }
}

/// DEV-479: `ask` 의 옵션을 읽는다 — 단추 이름과 위험 표시.
fn ask_options(map: &rhai::Map) -> Result<super::guild::AskOptions, String> {
    let mut out = super::guild::AskOptions::default();
    let label = |v: &Dynamic, key: &str| -> Result<String, String> {
        v.clone()
            .into_string()
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.chars().count() <= 40)
            .ok_or_else(|| {
                crate::tf!(
                    "{key} 는 40자 안의 글입니다: {v}",
                    "{key} is text of up to 40 characters: {v}"
                )
            })
    };
    for (key, v) in map {
        match key.as_str() {
            "yes" => out.yes = Some(label(v, "yes")?),
            "no" => out.no = Some(label(v, "no")?),
            "danger" => {
                out.danger = v.as_bool().map_err(|_| {
                    crate::tf!(
                        "danger 는 true · false 입니다: {v}",
                        "danger is true or false: {v}"
                    )
                })?
            }
            other => {
                return Err(crate::tf!(
                    "모르는 옵션 `{other}` — yes · no · danger 만 씁니다",
                    "unknown option `{other}` — only yes, no and danger"
                ));
            }
        }
    }
    Ok(out)
}

/// 표시 시간의 상한(초) — 더 오래 둘 알림은 `seconds: 0`(닫을 때까지)이다.
const MAX_NOTICE_SECONDS: f64 = 3600.0;

/// `notify` 의 옵션을 읽는다. 틀린 값을 조용히 넘기면 "왜 안 가지" 만 남으니 부를 때 알린다.
fn notice_options(map: &rhai::Map) -> Result<super::guild::NoticeOptions, String> {
    let mut out = super::guild::NoticeOptions::default();
    for (key, v) in map {
        match key.as_str() {
            "seconds" => {
                let s = v
                    .as_float()
                    .ok()
                    .or_else(|| v.as_int().ok().map(|n| n as f64))
                    .filter(|s| (0.0..=MAX_NOTICE_SECONDS).contains(s))
                    .ok_or_else(|| {
                        crate::tf!(
                            "seconds 는 0 ~ {MAX_NOTICE_SECONDS} 사이의 숫자입니다(0 = 닫을 때까지): {v}",
                            "seconds is a number from 0 to {MAX_NOTICE_SECONDS} (0 = until closed): {v}"
                        )
                    })?;
                out.seconds = Some(s);
            }
            "open" => {
                let id = v.clone().into_string().ok().and_then(|s| notice_doc_id(&s));
                out.open = Some(id.ok_or_else(|| {
                    crate::tf!(
                        "open 은 문서 번호입니다(DEV-001 · C-003 · BOOK-002): {v}",
                        "open is a document id (DEV-001, C-003, BOOK-002): {v}"
                    )
                })?);
            }
            "comment" => {
                let n = v.as_int().ok().filter(|n| *n > 0).ok_or_else(|| {
                    crate::tf!(
                        "comment 는 댓글 번호입니다: {v}",
                        "comment is a comment number: {v}"
                    )
                })?;
                out.comment = Some(n);
            }
            "icon" => {
                let icon = v
                    .clone()
                    .into_string()
                    .ok()
                    .filter(|s| super::guild::NOTICE_ICONS.contains(&s.as_str()))
                    .ok_or_else(|| {
                        crate::tf!(
                            "icon 은 {} 중 하나입니다: {v}",
                            "icon is one of {}: {v}",
                            super::guild::NOTICE_ICONS.join(", ")
                        )
                    })?;
                out.icon = Some(icon);
            }
            other => {
                return Err(crate::tf!(
                    "모르는 옵션 '{other}' — 쓸 수 있는 옵션: seconds, open, comment, icon",
                    "unknown option '{other}' — available options: seconds, open, comment, icon"
                ));
            }
        }
    }
    if out.comment.is_some() {
        match out.open.as_deref() {
            None => {
                return Err(crate::tf!(
                    "comment 는 어느 문서의 댓글인지 open 과 같이 적습니다",
                    "comment needs open to say which document it is on"
                ));
            }
            Some(id) if id.starts_with("BOOK-") => {
                return Err(crate::tf!(
                    "도서관 문서에는 댓글이 없습니다: {id}",
                    "library documents have no comments: {id}"
                ));
            }
            Some(_) => {}
        }
    }
    Ok(out)
}

/// `dev-1` → `DEV-001`. 문서 번호 꼴이 아니면 `None`.
fn notice_doc_id(s: &str) -> Option<String> {
    let (prefix, num) = s.trim().rsplit_once('-')?;
    let num = num.parse::<u32>().ok()?;
    (!prefix.is_empty()
        && prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then(|| format!("{}-{num:03}", prefix.to_ascii_uppercase()))
}

/// 컴파일된 스크립트(한 플러그인의 파일 전부). 적재 때 한 번 컴파일하고 이벤트마다 재사용한다 —
/// 문법 오류는 **적재 때** 드러나야지 첫 이벤트 때 드러나면 안 된다.
pub struct Script {
    engine: Engine,
    ast: AST,
    /// 지금 돌고 있는 호출의 마감. `on_progress` 가 읽는다.
    deadline: std::sync::Arc<Mutex<Instant>>,
    /// REQ-021: 이번 호출이 볼 설정값. `config(key)` 가 읽는다.
    ///
    /// 엔진은 컴파일 때 한 번 만들고 호출마다 값이 달라지므로(길드마다 다른
    /// 값을 쓴다) `deadline` 과 같은 방식으로 셀 하나를 공유한다.
    config: std::sync::Arc<Mutex<rhai::Map>>,
    /// 이번 호출에서 적힌 할 일.
    commands: std::sync::Arc<Mutex<Vec<Command>>>,
    /// DEV-409: 이름을 읽어 줄 길드. 적재 때 정한다([`Script::set_guild`]).
    guild: std::sync::Arc<Mutex<super::info::GuildInfo>>,
    /// `query()` 가 읽을 곳. 적재 뒤에 정한다([`Script::set_query_source`]).
    query: std::sync::Arc<QueryCell>,
    /// DEV-494: 어디서 도나(`cli` · `gui` · `server`). 적재 때 정한다([`Script::set_runtime`]). 모르면 빈 글.
    runtime: std::sync::Arc<Mutex<String>>,
}

/// `query()` 가 목록을 얻는 곳 — 실제로는 길드, 시험에서는 시험이 정한 값이다.
pub trait QuerySource: Send + Sync {
    /// `of` 는 `quest` · `campaign` · `library` · `comment`. `fresh` 면 읽기 전에 밖에서 바뀐 파일을 맞춘다.
    fn query(&self, of: &str, q: &str, fresh: bool) -> Result<Value, String>;
}

/// DEV-479: `ask()` 가 묻는 곳 — 앱은 확인 창, CLI 는 터미널, 서버는 "아니요", 시험은 시험이 정한 답.
pub trait Asker: Send + Sync {
    /// 예면 `true`. 물을 곳이 없으면 `false` 다 — 묻지 못한 채 "예" 로 넘어가면 안 된다.
    /// `client` 는 이 일을 일으킨 요청을 보낸 창 — 서버는 거기에 묻는다. 없으면(시간 실행 등) 물을 사람이 없다.
    fn ask(
        &self,
        text: &str,
        options: &super::guild::AskOptions,
        client: Option<&str>,
    ) -> Result<bool, String>;
}

/// 호출마다 값이 달라지는 `query()` 의 상태 — `config` 와 같은 방식으로 엔진과 셀을 나눈다.
#[derive(Default)]
struct QueryCell {
    /// `permissions` 에 `query` 를 적은 플러그인만 있다.
    source: Mutex<Option<std::sync::Arc<dyn QuerySource>>>,
    /// DEV-479: `permissions` 에 `ask` 를 적은 플러그인만 있다.
    asker: Mutex<Option<std::sync::Arc<dyn Asker>>>,
    /// DEV-479: 이번 호출의 일을 일으킨 창(이벤트의 `origin`). `ask()` 가 거기에 묻는다.
    client: Mutex<Option<String>>,
    /// DEV-479: 이번 호출에서 `ask()` 가 답을 기다린 시간.
    asking: Mutex<std::time::Duration>,
    /// 이번 호출에서 파일을 이미 맞췄나.
    checked: std::sync::atomic::AtomicBool,
}

impl std::fmt::Debug for Script {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Script")
    }
}

impl Script {
    pub fn compile(path: &Path) -> AppResult<Self> {
        let src = std::fs::read_to_string(path).map_err(|e| {
            AppError::BadRequest(crate::tf!(
                "스크립트 {} 를 읽지 못했습니다: {e}",
                "could not read script {}: {e}",
                path.display()
            ))
        })?;
        Self::compile_source(&src)
    }

    pub fn compile_source(src: &str) -> AppResult<Self> {
        Self::compile_sources(&[("script".to_string(), src.to_string())])
    }

    /// 여러 파일을 **한 공간으로** 컴파일한다 — 서로 이름만으로 부를 수 있다. 같은 이름·같은
    /// 인자 수의 함수가 두 파일에 있으면 거절한다(나중 것이 조용히 덮으면 어느 쪽이 도는지
    /// 모른다).
    pub fn compile_sources(sources: &[(String, String)]) -> AppResult<Self> {
        Self::compile_with_imports(sources, &[])
    }

    /// DEV-412: 시험 스크립트용 — 위와 같지만 `fire`/`assert` 가 더 있다. 시험 파일에만 준다.
    /// 플러그인 스크립트 자신은 이 함수들을 못 본다(시험이 대상의 능력을 늘리면 안 된다).
    pub fn compile_test(
        sources: &[(String, String)],
        hooks: std::sync::Arc<dyn Hooks>,
    ) -> AppResult<Self> {
        Self::compile_inner(sources, &[], Some(hooks))
    }

    /// DEV-408: 불러올 파일(`import "경로" as 이름`)을 **메모리 모듈**로 함께 넣는다.
    /// `imports` 는 스크립트에 적힌 경로 그대로와 그 원문 — 순서는 상관없다(서로 불러도 된다).
    pub fn compile_with_imports(
        sources: &[(String, String)],
        imports: &[(String, String)],
    ) -> AppResult<Self> {
        Self::compile_inner(sources, imports, None)
    }

    fn compile_inner(
        sources: &[(String, String)],
        imports: &[(String, String)],
        hooks: Option<std::sync::Arc<dyn Hooks>>,
    ) -> AppResult<Self> {
        let deadline = std::sync::Arc::new(Mutex::new(Instant::now()));
        let config = std::sync::Arc::new(Mutex::new(rhai::Map::new()));
        let commands = std::sync::Arc::new(Mutex::new(Vec::new()));
        let guild = std::sync::Arc::new(Mutex::new(super::info::GuildInfo::default()));
        let query = std::sync::Arc::new(QueryCell::default());
        let runtime = std::sync::Arc::new(Mutex::new(String::new()));
        let mut engine = sandboxed_engine(
            deadline.clone(),
            config.clone(),
            commands.clone(),
            guild.clone(),
            query.clone(),
            runtime.clone(),
        );
        if let Some(h) = hooks {
            register_test(&mut engine, h, runtime.clone());
        }
        // 불러올 것을 먼저 모듈로 만든다. 서로 부르는 경우가 있으므로 될 때까지 되풀이한다.
        let mut resolver = rhai::module_resolvers::StaticModuleResolver::new();
        let mut left: Vec<&(String, String)> = imports.iter().collect();
        while !left.is_empty() {
            engine.set_module_resolver(resolver.clone());
            let before = left.len();
            let mut failed: Vec<&(String, String)> = Vec::new();
            let mut last_err = String::new();
            for item in left {
                let (path, src) = item;
                let built = engine
                    .compile(src)
                    .map_err(|e| e.to_string())
                    .and_then(|ast| {
                        rhai::Module::eval_ast_as_new(rhai::Scope::new(), &ast, &engine)
                            .map_err(|e| e.to_string())
                    });
                match built {
                    Ok(m) => {
                        resolver.insert(path.clone(), m);
                    }
                    Err(e) => {
                        last_err = format!("{path}: {e}");
                        failed.push(item);
                    }
                }
            }
            if failed.len() == before {
                return Err(AppError::BadRequest(crate::tf!(
                    "불러올 스크립트를 준비하지 못했습니다 — {last_err}",
                    "could not prepare the imported scripts — {last_err}"
                )));
            }
            left = failed;
        }
        engine.set_module_resolver(resolver);
        let mut merged: Option<AST> = None;
        let mut seen: std::collections::HashMap<(String, usize), String> = Default::default();
        for (name, src) in sources {
            let ast = engine.compile(src).map_err(|e| {
                AppError::BadRequest(crate::tf!(
                    "스크립트 {name} 를 컴파일하지 못했습니다: {e}",
                    "could not compile script {name}: {e}"
                ))
            })?;
            for f in ast.iter_functions() {
                let key = (f.name.to_string(), f.params.len());
                if let Some(prev) = seen.insert(key, name.clone()) {
                    return Err(AppError::BadRequest(crate::tf!(
                        "함수 `{}` 가 {prev} 와 {name} 에 둘 다 있습니다 — 이름을 나누세요",
                        "function `{}` is in both {prev} and {name} — rename one",
                        f.name
                    )));
                }
            }
            merged = Some(match merged {
                None => ast,
                Some(m) => m.merge(&ast),
            });
        }
        Ok(Self {
            engine,
            ast: merged.unwrap_or_default(),
            deadline,
            config,
            commands,
            guild,
            query,
            runtime,
        })
    }

    /// `query()` 가 읽을 곳을 정한다. **`permissions` 에 `query` 를 적은 플러그인에만** 부른다 — 안 부르면 `query()` 는 오류다.
    pub fn set_query_source(&self, source: std::sync::Arc<dyn QuerySource>) {
        if let Ok(mut s) = self.query.source.lock() {
            *s = Some(source);
        }
    }

    /// DEV-479: 방금 호출에서 `ask()` 가 사람의 답을 기다린 시간 — 줄의 시한에서 뺀다.
    pub fn time_asking(&self) -> std::time::Duration {
        self.query.asking.lock().map(|w| *w).unwrap_or_default()
    }

    /// DEV-479: `ask()` 가 물을 곳. **`permissions` 에 `ask` 를 적은 플러그인에만** 부른다 — 안 부르면 `ask()` 는 오류다.
    pub fn set_asker(&self, asker: std::sync::Arc<dyn Asker>) {
        if let Ok(mut s) = self.query.asker.lock() {
            *s = Some(asker);
        }
    }

    /// DEV-409: 이름·링크를 어느 길드에서 읽을지. 적재 때 한 번 정한다 — 이걸 안 부르면
    /// `status_name()` 은 슬러그를 그대로 돌려준다(빈칸이 되지는 않는다).
    pub fn set_guild(&self, root: &Path) {
        if let Ok(mut g) = self.guild.lock() {
            g.set_root(root);
        }
    }

    /// DEV-494: 어디서 도는지 — 스크립트의 `runtime()` 이 돌려준다. 적재 때 한 번 정한다.
    pub fn set_runtime(&self, scope: super::Scope) {
        if let Ok(mut r) = self.runtime.lock() {
            *r = scope.as_str().to_string();
        }
    }

    /// DEV-494: 어디서 도는지 모르는 상태로 — `plugin test` 가 시험 함수마다 되돌린다.
    pub fn clear_runtime(&self) {
        if let Ok(mut r) = self.runtime.lock() {
            r.clear();
        }
    }

    /// DEV-412: 인자 없는 함수 하나를 부른다 — 시험 하나. 던지면 그 시험이 실패다.
    pub fn call_test(&self, func: &str) -> Result<(), String> {
        self.arm();
        let mut scope = Scope::new();
        self.engine
            .call_fn::<Dynamic>(&mut scope, &self.ast, func, ())
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// 핸들러로 부를 수 있는 함수(인자 하나)가 있나.
    pub fn has_handler(&self, name: &str) -> bool {
        self.has_function(name, 1)
    }

    /// DEV-411: 이 스크립트가 가진 함수들(이름, 인자 수) — `plugin check` 가 "아무 줄도 안
    /// 부르는 함수" 를 짚을 때 쓴다.
    pub fn function_names(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = self
            .ast
            .iter_functions()
            // DEV-411 다시: 클로저(`|q| q.id`)도 rhai 안에서는 `anon$…` 이름의 함수가 된다. 사람이 지은 함수가 아니라
            // 줄이 부를 수도 없으니 뺀다 — 안 빼면 `plugin check` 가 "부르는 줄이 없습니다" 로 잘못 짚었다.
            .filter(|f| !f.name.starts_with("anon$"))
            .map(|f| (f.name.to_string(), f.params.len()))
            .collect();
        out.sort();
        out
    }

    /// 그 이름·인자 수의 함수가 있나.
    pub fn has_function(&self, name: &str, arity: usize) -> bool {
        self.ast
            .iter_functions()
            .any(|f| f.name == name && f.params.len() == arity)
    }

    /// 핸들러 함수를 부르고, 그 함수가 적은 할 일을 돌려준다. 스크립트가 던지면 **그 줄만**
    /// 실패한다 — 길드 동작에도 다른 플러그인에도 영향이 없어야 한다.
    pub fn call_handler(
        &self,
        func: &str,
        event: &Event,
        config: &std::collections::BTreeMap<String, serde_json::Value>,
    ) -> Result<Vec<Command>, String> {
        self.call_handler_with(func, event, &[], config)
            .map(|(_, c)| c)
    }

    /// DEV-405: 이벤트 뒤에 연결 데이터(`with`)를 차례로 넘긴다.
    /// 돌려주는 것은 **함수의 반환값과 적어 둔 할 일**이다. 반환값은 바뀌기 전 단계에서 쓴다
    /// (막을 이유 또는 바꿀 칸 — [[DEV-407]]).
    pub fn call_handler_with(
        &self,
        func: &str,
        event: &Event,
        extra: &[Value],
        config: &std::collections::BTreeMap<String, serde_json::Value>,
    ) -> Result<(Value, Vec<Command>), String> {
        let args: Vec<Dynamic> = std::iter::once(to_dynamic(&event.to_json()))
            .chain(extra.iter().map(to_dynamic))
            .collect();
        self.call_with_args(func, args, config, event.origin.client())
    }

    /// 시간마다 도는 줄의 함수 — 일어난 일이 없으니 받는 것도 없다. 읽을 것은 함수가 `query()` 로 고른다.
    pub fn call_timed(
        &self,
        func: &str,
        config: &std::collections::BTreeMap<String, serde_json::Value>,
    ) -> Result<(Value, Vec<Command>), String> {
        self.call_with_args(func, Vec::new(), config, None)
    }

    fn call_with_args(
        &self,
        func: &str,
        args: Vec<Dynamic>,
        config: &std::collections::BTreeMap<String, serde_json::Value>,
        client: Option<&str>,
    ) -> Result<(Value, Vec<Command>), String> {
        if let Ok(mut c) = self.query.client.lock() {
            *c = client.map(str::to_string);
        }
        if let Ok(mut w) = self.query.asking.lock() {
            *w = std::time::Duration::ZERO;
        }
        // REQ-021: 이번 호출이 볼 설정값. **I/O 가 아니다** — 코어가 미리 읽어
        // 넘겨주는 값이라 샌드박스(파일·네트워크 없음)는 그대로다.
        if let Ok(mut c) = self.config.lock() {
            *c = config
                .iter()
                .map(|(k, v)| (k.clone().into(), to_dynamic(v)))
                .collect();
        }
        if let Ok(mut c) = self.commands.lock() {
            c.clear();
        }
        self.query
            .checked
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.arm();
        let mut scope = Scope::new();
        let result = self
            .engine
            .call_fn::<Dynamic>(&mut scope, &self.ast, func, args)
            .map_err(|e| format!("{func}: {e}"));
        // 던졌으면 적어 둔 일도 버린다 — 반쯤 돈 함수의 일을 반만 실행하지 않는다.
        let cmds = self
            .commands
            .lock()
            .map(|mut c| std::mem::take(&mut *c))
            .unwrap_or_default();
        result.and_then(|v| from_dynamic(&v).map(|v| (v, cmds)))
    }

    fn arm(&self) {
        if let Ok(mut d) = self.deadline.lock() {
            *d = Instant::now() + MAX_WALL_TIME;
        }
    }
}

/// 할 일 하나를 목록에 적는다 — 상한을 넘으면 그 자리에서 오류.
fn push(
    cmds: &Mutex<Vec<Command>>,
    kind: CommandKind,
    action: String,
    body: Value,
) -> Result<(), Box<rhai::EvalAltResult>> {
    let mut list = cmds.lock().map_err(|_| -> Box<rhai::EvalAltResult> {
        crate::tf!(
            "할 일 목록을 잠그지 못했습니다",
            "could not lock the command list"
        )
        .into()
    })?;
    if list.len() >= MAX_COMMANDS {
        return Err(crate::tf!(
            "한 번에 적을 수 있는 일은 {MAX_COMMANDS}개까지입니다",
            "at most {MAX_COMMANDS} commands can be queued at once"
        )
        .into());
    }
    list.push(Command { kind, action, body });
    Ok(())
}

/// 아무것도 등록하지 않은 엔진 + 상한. 등록하지 않은 것이 이 함수의 내용이다.
fn sandboxed_engine(
    deadline: std::sync::Arc<Mutex<Instant>>,
    config: std::sync::Arc<Mutex<rhai::Map>>,
    commands: std::sync::Arc<Mutex<Vec<Command>>>,
    guild: std::sync::Arc<Mutex<super::info::GuildInfo>>,
    query: std::sync::Arc<QueryCell>,
    runtime: std::sync::Arc<Mutex<String>>,
) -> Engine {
    let mut e = Engine::new();
    register_info(&mut e, guild);
    // DEV-494: 어디서 도나 — `cli` · `gui` · `server`(정의의 `scope` 이름). 모르면 빈 글.
    e.register_fn("runtime", move || -> String {
        runtime.lock().map(|r| r.clone()).unwrap_or_default()
    });
    // 샌드박스에서 길드를 읽는 유일한 길 — 읽기뿐이고, 권한을 적은 플러그인만 열린다.
    {
        let deadline = deadline.clone();
        let query = query.clone();
        e.register_fn(
            "query",
            move |of: &str, q: &str| -> Result<Dynamic, Box<rhai::EvalAltResult>> {
                let source = query.source.lock().ok().and_then(|s| s.clone()).ok_or_else(
                    || -> Box<rhai::EvalAltResult> {
                        crate::tf!(
                            "`query()` 는 권한에 없습니다. 정의에 `permissions = [\"query\"]` 를 적으면 다시 묻고 돕니다",
                            "`query()` is not in its permissions. Add `permissions = [\"query\"]` to the definition; it will ask again and then run"
                        )
                        .into()
                    },
                )?;
                let fresh = !query
                    .checked
                    .swap(true, std::sync::atomic::Ordering::SeqCst);
                let found = source
                    .query(of, q, fresh)
                    .map_err(|m| -> Box<rhai::EvalAltResult> { m.into() })?;
                // 시간 상한은 스크립트가 도는 시간을 재는 것이다 — 파일을 맞추느라 걸린 시간까지 세면 멀쩡한 함수가 잘린다.
                if let Ok(mut d) = deadline.lock() {
                    *d = Instant::now() + MAX_WALL_TIME;
                }
                Ok(to_dynamic(&found))
            },
        );
    }
    // DEV-479: 확인 창 — `query()` 처럼 함수 **도중에** 답을 받는다. 기다린 시간은 시간 상한에 안 센다.
    for with_options in [false, true] {
        let query = query.clone();
        let deadline = deadline.clone();
        let ask = move |text: &str,
                        options: Option<rhai::Map>|
              -> Result<bool, Box<rhai::EvalAltResult>> {
            let options = match options {
                Some(m) => ask_options(&m)
                    .map_err(|m| -> Box<rhai::EvalAltResult> { format!("ask: {m}").into() })?,
                None => Default::default(),
            };
            let asker = query.asker.lock().ok().and_then(|s| s.clone()).ok_or_else(
                || -> Box<rhai::EvalAltResult> {
                    crate::tf!(
                        "`ask()` 는 권한에 없습니다. 정의에 `permissions = [\"ask\"]` 를 적으면 다시 묻고 돕니다",
                        "`ask()` is not in its permissions. Add `permissions = [\"ask\"]` to the definition; it will ask again and then run"
                    )
                    .into()
                },
            )?;
            let client = query.client.lock().ok().and_then(|c| c.clone());
            let asked = Instant::now();
            let yes = asker.ask(text, &options, client.as_deref());
            if let Ok(mut w) = query.asking.lock() {
                *w += asked.elapsed();
            }
            let yes =
                yes.map_err(|m| -> Box<rhai::EvalAltResult> { format!("ask: {m}").into() })?;
            if let Ok(mut d) = deadline.lock() {
                *d = Instant::now() + MAX_WALL_TIME;
            }
            Ok(yes)
        };
        if with_options {
            e.register_fn("ask", move |text: &str, options: rhai::Map| {
                ask(text, Some(options))
            });
        } else {
            e.register_fn("ask", move |text: &str| ask(text, None));
        }
    }
    // DEV-406: 길드에 시키는 일 — 이름만 받거나(알림) 인자가 없다(백업).
    {
        let cmds = commands.clone();
        e.register_fn(
            "notify",
            move |text: &str| -> Result<(), Box<rhai::EvalAltResult>> {
                push(
                    &cmds,
                    CommandKind::Notify,
                    String::new(),
                    Value::String(text.to_string()),
                )
            },
        );
        let cmds = commands.clone();
        e.register_fn(
            "notify",
            move |text: &str, options: rhai::Map| -> Result<(), Box<rhai::EvalAltResult>> {
                let options = notice_options(&options)
                    .map_err(|m| -> Box<rhai::EvalAltResult> { format!("notify: {m}").into() })?;
                push(
                    &cmds,
                    CommandKind::Notify,
                    String::new(),
                    serde_json::json!({ "text": text, "options": options }),
                )
            },
        );
        let cmds = commands.clone();
        e.register_fn("backup", move || -> Result<(), Box<rhai::EvalAltResult>> {
            push(&cmds, CommandKind::Backup, String::new(), Value::Null)
        });
    }
    // DEV-403: 할 일을 **적기만** 한다. 실행은 함수가 끝난 뒤 코어가 한다.
    for kind in [CommandKind::Send, CommandKind::Run] {
        let cmds = commands.clone();
        e.register_fn(
            kind.verb(),
            move |action: &str, body: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
                let body = from_dynamic(&body).map_err(|m| -> Box<rhai::EvalAltResult> {
                    format!("{}(\"{action}\"): {m}", kind.verb()).into()
                })?;
                push(&cmds, kind, action.to_string(), body)
            },
        );
    }
    // REQ-021: 사용자가 설정 화면에서 넣은 값. 이것 하나가 체크박스·선택상자가
    // **동작을 바꾸게** 하는 경로다 — 값을 못 읽으면 위젯은 url 에 박히는 것
    // 말고 할 일이 없다.
    //
    // 등록하는 것이 값을 **읽는 것뿐**이라는 점이 중요하다. 파일도 네트워크도
    // 아니고 코어가 미리 읽어 넘긴 맵이라, 등록하지 않은 것이 이 엔진의 내용
    // 이라는 성질은 그대로다.
    e.register_fn("config", move |key: &str| -> Dynamic {
        config
            .lock()
            .ok()
            .and_then(|c| c.get(key).cloned())
            .unwrap_or(Dynamic::UNIT)
    });
    e.set_max_operations(MAX_OPERATIONS);
    e.set_max_call_levels(64);
    e.set_max_expr_depths(64, 32);
    e.set_max_string_size(MAX_STRING_SIZE);
    e.set_max_array_size(MAX_ARRAY_SIZE);
    e.set_max_map_size(MAX_MAP_SIZE);
    // 스크립트가 stdout 을 오염시키면 CLI 출력이 깨진다(파이프로 쓰는 사람이
    // 있다). 삼키지는 않고 갈 곳만 막는다 — 진단은 반환값과 오류로 한다.
    e.on_print(|_| {});
    e.on_debug(|_, _, _| {});
    e.on_progress(move |ops| {
        // 매 연산마다 시계를 보면 그 자체가 비용이다.
        if ops % 4096 != 0 {
            return None;
        }
        match deadline.lock() {
            Ok(d) if Instant::now() > *d => Some(Dynamic::UNIT),
            _ => None,
        }
    });
    e
}

/// DEV-412: 시험 스크립트가 부르는 것 — 이벤트를 흘려 보고, 결과를 확인한다.
pub trait Hooks: Send + Sync {
    /// 이벤트 하나를 이 플러그인에 흘린다. 돌려주는 것은 불린 줄·나온 명령·막힘·바뀐 값.
    /// 명령은 **실행하지 않고 적기만** 한다.
    fn fire(&self, event: &str, payload: Value, with: Value) -> Result<Value, String>;

    /// 설정값을 이 시험 동안만 바꾼다. 설정이 동작을 바꾸는 플러그인은(REQ-021) 이게 없으면
    /// 기본값 하나만 시험할 수 있다.
    fn set_config(&self, key: &str, value: Value);

    /// `query(of, q)` 가 이 시험 동안 돌려줄 목록을 정한다 — 시험은 길드 없이 돈다.
    fn set_query(&self, _of: &str, _q: &str, _items: Value) {}

    /// DEV-479: `ask()` 가 이 시험 동안 받을 답. 정하지 않으면 아니요.
    fn set_answer(&self, _yes: bool) {}
    /// DEV-494: 시험이 `set_runtime(이름)` 을 불렀다 — 플러그인 스크립트의 `runtime()` 도 그 값이 되게.
    fn set_runtime(&self, _scope: super::Scope) {}

    /// DEV-458: 시간마다 도는 줄(`every`) 하나를 돌린다.
    fn tick(&self, _line: &str) -> Result<Value, String> {
        Err(crate::tf!(
            "이 시험 실행기는 tick 을 모릅니다",
            "this test runner does not support tick"
        ))
    }
}

/// 시험 파일에만 있는 함수들. `fire` 는 위 훅으로 가고, `assert*` 는 **던진다** — 던지면 그
/// 시험이 실패로 잡힌다.
fn register_test(
    e: &mut Engine,
    hooks: std::sync::Arc<dyn Hooks>,
    runtime: std::sync::Arc<Mutex<String>>,
) {
    // DEV-494: 어디서 도는 셈 칠지 — 시험 파일과 플러그인 스크립트의 `runtime()` 이 이 값을 돌려준다. 시험은
    // 기본으로 빈 글(어디도 아님).
    let h = hooks.clone();
    e.register_fn(
        "set_runtime",
        move |name: &str| -> Result<(), Box<rhai::EvalAltResult>> {
            let scope = match name {
                "cli" => super::Scope::Cli,
                "gui" => super::Scope::Gui,
                "server" => super::Scope::Server,
                _ => {
                    return Err(crate::tf!(
                        "set_runtime: `cli` · `gui` · `server` 가운데 하나여야 합니다 — `{name}`",
                        "set_runtime: must be one of `cli`, `gui`, `server` — `{name}`"
                    )
                    .into());
                }
            };
            if let Ok(mut r) = runtime.lock() {
                *r = name.to_string();
            }
            h.set_runtime(scope);
            Ok(())
        },
    );
    let h = hooks.clone();
    e.register_fn(
        "fire",
        move |name: &str, payload: Dynamic| -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            fire(&*h, name, payload, Dynamic::UNIT)
        },
    );
    let h = hooks.clone();
    e.register_fn(
        "fire",
        move |name: &str,
              payload: Dynamic,
              with: Dynamic|
              -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            fire(&*h, name, payload, with)
        },
    );
    let h = hooks.clone();
    e.register_fn(
        "tick",
        move |line: &str| -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            let out = h
                .tick(line)
                .map_err(|e| -> Box<rhai::EvalAltResult> { e.into() })?;
            Ok(to_dynamic(&out))
        },
    );
    let h = hooks.clone();
    e.register_fn("set_answer", move |yes: bool| h.set_answer(yes));
    let h = hooks.clone();
    e.register_fn(
        "set_query",
        move |of: &str, q: &str, items: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
            let items = from_dynamic(&items).map_err(|e| -> Box<rhai::EvalAltResult> {
                crate::tf!(
                    "set_query(\"{of}\", \"{q}\"): 목록을 옮기지 못했습니다 — {e}",
                    "set_query(\"{of}\", \"{q}\"): could not convert the list — {e}"
                )
                .into()
            })?;
            h.set_query(of, q, items);
            Ok(())
        },
    );
    let h = hooks.clone();
    e.register_fn(
        "set_config",
        move |key: &str, value: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
            let v = from_dynamic(&value).map_err(|e| -> Box<rhai::EvalAltResult> {
                format!("set_config(\"{key}\"): {e}").into()
            })?;
            h.set_config(key, v);
            Ok(())
        },
    );
    e.register_fn(
        "assert",
        |ok: bool| -> Result<(), Box<rhai::EvalAltResult>> {
            if ok {
                Ok(())
            } else {
                Err(crate::tf!("assert 실패", "assert failed").into())
            }
        },
    );
    e.register_fn(
        "assert",
        |ok: bool, msg: &str| -> Result<(), Box<rhai::EvalAltResult>> {
            if ok {
                Ok(())
            } else {
                Err(crate::tf!("assert 실패 — {msg}", "assert failed — {msg}").into())
            }
        },
    );
    e.register_fn(
        "assert_eq",
        |a: Dynamic, b: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
            let (x, y) = (from_dynamic(&a), from_dynamic(&b));
            if x == y {
                Ok(())
            } else {
                // 무엇이 달랐는지 눈에 보여야 한다 — "실패" 만 나오면 다시 찍어 보게 된다.
                Err(crate::tf!(
                    "assert_eq 실패 — 왼쪽 {} · 오른쪽 {}",
                    "assert_eq failed — left {} · right {}",
                    show(&x),
                    show(&y)
                )
                .into())
            }
        },
    );
}

fn show(v: &Result<Value, String>) -> String {
    match v {
        Ok(v) => v.to_string(),
        Err(e) => crate::tf!("(옮길 수 없음: {e})", "(cannot convert: {e})"),
    }
}

fn fire(
    hooks: &dyn Hooks,
    name: &str,
    payload: Dynamic,
    with: Dynamic,
) -> Result<Dynamic, Box<rhai::EvalAltResult>> {
    let payload = from_dynamic(&payload).map_err(|e| -> Box<rhai::EvalAltResult> {
        crate::tf!(
            "fire(\"{name}\"): 이벤트 값을 옮기지 못했습니다 — {e}",
            "fire(\"{name}\"): could not convert the event value — {e}"
        )
        .into()
    })?;
    let with = from_dynamic(&with).map_err(|e| -> Box<rhai::EvalAltResult> {
        crate::tf!(
            "fire(\"{name}\"): with 값을 옮기지 못했습니다 — {e}",
            "fire(\"{name}\"): could not convert the with value — {e}"
        )
        .into()
    })?;
    let out = hooks
        .fire(name, payload, with)
        .map_err(|e| -> Box<rhai::EvalAltResult> { e.into() })?;
    Ok(to_dynamic(&out))
}

/// DEV-409: 길드 정보와 글 다듬기. **읽기만** 하는 함수들이라 샌드박스의 성질(밖으로 못 나감)은
/// 그대로다 — 슬러그를 사람 말로 바꾸려고 스크립트가 파일을 읽게 하는 것보다 이 편이 안전하다.
fn register_info(e: &mut Engine, guild: std::sync::Arc<Mutex<super::info::GuildInfo>>) {
    use super::info;
    macro_rules! with_guild {
        ($g:expr, $body:expr) => {
            match $g.lock() {
                Ok(mut g) => $body(&mut *g),
                // 잠금이 깨져도 이벤트 전달을 세우지 않는다.
                Err(_) => String::new(),
            }
        };
    }
    let g = guild.clone();
    e.register_fn("guild_name", move || -> String {
        with_guild!(g, |i: &mut info::GuildInfo| i.guild_name())
    });
    let g = guild.clone();
    e.register_fn("status_name", move |slug: &str| -> String {
        with_guild!(g, |i: &mut info::GuildInfo| i.status_name(slug, None))
    });
    let g = guild.clone();
    e.register_fn("status_name", move |slug: &str, lang: &str| -> String {
        with_guild!(g, |i: &mut info::GuildInfo| i.status_name(slug, Some(lang)))
    });
    let g = guild.clone();
    e.register_fn("type_name", move |prefix: &str| -> String {
        with_guild!(g, |i: &mut info::GuildInfo| i.type_name(prefix))
    });
    // 언어를 하나 고르는 대신 표로 받는다 — 두 언어와 색·완료 여부까지.
    let g = guild.clone();
    e.register_fn("status_info", move |slug: &str| -> Dynamic {
        match g.lock() {
            Ok(mut i) => to_dynamic(&i.status_info(slug)),
            Err(_) => Dynamic::UNIT,
        }
    });
    let g = guild.clone();
    e.register_fn("type_info", move |prefix: &str| -> Dynamic {
        match g.lock() {
            Ok(mut i) => to_dynamic(&i.type_info(prefix)),
            Err(_) => Dynamic::UNIT,
        }
    });
    let g = guild.clone();
    e.register_fn("link", move |kind: &str, id: &str| -> String {
        with_guild!(g, |i: &mut info::GuildInfo| i.link(kind, id))
    });
    // 시간과 글 다듬기 — 길드를 안 봐도 되는 것들.
    e.register_fn("now", crate::time::now_local_iso8601);
    e.register_fn("ago", |ts: &str| -> String {
        crate::time::format_relative(ts).unwrap_or_else(|| ts.to_string())
    });
    e.register_fn("truncate", |s: &str, n: i64| info::truncate(s, n));
    e.register_fn("plain_text", |s: &str| info::plain_text(s));
}

// ── JSON ↔ rhai ─────────────────────────────────────────
//
// rhai 의 `serde` 기능을 켜는 대신 손으로 옮긴다. 다루는 모양이 이벤트 JSON
// 하나뿐이라 40줄이면 끝나고, **무엇이 넘어가고 무엇이 안 넘어가는지가
// 코드에 그대로 보인다.**

fn to_dynamic(v: &Value) -> Dynamic {
    match v {
        Value::Null => Dynamic::UNIT,
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().unwrap_or(0.0).into(),
        },
        Value::String(s) => s.clone().into(),
        Value::Array(a) => a.iter().map(to_dynamic).collect::<rhai::Array>().into(),
        Value::Object(m) => {
            let mut map = rhai::Map::new();
            for (k, v) in m {
                map.insert(k.as_str().into(), to_dynamic(v));
            }
            map.into()
        }
    }
}

fn from_dynamic(d: &Dynamic) -> Result<Value, String> {
    if d.is_unit() {
        return Ok(Value::Null);
    }
    if let Ok(b) = d.as_bool() {
        return Ok(Value::Bool(b));
    }
    if let Ok(i) = d.as_int() {
        return Ok(Value::from(i));
    }
    if let Ok(f) = d.as_float() {
        return Ok(serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number));
    }
    if d.is_string() {
        return Ok(Value::String(d.clone().into_string().unwrap_or_default()));
    }
    if d.is_array() {
        let a = d.clone().into_array().map_err(|t| t.to_string())?;
        return Ok(Value::Array(
            a.iter().map(from_dynamic).collect::<Result<_, _>>()?,
        ));
    }
    if d.is_map() {
        let m = d
            .clone()
            .try_cast::<rhai::Map>()
            .ok_or_else(|| crate::tf!("map 변환 실패", "map conversion failed"))?;
        let mut out = serde_json::Map::new();
        for (k, v) in m {
            out.insert(k.to_string(), from_dynamic(&v)?);
        }
        return Ok(Value::Object(out));
    }
    Err(crate::tf!(
        "보낼 수 없는 값입니다: {}",
        "this value cannot be sent: {}",
        d.type_name()
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn notice_options_refuse_what_would_silently_do_nothing() {
        let check = |src: &str| {
            let map: rhai::Map = rhai::Engine::new().eval(src).unwrap();
            super::notice_options(&map)
        };
        for ok in [
            "#{}",
            "#{ seconds: 0 }",
            "#{ seconds: 1.5 }",
            "#{ seconds: 3600 }",
            "#{ open: \"BOOK-2\" }",
            "#{ open: \"C-3\", comment: 1 }",
            "#{ icon: \"created\" }",
        ] {
            assert!(check(ok).is_ok(), "{ok}");
        }
        for bad in [
            "#{ nope: 1 }",
            "#{ seconds: -1 }",
            "#{ seconds: 3601 }",
            "#{ seconds: \"10\" }",
            "#{ open: \"DEV\" }",
            "#{ open: \"../admin-1\" }",
            "#{ open: 3 }",
            "#{ comment: 3 }",
            "#{ open: \"DEV-1\", comment: 0 }",
            "#{ open: \"DEV-1\", comment: \"3\" }",
            "#{ open: \"BOOK-1\", comment: 3 }",
            "#{ icon: \"rocket\" }",
            "#{ icon: 1 }",
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
        assert_eq!(
            check("#{ open: \"dev-1\" }").unwrap().open.unwrap(),
            "DEV-001"
        );
    }

    use super::*;
    use crate::events::Phase;
    use serde_json::json;

    fn ev() -> Event {
        let mut data = serde_json::Map::new();
        data.insert(
            "quest".into(),
            json!({ "id": "DEV-1", "title": "훅", "status": "open" }),
        );
        data.insert(
            "comment".into(),
            json!({ "id": 7, "author": "kim", "body": "확인 바람", "discussion": true }),
        );
        Event {
            name: "comment.added",
            phase: Phase::Post,
            ts: "2026-09-07T00:00:00+09:00".into(),
            guild: "g".into(),
            ok: Some(true),
            error: None,
            data,
            origin: Default::default(),
            version: None,
        }
    }

    fn call(src: &str) -> Result<Vec<Command>, String> {
        Script::compile_source(src)
            .unwrap()
            .call_handler("h", &ev(), &Default::default())
    }

    /// 아무것도 적지 않으면 할 일이 없다.
    #[test]
    fn a_handler_that_does_nothing_returns_no_commands() {
        assert!(call("fn h(e) { }").unwrap().is_empty());
    }

    /// **적은 일이 적은 순서대로, 적은 모양 그대로** 돌아온다 — 실행은 하지 않는다.
    #[test]
    fn commands_come_back_in_order_with_their_bodies() {
        let got = call(
            r#"
            fn h(e) {
                send("ai", #{ text: `[${e.quest.id}] ${e.comment.author}: ${e.comment.body}`,
                              nested: #{ n: 3, flag: true, list: [1, "둘"] } });
                run("archive", e.quest.id);
            }
        "#,
        )
        .unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            (got[0].kind, got[0].action.as_str()),
            (CommandKind::Send, "ai")
        );
        assert_eq!(got[0].body["text"], "[DEV-1] kim: 확인 바람");
        assert_eq!(got[0].body["nested"]["list"][1], "둘");
        assert_eq!(
            (got[1].kind, got[1].action.as_str()),
            (CommandKind::Run, "archive")
        );
        assert_eq!(got[1].body, json!("DEV-1"));
    }

    /// 이벤트에 실린 것으로 판단한다 — `ok`/`phase`/토론 여부가 전부 스크립트 몫이다([[DEV-374]]).
    #[test]
    fn judgement_uses_what_the_event_carries() {
        let src = r#"
            fn h(e) {
                if e.event == "comment.added" && e.ok && e.comment.discussion { send("ai", e) }
                if e.phase == "pre" { send("never", e) }
            }
        "#;
        let got = call(src).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].body["comment"]["id"], 7);
    }

    /// DEV-401: 스크립트가 "누가 일으켰나" 를 본다 — 사람이 한 것만 고를 수 있다.
    #[test]
    fn a_script_can_tell_who_caused_the_event() {
        let sc = Script::compile_source(r#"fn h(e) { if e.origin.by == "user" { send("x", 1) } }"#)
            .unwrap();
        assert_eq!(
            sc.call_handler("h", &ev(), &Default::default())
                .unwrap()
                .len(),
            1
        );
        let mut by_hook = ev();
        by_hook.origin = crate::events::origin::Origin::from_chain(["other"]);
        assert!(
            sc.call_handler("h", &by_hook, &Default::default())
                .unwrap()
                .is_empty()
        );
    }

    /// 호출마다 목록이 새로 시작한다 — 앞 호출의 일이 뒤로 새지 않는다.
    #[test]
    fn each_call_starts_with_an_empty_list() {
        let sc = Script::compile_source(r#"fn h(e) { send("x", 1) }"#).unwrap();
        for _ in 0..3 {
            assert_eq!(
                sc.call_handler("h", &ev(), &Default::default())
                    .unwrap()
                    .len(),
                1
            );
        }
    }

    /// 던지면 **적어 둔 일도 버린다** — 반쯤 돈 함수의 일을 반만 실행하지 않는다.
    #[test]
    fn a_throwing_handler_drops_what_it_wrote() {
        let sc = Script::compile_source(r#"fn h(e) { send("x", 1); throw "안 돼" }"#).unwrap();
        let e = sc
            .call_handler("h", &ev(), &Default::default())
            .unwrap_err();
        assert!(e.contains("안 돼"), "{e}");
        let ok = Script::compile_source(r#"fn h(e) { }"#).unwrap();
        assert!(
            ok.call_handler("h", &ev(), &Default::default())
                .unwrap()
                .is_empty()
        );
    }

    /// 반복문 하나가 보내기를 끝없이 쌓지 못한다.
    #[test]
    fn a_handler_cannot_queue_unbounded_work() {
        let e = call(r#"fn h(e) { for i in 0..1000 { send("x", i) } }"#).unwrap_err();
        assert!(e.contains(&MAX_COMMANDS.to_string()), "{e}");
    }

    /// **무한 루프가 상한에 걸려 멈춘다.** 이게 안 되면 넣으면 안 된다.
    #[test]
    fn a_runaway_loop_is_stopped() {
        let t = Instant::now();
        let e = call("fn h(e) { let i = 0; loop { i += 1; } }").unwrap_err();
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "상한에 안 걸리고 계속 돌았다"
        );
        assert!(
            e.contains("operation") || e.contains("Operation") || e.contains("Terminated"),
            "무엇에 걸렸는지 안 보인다: {e}"
        );
    }

    /// 여러 파일은 한 공간이다 — 서로 이름만으로 부른다. 같은 함수가 두 파일에 있으면 거절.
    #[test]
    fn several_files_share_one_namespace_and_refuse_duplicates() {
        let sc = Script::compile_sources(&[
            (
                "main.rhai".into(),
                r#"fn h(e) { send("x", title(e)) }"#.into(),
            ),
            (
                "fmt.rhai".into(),
                r#"fn title(e) { "제목: " + e.quest.title }"#.into(),
            ),
        ])
        .unwrap();
        let got = sc.call_handler("h", &ev(), &Default::default()).unwrap();
        assert_eq!(got[0].body, json!("제목: 훅"));
        assert!(sc.has_handler("h"));
        assert!(!sc.has_handler("title_missing"));

        let e = Script::compile_sources(&[
            ("a.rhai".into(), "fn h(e) { }".into()),
            ("b.rhai".into(), "fn h(e) { }".into()),
        ])
        .unwrap_err();
        assert!(
            e.to_string().contains("a.rhai") && e.to_string().contains("b.rhai"),
            "{e}"
        );
    }

    // ── 샌드박스 ────────────────────────────────────────
    //
    // 이 설계의 전부가 "밖으로 못 나간다" 이므로, 못 나간다는 것을 시험이
    // 붙들고 있어야 한다.

    /// DEV-408: `import` 는 **코어가 넘긴 것만** 풀린다. 엔진은 디스크를 모른다 — 넘기지 않은
    /// 이름은 실행할 때 실패한다(컴파일은 통과한다).
    #[test]
    fn import_only_resolves_what_the_core_handed_over() {
        let sc = Script::compile_source(r#"import "std" as s; fn h(e) { }"#).unwrap();
        let e = sc
            .call_handler("h", &ev(), &Default::default())
            .unwrap_err();
        assert!(e.contains("std"), "{e}");

        // 넘긴 것은 풀리고, 그 함수를 쓸 수 있다.
        let sc = Script::compile_with_imports(
            &[(
                "main.rhai".into(),
                r#"import "../공통/fmt.rhai" as fmt; fn h(e) { send("x", fmt::hello(e.quest.id)) }"#
                    .into(),
            )],
            &[(
                "../공통/fmt.rhai".into(),
                r#"fn hello(id) { "안녕 " + id }"#.into(),
            )],
        )
        .unwrap();
        let got = sc.call_handler("h", &ev(), &Default::default()).unwrap();
        assert_eq!(got[0].body, json!("안녕 DEV-1"));
    }

    /// 불러온 파일이 또 불러와도 된다 — 순서와 상관없이 준비된다.
    #[test]
    fn imports_can_import_each_other() {
        let sc = Script::compile_with_imports(
            &[(
                "main.rhai".into(),
                r#"import "a.rhai" as a; fn h(e) { send("x", a::top()) }"#.into(),
            )],
            &[
                (
                    "a.rhai".into(),
                    r#"import "b.rhai" as b; fn top() { b::deep() + "!" }"#.into(),
                ),
                ("b.rhai".into(), r#"fn deep() { "바닥" }"#.into()),
            ],
        )
        .unwrap();
        assert_eq!(
            sc.call_handler("h", &ev(), &Default::default()).unwrap()[0].body,
            json!("바닥!")
        );
    }

    /// 파일·프로세스·네트워크는 **이름조차 없다.** 등록한 것은 설정 읽기와 할 일 적기뿐이다.
    #[test]
    fn there_is_no_way_to_touch_the_outside() {
        for src in [
            r#"fn h(e) { open_file("/etc/passwd") }"#,
            r#"fn h(e) { read_file("/etc/passwd") }"#,
            r#"fn h(e) { File("/etc/passwd") }"#,
            r#"fn h(e) { system("ls") }"#,
            r#"fn h(e) { exec("sh") }"#,
            r#"fn h(e) { http_get("https://example.test") }"#,
            r#"fn h(e) { fetch("https://example.test") }"#,
        ] {
            // 컴파일에서 막히든 실행에서 막히든 **못 나가면** 된다.
            let blocked = match Script::compile_source(src) {
                Err(_) => true,
                Ok(sc) => sc.call_handler("h", &ev(), &Default::default()).is_err(),
            };
            assert!(blocked, "밖으로 나가는 길이 열려 있다: {src}");
        }
    }

    /// DEV-494: `runtime()` 은 적재 때 정한 곳(cli · gui · server), 정하지 않았으면 빈 글.
    #[test]
    fn runtime_tells_where_the_script_runs() {
        let sc = Script::compile_source(r#"fn h(e) { send("x", #{ at: runtime() }); }"#).unwrap();
        let got = sc.call_handler("h", &ev(), &Default::default()).unwrap();
        assert_eq!(got[0].body["at"], "");
        for (scope, name) in [
            (super::super::Scope::Cli, "cli"),
            (super::super::Scope::Gui, "gui"),
            (super::super::Scope::Server, "server"),
        ] {
            sc.set_runtime(scope);
            let got = sc.call_handler("h", &ev(), &Default::default()).unwrap();
            assert_eq!(got[0].body["at"], name);
        }
    }

    /// DEV-409: 언어를 골라 쓰거나, 표로 다 받거나.
    #[test]
    fn a_script_can_pick_a_language_or_take_the_whole_map() {
        let dir = std::env::temp_dir().join(format!("og-script-lang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".guild/statuses")).unwrap();
        std::fs::write(
            dir.join(".guild/statuses/3-done.toml"),
            "sort_order = 3\nname_en = \"Done\"\nname_ko = \"완료\"\ncolor = \"#0a0\"\ncounts_as_done = true\n",
        )
        .unwrap();
        let sc = Script::compile_source(
            r#"fn h(e) {
                   let s = status_info("done");
                   send("x", #{ ko: status_name("done", "ko"), en: status_name("done", "en"),
                                map_ko: s.ko, map_en: s.en, done: s.done, color: s.color });
               }"#,
        )
        .unwrap();
        sc.set_guild(&dir);
        let got = sc.call_handler("h", &ev(), &Default::default()).unwrap();
        assert_eq!(got[0].body["ko"], "완료");
        assert_eq!(got[0].body["en"], "Done");
        assert_eq!(got[0].body["map_ko"], "완료");
        assert_eq!(got[0].body["map_en"], "Done");
        // 슬러그를 외워 박지 않고 "완료인가" 를 물을 수 있다.
        assert_eq!(got[0].body["done"], true);
        assert_eq!(got[0].body["color"], "#0a0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-409: 길드를 정해 주면 스크립트가 **사람이 보는 이름**을 쓴다.
    #[test]
    fn a_script_can_read_display_names_from_the_guild() {
        let dir = std::env::temp_dir().join(format!("og-script-info-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".guild/statuses")).unwrap();
        std::fs::create_dir_all(dir.join(".guild/types")).unwrap();
        std::fs::write(
            dir.join(".guild/statuses/3-done.toml"),
            "sort_order = 3\nname_en = \"Done\"\nname_ko = \"완료\"\ncolor = \"#fff\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(".guild/types/DEV.toml"),
            "prefix = \"DEV\"\ncolor = \"#fff\"\ndescription = \"일반 개발 작업\"\n",
        )
        .unwrap();
        let src = r#"
            fn h(e) {
                send("x", #{ status: status_name("done", "ko"), en: status_name("done", "en"),
                             kind: type_name("DEV"), guild: guild_name(),
                             url: link("quest", e.quest.id), short: truncate(e.comment.body, 3) });
            }
        "#;
        let sc = Script::compile_source(src).unwrap();
        // 길드를 안 정했으면 슬러그 그대로 — 그래도 실패하지는 않는다.
        let before = sc.call_handler("h", &ev(), &Default::default()).unwrap();
        assert_eq!(before[0].body["status"], "done");
        sc.set_guild(&dir);
        let got = sc.call_handler("h", &ev(), &Default::default()).unwrap();
        assert_eq!(got[0].body["status"], "완료");
        assert_eq!(got[0].body["en"], "Done");
        assert_eq!(got[0].body["kind"], "일반 개발 작업");
        assert_eq!(
            got[0].body["guild"],
            dir.file_name().unwrap().to_str().unwrap()
        );
        assert_eq!(got[0].body["url"], "/quests/DEV-1");
        assert_eq!(got[0].body["short"], "확인…");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 편의 함수도 샌드박스 안이다 — 길드를 안 정한 채로도 **던지지 않는다**.
    #[test]
    fn convenience_functions_never_break_delivery() {
        let got = call(
            r##"fn h(e) { send("x", #{ a: guild_name(), b: status_name("open"),
                                      c: plain_text("# 제목\n본문"), d: ago(e.ts) }) }"##,
        )
        .unwrap();
        assert_eq!(got[0].body["a"], "");
        assert_eq!(got[0].body["b"], "open");
        assert_eq!(got[0].body["c"], "제목\n본문");
        assert!(got[0].body["d"].is_string());
    }

    /// 등록한 게 없다는 것을 반대편에서도 확인한다 — 순수 계산은 된다.
    #[test]
    fn pure_computation_still_works() {
        let got =
            call(r#"fn h(e) { let n = 0; for i in 0..10 { n += i } send("x", #{ sum: n }) }"#)
                .unwrap();
        assert_eq!(got[0].body["sum"], 45);
    }

    /// 시험의 `query()` — 부른 때의 `fresh` 를 적고, 정해 둔 목록을 돌려준다.
    struct Fake {
        list: Value,
        fresh: Mutex<Vec<bool>>,
        wait: Duration,
    }

    impl QuerySource for Fake {
        fn query(&self, _of: &str, _q: &str, fresh: bool) -> Result<Value, String> {
            self.fresh.lock().unwrap().push(fresh);
            std::thread::sleep(self.wait);
            Ok(self.list.clone())
        }
    }

    fn fake(list: Value, wait: Duration) -> std::sync::Arc<Fake> {
        std::sync::Arc::new(Fake {
            list,
            fresh: Mutex::new(Vec::new()),
            wait,
        })
    }

    /// 권한을 적지 않은 플러그인(값을 잇지 않은 스크립트)은 `query()` 로 읽을 수 없고, 고칠 방법을 듣는다.
    #[test]
    fn query_without_the_permission_is_an_error_that_says_how_to_fix_it() {
        let sc = Script::compile_source(r#"fn f() { query("quest", "status:open") }"#).unwrap();
        let e = sc.call_timed("f", &Default::default()).unwrap_err();
        assert!(e.contains("permissions"), "{e}");
    }

    /// 파일 확인은 한 번 부를 때 첫 조회에서만 한다 — 다음 호출은 다시 첫 조회다.
    #[test]
    fn only_the_first_query_of_a_call_checks_the_files() {
        let sc = Script::compile_source(r#"fn f() { query("quest", "a"); query("quest", "b"); }"#)
            .unwrap();
        let source = fake(serde_json::json!([]), Duration::ZERO);
        sc.set_query_source(source.clone());
        sc.call_timed("f", &Default::default()).unwrap();
        sc.call_timed("f", &Default::default()).unwrap();
        assert_eq!(*source.fresh.lock().unwrap(), [true, false, true, false]);
    }

    /// 시간 상한은 스크립트가 도는 시간이다 — 파일을 맞추느라 오래 걸린 조회 때문에 잘리지 않는다.
    #[test]
    fn a_slow_query_does_not_use_up_the_time_limit() {
        let sc = Script::compile_source(
            r#"fn f() { query("quest", "a"); let n = 0; for i in 0..20000 { n += 1; } n }"#,
        )
        .unwrap();
        sc.set_query_source(fake(
            serde_json::json!([]),
            MAX_WALL_TIME + Duration::from_millis(100),
        ));
        sc.call_timed("f", &Default::default()).unwrap();
    }

    /// 안에 든 것까지 더해 재는 크기 상한에 큰 목록이 걸리지 않는다 — 큰 길드에서 `.len()` 부터 실패했다.
    #[test]
    fn big_lists_can_be_counted_and_filtered() {
        let body = "가".repeat(2000);
        let list: Vec<Value> = (0..5000)
            .map(|i| {
                serde_json::json!({
                    "id": format!("DEV-{i}"), "title": "제목", "type": "DEV", "status": "open", "urgency": 2,
                    "tags": ["ui"], "created_at": "", "updated_at": "", "desired_due": null,
                    "required_due": null, "campaign_due": null, "comment_count": 0, "body": body,
                })
            })
            .collect();
        let sc = Script::compile_source(
            r#"fn f() {
                let all = query("quest", "a");
                all.filter(|q| "ui" in q.tags).map(|q| q.id).len() + all.len()
            }"#,
        )
        .unwrap();
        sc.set_query_source(fake(Value::Array(list), Duration::ZERO));
        let (value, _) = sc.call_timed("f", &Default::default()).unwrap();
        assert_eq!(value, 10000);
    }
}
