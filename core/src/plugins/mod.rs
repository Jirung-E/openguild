//! DEV-375: 플러그인 **정의와 적재**.
//!
//! 길드의 동작에 사용자가 자기 동작을 붙인다([[DEV-373]]). 세 층 중 첫째 —
//! *언제 / 어디서 / 무엇을 할지* 를 TOML 로 적는다.
//!
//! ```text
//! .guild/plugins/{name}/plugin.toml    ← 정의 (git 으로 공유된다)
//! .guild/plugins/{name}/*.rhai         ← 스크립트 ([[DEV-376]])
//! ```
//!
//! # 줄 단위 핸들러 (DEV-403, 설계는 BOOK-004)
//!
//! 정의는 `[[handlers]]` 줄 목록이다. 줄마다 **언제**(`pre` 또는 `post` 의 이벤트 패턴)와
//! **무엇을**(`call` 로 스크립트 함수, 또는 `action` 으로 바로 실행할 동작)을 하나씩 적는다.
//! Bevy 의 시스템 등록과 같은 생각이다 — 함수는 이름을 마음대로 짓고, 언제 불릴지는 등록이
//! 정한다. 등록이 코드가 아니라 데이터라서 허용 화면이 스크립트를 돌리지 않고도 "언제 무엇이
//! 도는지" 를 보여 줄 수 있다.
//!
//! 한 이벤트에 여러 줄이 걸리면 **적힌 순서대로** 돈다. 목표는 Bevy 식 순서
//! 지정([[DEV-414]])이고, 그때도 적힌 순서는 기본값으로 남는다.
//!
//! # 코어가 소유하는 동작은 둘뿐이다
//!
//! `post`(HTTP)와 `run`(프로세스). "밖으로 내보낸다" 의 최소 완전집합이고
//! 나머지는 사용자 프로그램 몫이다. slack/discord/email 같은 통합을 코어에
//! 쌓기 시작하면 끝없이 따라다녀야 한다.
//!
//! # 정의는 git 으로 따라온다
//!
//! 그래서 **동료가 만든 정의가 내 기계로 온다.** `scope` 에 `cli`/`gui` 가
//! 있으면 내 기계에서 도는 것이고, `run` 이면 임의 실행이다. 그래서 적재는
//! 동의를 요구한다([`consent`]) — 코어는 **묻지 않고** "동의가 필요하다" 고
//! 알려만 준다. 묻는 방법은 컴포넌트마다 다르고(CLI 는 비대화형일 수 있다),
//! 아무도 답하지 않으면 그 플러그인은 **돌지 않는다**.

// DEV-411: 돌리기 전에 정의를 검사한다 — `openguild plugin check`.
pub mod asks;
pub mod check;
pub mod consent;
pub mod delivery;
// DEV-406: 스크립트가 시킨 길드 일(알림·백업)을 실제로 한다.
pub mod guild;
// DEV-409: 스크립트가 쓰는 길드 정보 — 상태·타입의 화면 이름, 길드 이름, 링크.
pub mod info;
// DEV-415: 줄 묶음 — 같은 조건 · 데이터 · 순서를 한 번만 적는다.
pub mod groups;
// DEV-414: 한 이벤트에 걸린 줄들의 순서 — `run_after` / `run_before`.
pub mod order;
// DEV-405: 줄의 `with` — 대상과 연결된 데이터를 파일에서 읽는다.
pub mod related;
pub mod runtime;
// DEV-458(REQ-026): 시간마다 도는 줄 — `every` + 함수 안의 `query()`.
pub mod schedule;
pub mod script;
// DEV-399: 길드 밖 폴더에서도 가져다 쓴다 — 소스 등록 + 이 길드에서 쓰기.
pub mod sources;
// DEV-411: 편집기용 스키마 파일.
pub mod schema;
// DEV-410: 허용 화면에 찍을 사람 말 요약.
pub mod summary;
// DEV-412: 플러그인의 시험 스크립트를 돌린다 — `openguild plugin test`.
pub mod testing;
#[cfg(test)]
mod tests;
pub mod values;
pub mod view;
// REQ-025: 줄의 조건 — 이 줄이 이 이벤트에서 불릴지 거른다.
pub mod when;

use crate::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 어느 컴포넌트에서 돌 것인가. **명시 필수** — 기본값을 두면 무엇이든
/// 놀라는 사람이 생긴다("GUI 에서만 돌 줄 알았는데 CI 에서도 돌았다").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Cli,
    Gui,
    /// 서버에 걸면 **그 서버를 쓰는 모두**에게 적용된다. 공유 범위는 파일
    /// 위치가 아니라 이 값이 정한다.
    Server,
}

impl Scope {
    /// DEV-494: 스크립트의 `runtime()` · `run` 훅의 `OPENGUILD_RUNTIME` 값 — 정의의 `scope` 에 적는 이름과 같다.
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Cli => "cli",
            Scope::Gui => "gui",
            Scope::Server => "server",
        }
    }
}

/// 코어가 할 줄 아는 두 가지 — 이름을 붙여(`[actions.이름]`) 스크립트가 부르거나, 핸들러 줄에
/// 바로 적는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// HTTP 로 이벤트를 보낸다.
    Post {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        /// DEV-384: 본문에 끼워 넣을 환경변수 — `{ "chat_id": "TELEGRAM_CHAT_ID" }`.
        ///
        /// **왜 필요한가.** 스크립트에는 I/O 가 없다(그게 [[DEV-376]] 의 전부다)
        /// — 그래서 `payload()` 는 환경변수를 읽을 수 없다. 그런데 텔레그램의
        /// `sendMessage` 처럼 **본문에 개인 식별자를 요구하는** API 가 흔하다.
        /// url 과 헤더만 확장해서는 그런 API 를 못 쓴다.
        ///
        /// 본문 전체를 훑어 `${VAR}` 를 푸는 방법도 있었지만 안 했다 — 사용자가
        /// 쓴 댓글 본문이 우연히 `${HOME}` 이면 그게 확장돼 나간다. 여기서는
        /// **정의가 지목한 키에만** 넣으므로 그런 일이 없다.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        body_env: BTreeMap<String, String>,
        /// 응답을 기다리는 한도(ms). 비동기라 길드는 안 멈추지만 무한정
        /// 붙들면 전달 스레드가 막힌다. 없으면 [`DEFAULT_TIMEOUT_MS`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
    /// 프로세스를 띄우고 이벤트 JSON 을 **stdin** 으로 넘긴다.
    /// 인자로 넘기면 길이 제한과 이스케이프 문제가 생긴다.
    Run {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
        /// BUG-294: 운영체제마다 다른 명령 — `"windows": { "command": "powershell", "args": [...] }`.
        /// 그 OS 에서는 위 `command`/`args` 대신 이것을 띄운다. 없으면 위의 것.
        #[serde(flatten)]
        os: RunByOs,
    },
}

/// BUG-294: `run` 의 운영체제별 명령.
///
/// `scope` 는 어느 **컴포넌트**에서 돌지를 고르게 하면서 OS 는 가정하지 않았다. 그런데 셸
/// 스크립트 하나로는 Windows 에서 못 돈다(`sh` 가 없다) — 배포 예제 `backup-archive` 가 그렇게
/// 실패했다. 셋 다 비어 있으면 **직렬화에 안 나타난다** — 동의 지문이 정의를 통째로 담으므로,
/// 나타났다면 이 필드가 생긴 것만으로 기존 동의가 전부 풀렸을 것이다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunByOs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<RunCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macos: Option<RunCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux: Option<RunCommand>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCommand {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

impl RunByOs {
    /// 이 기계의 OS 에 적힌 것.
    pub fn for_this_os(&self) -> Option<&RunCommand> {
        if cfg!(windows) {
            self.windows.as_ref()
        } else if cfg!(target_os = "macos") {
            self.macos.as_ref()
        } else if cfg!(target_os = "linux") {
            self.linux.as_ref()
        } else {
            None
        }
    }

    /// 적힌 것 전부 — 검증(키 리터럴·환경변수 참조)은 **이 기계가 아닌 OS 것도** 본다. git 에
    /// 올라가는 것은 정의 전체다.
    pub fn all(&self) -> impl Iterator<Item = (&'static str, &RunCommand)> {
        [
            ("windows", self.windows.as_ref()),
            ("macos", self.macos.as_ref()),
            ("linux", self.linux.as_ref()),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
    }
}

/// 전달 시한 기본값. 넉넉하되 무한은 아니다 — AI 응답이 느릴 수 있다.
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
/// 정의가 아무리 크게 적어도 여기까지. 하나가 스레드를 영원히 잡으면 뒤가 다
/// 막힌다.
pub const MAX_TIMEOUT_MS: u64 = 60_000;

impl Action {
    /// 실제로 쓸 시한.
    pub fn timeout(&self) -> std::time::Duration {
        let ms = match self {
            Action::Post { timeout_ms, .. } | Action::Run { timeout_ms, .. } => *timeout_ms,
        };
        std::time::Duration::from_millis(ms.unwrap_or(DEFAULT_TIMEOUT_MS).min(MAX_TIMEOUT_MS))
    }
}

impl Action {
    /// BUG-294: `run` 이 **이 기계에서** 실제로 띄울 명령과 인자. `post` 면 `None`.
    pub fn run_command(&self) -> Option<(&str, &[String])> {
        match self {
            Action::Run {
                command, args, os, ..
            } => Some(match os.for_this_os() {
                Some(c) => (c.command.as_str(), c.args.as_slice()),
                None => (command.as_str(), args.as_slice()),
            }),
            Action::Post { .. } => None,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Action::Post { .. } => "post",
            Action::Run { .. } => "run",
        }
    }
}

/// `plugin.toml` 의 모양.
///
/// 모르는 칸은 거절한다(`deny_unknown_fields`) — `handler` 처럼 한 글자 틀린 칸이 조용히
/// 무시되면 "왜 안 돌지" 가 된다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginDef {
    pub name: String,
    /// REQ-020: 이 플러그인이 무슨 일을 하는지 **사람 말로**. 선택이다.
    ///
    /// 나머지 필드는 전부 기계가 읽는 값이라, 처음 보는 플러그인 앞에서
    /// "이게 무슨 일을 하는가" 를 알려주는 것이 하나도 없었다. 이 화면의 존재
    /// 이유가 *무엇에 동의하는지 보여주는 것*([[DEV-383]])인데 정작 "무엇을" 에
    /// 해당하는 문장이 없었다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// **비어 있으면 적재하지 않는다.** 위 [`Scope`] 주석 참고.
    pub scope: Vec<Scope>,
    /// 스크립트 파일들(폴더 기준 상대 경로). 적힌 파일의 함수는 한 공간에 모인다 — 이름이
    /// 겹치면 적재 때 거절한다. `call` 줄이 하나도 없으면 필요 없다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<String>,
    /// 이름 붙인 동작 — 스크립트가 `send("이름", 본문)` / `run("이름", 입력)` 으로 부르고, 핸들러
    /// 줄이 `action = "이름"` 으로 가리킨다. **어디로 보내고 무엇을 띄우는지는 여기에만 있다**
    /// — 스크립트는 주소를 모른다. 허용 화면이 이것을 보여 주면 "어디로 나가나" 가 다 보인다.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, Action>,
    /// DEV-406: 스크립트가 **길드에 시킬 수 있는 일**. 밝히지 않은 것을 부르면 그 일만 거절하고
    /// 기록한다. `send`/`run` 은 어디로 나가는지가 `[actions]` 에 다 보이므로 여기 안 적는다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    /// DEV-469: 이 플러그인보다 **먼저** 돌아야 하는 다른 플러그인(`name`). 한 이벤트에 여러 플러그인이 걸리면
    /// 적지 않은 것끼리는 읽은 순서(길드 폴더 이름순, 그 뒤 소스)다([`order::plugin_order`]). 없는 이름은
    /// 넘어간다 — 그 플러그인이 이 길드에 없을 수 있다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run_after: Vec<String>,
    /// DEV-469: 이 플러그인보다 **나중에** 돌아야 하는 다른 플러그인.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run_before: Vec<String>,
    /// 언제 무엇을 할지 — 적힌 순서대로 돈다(DEV-414: `run_after` · `run_before` 로 바꿀 수 있다).
    pub handlers: Vec<Handler>,
    /// DEV-415: 줄 묶음 — 여러 줄이 같이 쓰는 조건 · 데이터 · 순서. 줄은 `group` 으로 든다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<groups::Group>,
    /// REQ-021: 이 플러그인이 사용자에게 받아야 하는 값들.
    ///
    /// 이름·설명·선택지는 **플러그인 작성자만 안다.** 코어가 `${GITHUB_TOKEN}`
    /// 이라는 참조만 보고 "repo 스코프가 필요하고 github.com/settings/tokens
    /// 에서 만든다" 를 알아낼 방법은 없다. 그래서 정의가 선언한다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Input>,
}

/// 핸들러 한 줄 — "언제" 하나와 "무엇" 하나.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handler {
    /// 줄 이름. 화면·오류 메시지가 이 줄을 가리킬 때 쓰고, 순서 지정(`run_after` · `run_before`)이
    /// 이 이름으로 한다. 없으면 몇 번째 줄인지로 부른다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// DEV-414: 이 줄보다 **먼저** 돌아야 하는 줄들(`id`) — 같은 플러그인 안에서만. 적지 않은 줄끼리는
    /// 적힌 순서다([`order`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run_after: Vec<String>,
    /// DEV-414: 이 줄보다 **나중에** 돌아야 하는 줄들.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run_before: Vec<String>,
    /// DEV-415: 든 묶음(`[[groups]]` 의 `id`). 묶음의 조건 · 데이터는 적재 때 이 줄에 합쳐지고, 묶음 이름으로 적은
    /// 순서는 이 줄에도 걸린다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// DEV-458(REQ-026): 이벤트 대신 **시간마다** 돈다 — `30m` · `1h`(경과 시간) · `1d`(날짜). 있으면 `pre` · `post` 를 안 쓴다([`schedule`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<String>,
    /// 바뀌기 **전**에 볼 이벤트 패턴. `post` 와 둘 중 하나만.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pre: Vec<String>,
    /// 바뀐 **뒤**에 볼 이벤트 패턴 — `quest.created`, `quest.*`, `*.created`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post: Vec<String>,
    /// DEV-469: 댓글 명령 — `comment.added` 줄에서 본문(앞뒤 공백 무시)이 **정확히 이 글**일 때만 돈다.
    /// `${COMMAND}` 처럼 입력값을 쓸 수 있다. 적어 두면 다른 플러그인과 같은 명령을 잡을 때 경고가 뜬다
    /// ([`order::command_overlaps`]) — 스크립트 안의 `if` 로만 거르면 겹치는지 알 길이 없다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// 부를 스크립트 함수 이름. `action` 과 둘 중 하나만.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    /// DEV-407: 바뀐 뒤(`post`) 줄을 **끝까지 기다린다.** 기본은 안 기다린다 — 느린 훅 하나가
    /// 명령을 세우면 안 되기 때문이다. 백업 사본이 다 복사된 뒤에 끝나야 하는 경우에 쓴다.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wait: bool,
    /// DEV-407: 이 줄에 줄 시간(ms). 넘으면 아래 `on_timeout` 대로 한다. 안 적으면 기본값.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// DEV-407: 시간이 넘었을 때 — `continue`(그냥 진행, 기본) 또는 `block`(막는다, `pre` 줄만).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_timeout: Option<Policy>,
    /// DEV-407: 스크립트가 던졌을 때 — 같은 두 가지.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_error: Option<Policy>,
    /// REQ-025: 이 줄이 불릴 조건 — 전부 만족해야 한다. 액션 줄에서는 조건을 거는 유일한
    /// 수단이고, 스크립트 줄에서는 함수 앞의 거름망이다.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub when: when::When,
    /// DEV-405: 함수가 이벤트 뒤에 받을 연결 데이터 — `["subject", "parent"]` 면
    /// `fn 이름(e, subject, parent)`. 받을 수 있는 것은 이벤트 대상의 종류가 정한다
    /// ([`related::RELATIONS`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<String>,
    /// 바로 실행할 동작 — `[actions]` 의 이름이거나, 이 자리에 적은 동작. 본문은 이벤트 JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionRef>,
}

/// DEV-407: 시간이 넘거나 스크립트가 던졌을 때 무엇을 할지.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    /// 그냥 진행한다 — 기본. 플러그인이 망가져도 길드는 계속 쓸 수 있어야 한다.
    Continue,
    /// 막는다. `pre` 줄에서만 쓸 수 있다.
    Block,
}

/// 핸들러 줄의 `action` — 이름으로 가리키거나 그 자리에 적는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ActionRef {
    Named(String),
    Inline(Action),
}

impl Handler {
    /// DEV-407: 이 줄에 줄 시간.
    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(
            self.timeout_ms
                .unwrap_or(DEFAULT_TIMEOUT_MS)
                .min(MAX_TIMEOUT_MS),
        )
    }

    /// 시간이 넘거나 던졌을 때 막는가.
    pub fn blocks_on(&self, timed_out: bool) -> bool {
        let p = if timed_out {
            self.on_timeout
        } else {
            self.on_error
        };
        p == Some(Policy::Block)
    }

    /// 이 줄이 부르는 함수의 인자 수 — 이벤트 하나 + `with` 의 수. 시간마다 도는 줄은 일어난 일이 없어 아무것도 안 받는다.
    pub fn call_arity(&self) -> usize {
        if self.every.is_some() {
            0
        } else {
            1 + self.with.len()
        }
    }

    pub fn phase(&self) -> crate::events::Phase {
        if self.pre.is_empty() {
            crate::events::Phase::Post
        } else {
            crate::events::Phase::Pre
        }
    }

    /// 이 줄이 볼 패턴들(단계와 함께).
    pub fn patterns(&self) -> &[String] {
        if self.pre.is_empty() {
            &self.post
        } else {
            &self.pre
        }
    }

    /// 이 줄이 그 이벤트에 걸리나.
    pub fn wants(&self, name: &str, phase: crate::events::Phase) -> bool {
        use crate::events::Phase;
        // DEV-458: 시간마다 도는 줄은 자기 차례의 이벤트만, 다른 줄은 그 이벤트를 안 받는다(`*` 로도).
        if self.every.is_some() || name == schedule::EVENT {
            return self.every.is_some() && name == schedule::EVENT && phase == Phase::Post;
        }
        if self.phase() != phase {
            return false;
        }
        self.patterns().iter().any(|p| {
            // `names::matches` 는 단계를 `pre:` 접두어로 읽는다 — 줄의 단계를 그 모양으로 옮긴다.
            let pat = match phase {
                Phase::Pre => format!("pre:{p}"),
                Phase::Post => p.clone(),
            };
            crate::events::names::matches(&pat, name, phase)
        })
    }

    /// 사람이 부를 이름 — `id`, 없으면 "N번째 줄".
    pub fn label(&self, index: usize) -> String {
        match &self.id {
            Some(id) => id.clone(),
            None => crate::tf!("{}번째 줄", "line {}", index + 1),
        }
    }
}

impl PluginDef {
    /// 줄이 가리키는 동작을 찾는다. 이름이 없으면 `None`(검증이 먼저 막는다).
    pub fn action_of<'a>(&'a self, r: &'a ActionRef) -> Option<&'a Action> {
        match r {
            ActionRef::Named(n) => self.actions.get(n),
            ActionRef::Inline(a) => Some(a),
        }
    }

    /// 정의에 적힌 동작 전부 — 이름 붙인 것(`이름`)과 줄에 바로 적은 것(`줄 이름`).
    pub fn all_actions(&self) -> Vec<(String, &Action)> {
        let mut out: Vec<(String, &Action)> =
            self.actions.iter().map(|(k, a)| (k.clone(), a)).collect();
        for (i, h) in self.handlers.iter().enumerate() {
            if let Some(ActionRef::Inline(a)) = &h.action {
                out.push((format!("handlers[{i}].action"), a));
            }
        }
        out
    }

    /// `run` 동작이 하나라도 있나 — 데이터 폴더를 보여 줄지 정한다.
    pub fn has_run(&self) -> bool {
        self.all_actions()
            .iter()
            .any(|(_, a)| matches!(a, Action::Run { .. }))
    }

    /// 모든 줄의 패턴을 한 목록으로(`pre` 줄은 `pre:` 를 붙여) — 목록 화면과 CLI 가 쓴다.
    pub fn subscriptions(&self) -> Vec<String> {
        let mut out = Vec::new();
        for h in &self.handlers {
            for p in h.patterns() {
                let s = if h.pre.is_empty() {
                    p.clone()
                } else {
                    format!("pre:{p}")
                };
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        out
    }
}

/// 위젯 종류. 값이 코어로 들어오는 통로(`${...}`)는 하나지만, **사람이 값을
/// 넣는 방법**은 값의 성격마다 다르다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputType {
    #[default]
    Text,
    Checkbox,
    Select,
    Number,
}

/// `select` 의 선택지 하나. `value` 가 실제 값이고 `label` 이 보이는 말이다 —
/// "5분" 을 그대로 값으로 쓰면 문구를 고치는 순간 저장된 값이 고아가 된다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputOption {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl InputOption {
    pub fn label(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.value)
    }
}

/// REQ-021: 사용자에게 받을 값 하나.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Input {
    /// 스크립트의 `config("KEY")` 와 정의의 `${KEY}` 가 쓰는 이름.
    pub key: String,
    /// 화면에 뜨는 이름. 없으면 `key` 를 쓴다 — `TELEGRAM_BOT_TOKEN` 보다
    /// "봇 토큰" 이 낫지만, 안 적었다고 화면이 비면 더 나쁘다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(
        default,
        rename = "type",
        skip_serializing_if = "is_default_input_type"
    )]
    pub input_type: InputType,
    /// 위젯 아래 한 줄 — 토큰을 어디서 받는지 같은 것.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// **화면에서 가린다**는 뜻이다. 스크립트는 그래도 읽는다 — 스크립트가
    /// 만든 payload 는 정의가 적은 그 주소로만 나가고 사용자는 그 주소에
    /// 동의했으므로, 못 읽게 해도 막는 것이 없으면서 "왜 이 값만 안 읽히지"
    /// 를 만든다.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    /// 사용자가 아직 안 정했을 때의 값. 체크박스는 `true`/`false`, 숫자는
    /// 숫자, 나머지는 문자열.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    /// `select` 전용.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<InputOption>,
}

fn is_default_input_type(t: &InputType) -> bool {
    *t == InputType::Text
}

impl Input {
    pub fn label(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.key)
    }
}

impl PluginDef {
    /// REQ-021: 정의가 실제로 **참조하는** 값 이름들 — `${NAME}` 과 `body_env`.
    ///
    /// `body_env` 는 값이 곧 변수 **이름**이라 `${...}` 문법을 안 쓴다. 따로 본다.
    /// DEV-464: 비어 있으면 **이 플러그인이 못 도는** 값 — 동작(`${KEY}` · `body_env`)과 줄의 댓글 명령(`command`)이
    /// 쓰는 것. 스크립트의 `config("KEY")` 나 `run` 의 환경변수로만 읽는 값은 비어 있어도 돈다(스크립트가 정한다).
    pub fn required_keys(&self) -> std::collections::BTreeSet<String> {
        let mut out = self.referenced_keys();
        for h in &self.handlers {
            if let Some(c) = &h.command {
                out.extend(env_refs(c));
            }
        }
        out
    }

    pub fn referenced_keys(&self) -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        let mut scan = |s: &str| out.extend(env_refs(s));
        let mut body_keys = Vec::new();
        for (_, action) in self.all_actions() {
            match action {
                Action::Post {
                    url,
                    headers,
                    body_env,
                    ..
                } => {
                    scan(url);
                    for v in headers.values() {
                        scan(v);
                    }
                    body_keys.extend(body_env.values().cloned());
                }
                Action::Run {
                    command, args, os, ..
                } => {
                    scan(command);
                    for a in args {
                        scan(a);
                    }
                    for (_, c) in os.all() {
                        scan(&c.command);
                        for a in &c.args {
                            scan(a);
                        }
                    }
                }
            }
        }
        out.extend(body_keys);
        // 코어가 채우는 것은 사용자에게 물을 값이 아니다([[BUG-279]]).
        out.remove("OPENGUILD_PLUGIN_DIR");
        out.remove("OPENGUILD_PLUGIN_DATA_DIR");
        out
    }

    /// `post` 헤더 값에 쓰인 `${NAME}` 들 — 이름이 무엇이든 자격 증명으로 본다(`Bearer ${MY_CRED}`).
    pub fn header_keys(&self) -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        for (_, action) in self.all_actions() {
            if let Action::Post { headers, .. } = action {
                for v in headers.values() {
                    out.extend(env_refs(v));
                }
            }
        }
        out
    }

    /// 화면에 실제로 그릴 입력 목록 — **선언한 것 + 선언 안 하고 쓰기만 한 것.**
    ///
    /// 참조만 하고 `inputs` 에 안 적은 정의가 흔하다(이 기능이 생기기 전에 쓴
    /// 것은 전부 그렇다). 그것을 안 그리면 **그 플러그인은 영영 못 돈다** —
    /// 값을 넣을 자리가 화면 어디에도 없기 때문이다. admin 이 배포 예제의 옛
    /// 사본에서 정확히 이 상태를 봤다("입력창 안보인다").
    ///
    /// 선언이 있는 쪽이 언제나 이긴다. 지어낸 것은 이름만 아는 상태라 라벨도
    /// 설명도 없고, 이름이 비밀을 뜻하면 가린다.
    pub fn effective_inputs(&self) -> Vec<Input> {
        let mut out = self.inputs.clone();
        let declared: std::collections::HashSet<&str> =
            self.inputs.iter().map(|i| i.key.as_str()).collect();
        for key in self.referenced_keys() {
            if declared.contains(key.as_str()) {
                continue;
            }
            let secret = field_name_means_secret(&key);
            out.push(Input {
                secret,
                key,
                label: None,
                input_type: InputType::Text,
                // 작성자에게 "선언을 빠뜨렸다" 를 알리는 자리이기도 하다.
                help: Some(
                    crate::tf!("정의가 `inputs` 로 선언하지 않은 값입니다 — 쓰이고 있어서 \
                     여기에 넣을 수 있게 해 둡니다.", "A value the definition does not declare in `inputs` — it is in use, so it can be entered here."),
                ),
                default: None,
                options: Vec::new(),
            });
        }
        // DEV-410 다시: 헤더에 쓰인 값은 **이름과 상관없이** 비밀이다. 이름만 봤더니 `Bearer ${MY_CRED}` 의
        // 값이 화면과 `GET /api/plugins` 로 그대로 나갔다(서버에는 인증이 없다). 선언이 `secret = false` 라도
        // 헤더에 넣었다면 가린다 — 가려서 잃는 것은 화면에 값이 안 보이는 것뿐이다.
        let creds = self.header_keys();
        for i in &mut out {
            if creds.contains(&i.key) {
                i.secret = true;
            }
        }
        out
    }
}

/// 문자열 안의 `${NAME}` 들.
fn env_refs(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$'
            && i + 1 < chars.len()
            && chars[i + 1] == '{'
            && let Some(rel) = chars[i..].iter().position(|c| *c == '}')
        {
            let name: String = chars[i + 2..i + rel].iter().collect();
            if !name.is_empty() {
                out.push(name);
            }
            i += rel + 1;
            continue;
        }
        i += 1;
    }
    out
}

/// 적재된 플러그인 하나.
#[derive(Debug, Clone)]
pub struct Plugin {
    pub def: PluginDef,
    /// `.guild/plugins/{name}/` — 스크립트 경로 해석의 기준. **지문의 대상**
    /// 이므로 훅이 여기에 파일을 쓰면 안 된다([`Plugin::data_dir`]).
    pub dir: PathBuf,
    /// BUG-279: 어느 길드의 플러그인인가 — 데이터 폴더를 가르는 데 쓴다.
    pub guild_root: PathBuf,
    /// DEV-376: 적재 때 컴파일해 둔 스크립트(`scripts` 전부를 한 공간으로). 문법 오류와 없는
    /// 함수는 **적재 때** 드러나야지 첫 이벤트 때 드러나면 안 된다. `call` 줄이 없으면 `None`.
    pub compiled: Option<std::sync::Arc<script::Script>>,
    /// 스크립트 원문(파일마다 머리줄을 붙여 이어 붙인 것) — 허용 화면이 보여 준다. 동의 지문은
    /// 폴더 전체([`Plugin::folder`])로 본다.
    pub script_src: Option<String>,
    /// DEV-381: 폴더 안의 **모든** 파일(정의 제외). `run` 은 이 폴더를 작업
    /// 디렉터리로 삼고 도므로, 옆에 있는 `hook.py` 도 실행되는 코드다 —
    /// 지문이 그것까지 봐야 갈아끼우기가 안 통한다.
    pub folder: BTreeMap<String, String>,
    /// DEV-408: 스크립트가 불러오는 파일들(적힌 경로 그대로). 허용 화면이 보여 준다 — 폴더 밖
    /// 파일은 지문의 대상이 아니라 **바뀌어도 다시 안 묻기** 때문이다.
    pub imports: Vec<String>,
    /// DEV-399: 어디서 온 것인가 — `None` 이면 이 길드의 `.guild/plugins/`, `Some` 이면
    /// 그 이름의 소스. 화면·CLI 가 출처를 보여 준다(같은 목록에 섞여 나오기 때문에).
    pub source: Option<String>,
    /// DEV-494: 지금 어디서 돌려고 읽었나(CLI · 앱 · 서버). 동의 관리처럼 scope 를 가리지 않고 읽었으면 `None`.
    /// 스크립트는 `runtime()`, `run` 훅은 `OPENGUILD_RUNTIME` 으로 본다 — 같은 플러그인이 어디서 도느냐에 따라
    /// 다르게 할 수 있게(admin).
    pub runtime: Option<Scope>,
}

impl Plugin {
    /// 이 플러그인의 줄 중 하나라도 그 이벤트를 원하나.
    pub fn wants(&self, name: &str, phase: crate::events::Phase) -> bool {
        self.def.handlers.iter().any(|h| h.wants(name, phase))
    }

    /// BUG-279: 훅이 **파일을 쓰는 자리.** 없으면 만든다.
    pub fn data_dir(&self) -> AppResult<PathBuf> {
        data_dir(&self.guild_root, &self.def.name)
    }
}

/// BUG-279: `~/.openguild/plugin-data/{길드}/{플러그인}/`.
///
/// # 왜 플러그인 폴더가 아닌가
///
/// `run` 은 예전에 **플러그인 폴더**를 작업 디렉터리로 삼았다. 옆 파일
/// (`notify.sh`)을 부르려면 그래야 했다. 그런데 동의 지문은 그 폴더의 **모든
/// 파일**을 본다([[DEV-381]]) — `hook.py` 갈아끼우기를 막으려던 것이다.
///
/// 둘이 겹치면 덫이 된다. 훅이 출력을 옆에 쓰는 순간 폴더 지문이 바뀌어
/// **자기 동의를 스스로 깬다.** 한 번은 돌고 그 뒤로 조용히 안 돈다.
/// admin 이 `deleted-audit` 으로 실제로 밟았고, 덤으로 지워진 퀘스트 내용이
/// `plugin-consent.json` 안에 쌓이고 있었다(지문이 텍스트를 원문으로 담는다).
///
/// 그래서 **코드와 데이터를 가른다.** 폴더는 git 으로 따라오는 코드이고 지문의
/// 대상이다. 훅이 만드는 것은 그 기계의 데이터고, 동의가 사는 곳 옆에 둔다 —
/// "정의는 git 으로 오고 나머지는 기계에 남는다"([[DEV-375]])를 그대로 잇는다.
/// 코드 폴더는 `OPENGUILD_PLUGIN_DIR` 로 알려주므로 옆 파일도 여전히 부른다.
pub fn data_dir(guild_root: &Path, plugin_name: &str) -> AppResult<PathBuf> {
    let p = data_dir_path(guild_root, plugin_name)?;
    std::fs::create_dir_all(&p).map_err(|e| {
        AppError::Internal(anyhow::anyhow!(crate::tf!(
            "플러그인 데이터 폴더를 만들지 못했습니다 {}: {e}",
            "could not create the plugin data folder {}: {e}",
            p.display()
        )))
    })?;
    Ok(p)
}

/// 경로만 — **만들지는 않는다.** 화면이 "여기에 씁니다" 라고 보여줄 때 쓴다.
/// 조회하는 것만으로 안 쓸 폴더까지 만들면 `post` 플러그인 몫까지 생긴다.
pub fn data_dir_path(guild_root: &Path, plugin_name: &str) -> AppResult<PathBuf> {
    Ok(crate::user_dirs::openguild_home()?
        .join("plugin-data")
        .join(guild_data_key(guild_root))
        .join(safe_segment(plugin_name)))
}

/// 길드 하나를 가리키는 폴더 이름. 읽을 수 있게 마지막 경로 조각을 앞에 두고,
/// **경로 전체의 해시**를 붙여 이름이 같은 다른 길드와 안 섞이게 한다.
fn guild_data_key(guild_root: &Path) -> String {
    let norm = crate::recents::normalize_abs(guild_root);
    let label = Path::new(&norm)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("guild");
    format!("{}-{:016x}", safe_segment(label), checksum(norm.as_bytes()))
}

/// 경로 조각 하나로 안전한 문자열. **`name` 은 사용자가 적는 값**이라
/// `../../..` 이나 `/` 가 들어올 수 있고, 그대로 이어 붙이면 폴더를 벗어난다.
fn safe_segment(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    // 전부 점이면(`.`, `..`) 상위 폴더를 뜻한다.
    if out.trim_matches('.').is_empty() {
        return "_".into();
    }
    out.chars().take(64).collect()
}

/// 적재 결과. **오류가 있어도 나머지는 돈다** — 정의 하나가 깨졌다고 길드
/// 전체의 플러그인이 죽으면 안 된다.
#[derive(Debug, Default)]
pub struct Loaded {
    /// 지금 이 컴포넌트에서 돌 수 있는 것.
    pub active: Vec<Plugin>,
    /// 정의는 멀쩡한데 **아직 동의를 안 받은 것.** 호출자가 물어볼 대상이다.
    /// 아무도 묻지 않으면 그냥 안 돈다.
    pub needs_consent: Vec<Plugin>,
    /// 이 컴포넌트의 `scope` 가 아니라 건너뛴 것(이름만).
    pub out_of_scope: Vec<String>,
    /// 읽거나 검증하다 실패한 것 — `(이름 또는 경로, 이유)`.
    pub errors: Vec<(String, String)>,
}

impl Loaded {
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }
}

/// `.guild/plugins`.
pub fn plugins_dir(guild_root: &Path) -> PathBuf {
    guild_root.join(".guild").join("plugins")
}

/// 이 컴포넌트에서 돌릴 것들을 읽는다.
///
/// 폴더가 없으면 빈 결과 — 플러그인을 안 쓰는 길드가 대부분이고, 그 경우
/// 비용이 0 이어야 한다.
pub fn load_for(guild_root: &Path, scope: Scope) -> Loaded {
    load_scoped(guild_root, Some(scope))
}

/// scope 를 가리지 않고 전부 읽는다 — **동의를 관리하는 쪽**이 쓴다.
///
/// GUI 전용 플러그인의 허용을 CLI 에서 할 수 있어야 한다. scope 로 걸러 버리면
/// 그 플러그인은 목록에도 안 나오고 허용할 방법이 없다.
pub fn load_all(guild_root: &Path) -> Loaded {
    load_scoped(guild_root, None)
}

fn load_scoped(guild_root: &Path, scope: Option<Scope>) -> Loaded {
    let mut out = Loaded::default();
    let granted = consent::load(guild_root).unwrap_or_default();

    // DEV-399: 훑을 폴더 **한 목록** — 길드 폴더가 언제나 첫 항목이고, 그 뒤에 이 길드에서
    // 쓰기로 한 소스 플러그인들이 온다. 갈래를 둘로 나누지 않는 이유: 정의를 git 으로 나누는
    // 것이 이 설계의 축이라, 길드 폴더는 **등록 없이** 늘 읽혀야 한다.
    let mut dirs: Vec<(Option<String>, PathBuf)> = match std::fs::read_dir(plugins_dir(guild_root))
    {
        Ok(entries) => {
            let mut v: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            v.sort(); // 적재 순서를 파일시스템 순서에 맡기지 않는다(재현 가능하게).
            v.into_iter().map(|p| (None, p)).collect()
        }
        Err(_) => Vec::new(),
    };
    let (used, problems) = sources::used_dirs(guild_root);
    for (name, reason) in problems {
        out.errors.push((name, reason));
    }
    dirs.extend(used.into_iter().map(|(src, p)| (Some(src), p)));
    if dirs.is_empty() && out.errors.is_empty() {
        return out;
    }

    // DEV-383: 같은 `name` 이 둘이면 동의도 화면도 그 이름으로 구분하는데 어느
    // 쪽인지 알 수 없다. 프런트의 `{#each}` 키도 이름이라 화면이 통째로 깨졌다.
    // 폴더를 복사하고 이름을 안 고치는 건 흔한 실수다 — 적재에서 걸러 준다.
    let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();

    for (source, pdir) in dirs {
        let manifest = pdir.join(MANIFEST);
        let label = pdir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("?")
            .to_string();
        if !manifest.is_file() {
            // DEV-403: 옛 형식만 있는 폴더는 조용히 넘기지 않는다 — "왜 사라졌지" 가 된다.
            if pdir.join(OLD_MANIFEST).is_file() {
                out.errors.push((
                    label,
                    crate::tf!(
                        "플러그인 정의는 plugin.json 이 아니라 plugin.toml 입니다 — [[handlers]] 형식으로 적으세요",
                        "A plugin is defined in plugin.toml, not plugin.json — write it with [[handlers]]"
                    ),
                ));
            }
            continue; // 플러그인 폴더가 아니다 — 조용히 넘어간다.
        }
        match read_def(&manifest) {
            Err(e) => out.errors.push((label, e.to_string())),
            Ok(def) => {
                if let Some(sc) = scope
                    && !def.scope.contains(&sc)
                {
                    out.out_of_scope.push(def.name);
                    continue;
                }
                if !seen_names.insert(def.name.clone()) {
                    // DEV-399: 소스를 쓰면 길드 것과 이름이 겹치기 쉬워, 어느 경로인지까지 말한다.
                    out.errors.push((
                        label,
                        crate::tf!(
                            "`name` 이 겹칩니다: {} ({}) — 이름은 하나여야 합니다\
                             (동의도 화면도 이름으로 구분합니다).", "`name` is duplicated: {} ({}) — names must be unique (consent and screens tell plugins apart by name).",
                            def.name,
                            pdir.display()
                        ),
                    ));
                    continue;
                }
                let (compiled, script_src, imports) = match compile_script(&pdir, &def) {
                    Ok(c) => c,
                    Err(e) => {
                        // 스크립트가 깨졌으면 그 플러그인만 끈다 — 판단
                        // 계층이 없는 채로 돌면 안 보낼 것을 보내게 된다.
                        out.errors.push((label, e.to_string()));
                        continue;
                    }
                };
                // DEV-409: 이름·링크를 읽어 줄 길드. 소스에서 온 플러그인도 **쓰는 쪽 길드**를 본다.
                if let Some(s) = &compiled {
                    s.set_guild(guild_root);
                    if let Some(sc) = scope {
                        s.set_runtime(sc);
                    }
                }
                let plugin = Plugin {
                    def,
                    imports,
                    dir: pdir.clone(),
                    guild_root: guild_root.to_path_buf(),
                    compiled,
                    script_src,
                    folder: folder_fingerprint(&pdir),
                    source: source.clone(),
                    runtime: scope,
                };
                if consent::is_granted(&granted, &plugin) {
                    out.active.push(plugin);
                } else {
                    out.needs_consent.push(plugin);
                }
            }
        }
    }
    // DEV-469: 도는 것들 사이의 순서(`run_after` · `run_before`). 돌고 도는 순서의 경고는 화면 · `plugin check` 가
    // 따로 낸다([`order::cross_warnings`]) — 여기서는 읽은 순서로 둔다.
    let _ = order::plugin_order(&mut out.active);
    out
}

/// DEV-381: 플러그인 폴더 안의 **모든** 파일을 동의 지문용으로 읽는다.
///
/// 지문이 정의 파일 + 지정한 `.rhai` 하나만 보던 것이 구멍이었다. `run` 은
/// 폴더를 작업 디렉터리로 삼고 도는데, 옆에 있는 `hook.py` / `notify.sh` 는
/// git 으로 따라오는 **실행되는 코드**다. 그걸 갈아끼우면 동의를 다시 묻지
/// 않았다.
///
/// 텍스트는 원문 그대로 담는다 — 사용자가 무엇에 동의하는지 볼 수 있어야
/// 한다는 [`consent`] 의 판단을 그대로 잇는다. 크거나 UTF-8 이 아닌 파일은
/// 길이와 체크섬만 담는다(내용을 보여줄 수도, 통째로 저장할 수도 없다).
const FINGERPRINT_TEXT_LIMIT: usize = 64 * 1024;

pub fn folder_fingerprint(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort(); // 파일시스템 순서에 맡기지 않는다.
    for p in paths {
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name == MANIFEST {
            continue; // 정의는 따로 담는다.
        }
        if p.is_dir() {
            // 하위 폴더는 이름만 — 재귀까지 가면 지문이 끝없이 커진다.
            out.insert(format!("{name}/"), "<dir>".into());
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        let text = std::str::from_utf8(&bytes).ok();
        let value = match text {
            Some(t) if bytes.len() <= FINGERPRINT_TEXT_LIMIT => t.to_string(),
            _ => format!("<bin len={} sum={:016x}>", bytes.len(), checksum(&bytes)),
        };
        out.insert(name.to_string(), value);
    }
    out
}

/// FNV-1a 64. 암호학적 해시가 아니다 — **바뀐 걸 알아채기 위한 것**이고,
/// 그 목적에는 충분하며 의존성을 안 늘린다([[BUG-267]] 과 같은 판단).
fn checksum(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 정의 파일 이름.
pub const MANIFEST: &str = "plugin.toml";
/// 예전 정의 파일 — 있으면 옮기라고 알린다.
pub const OLD_MANIFEST: &str = "plugin.json";

/// `scripts` 를 읽어 한 공간으로 컴파일한다. 없으면 둘 다 `None`.
/// 원문도 함께 돌려준다 — 허용 화면이 보여 준다.
pub type Compiled = (
    Option<std::sync::Arc<script::Script>>,
    Option<String>,
    Vec<String>,
);
/// DEV-412: 길드를 거치지 않고 폴더 하나를 적재할 때(`plugin test <폴더>`) — 컴파일만.
pub fn compile_script_at(dir: &Path, def: &PluginDef) -> AppResult<Compiled> {
    compile_script(dir, def)
}

pub(crate) fn compile_script(dir: &Path, def: &PluginDef) -> AppResult<Compiled> {
    if def.scripts.is_empty() {
        return Ok((None, None, Vec::new()));
    }
    let mut sources: Vec<(String, String)> = Vec::new();
    for rel in &def.scripts {
        let path = dir.join(rel);
        let src = std::fs::read_to_string(&path).map_err(|e| {
            AppError::BadRequest(crate::tf!(
                "{}: 스크립트 {} 를 읽지 못했습니다: {e}",
                "{}: could not read script {}: {e}",
                def.name,
                path.display()
            ))
        })?;
        // DEV-381: 스크립트도 git 으로 따라간다. 정의의 리터럴은 막으면서 `.rhai` 안의
        // 리터럴은 통과시키면 앞뒤가 안 맞는다.
        if looks_like_known_key(&src) {
            return Err(AppError::BadRequest(crate::tf!(
                "{}: 스크립트 {rel} 에 비밀값으로 보이는 리터럴이 있습니다. \
                 `.guild/plugins/` 는 git 에 커밋됩니다 — 값은 환경변수로 넘기세요.",
                "{}: script {rel} has a literal that looks like a secret. `.guild/plugins/` is committed to git — pass the value as an environment variable.",
                def.name
            )));
        }
        sources.push((rel.clone(), src));
    }
    // DEV-408: 불러오는 파일을 코어가 읽는다 — 폴더 밖도 된다. 경로는 **글자 그대로** 적어야
    // 한다(변수면 적재 때 무엇을 읽을지 알 수 없고, 허용 화면에도 못 보여 준다).
    let imports = collect_imports(dir, &sources)
        .map_err(|e| AppError::BadRequest(format!("{}: {e}", def.name)))?;
    let compiled = script::Script::compile_with_imports(&sources, &imports)
        .map_err(|e| AppError::BadRequest(format!("{}: {e}", def.name)))?;
    // 줄이 부르는 함수가 정말 있나 — 없으면 적재 때 막는다(조용히 안 불리는 것보다 낫다).
    // 인자 수는 이벤트 하나 + `with` 의 수다.
    for (i, h) in def.handlers.iter().enumerate() {
        if let Some(f) = &h.call {
            let arity = h.call_arity();
            if !compiled.has_function(f, arity) {
                let params: Vec<&str> = std::iter::once("e")
                    .filter(|_| h.every.is_none())
                    .chain(h.with.iter().map(String::as_str))
                    .collect();
                return Err(AppError::BadRequest(crate::tf!(
                    "{}: {} 가 부르는 함수 `{f}` 가 스크립트에 없습니다 — `fn {f}({})` 처럼 인자 {arity}개를 \
                     받는 함수여야 합니다",
                    "{}: {} calls function `{f}`, which is not in the scripts — it must be a function taking {arity} arguments, like `fn {f}({})`",
                    def.name,
                    h.label(i),
                    params.join(", ")
                )));
            }
        }
    }
    let shown = if sources.len() == 1 {
        sources[0].1.clone()
    } else {
        sources
            .iter()
            .map(|(rel, src)| format!("// ── {rel} ──\n{src}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok((
        Some(std::sync::Arc::new(compiled)),
        Some(shown),
        imports.iter().map(|(p, _)| p.clone()).collect(),
    ))
}

/// DEV-408: 스크립트가 불러오는 파일 목록 — 적힌 경로 그대로와 그 원문. 불러온 파일이 또
/// 불러오는 것까지 따라간다(깊이 상한 8, 같은 파일은 한 번).
pub fn collect_imports(
    dir: &Path,
    sources: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut queue: Vec<(String, String)> = sources.to_vec();
    let mut depth = 0;
    while !queue.is_empty() {
        depth += 1;
        if depth > 8 {
            return Err(crate::tf!(
                "불러오는 스크립트가 너무 깊습니다(8단계까지)",
                "imported scripts are nested too deep (up to 8 levels)"
            ));
        }
        let mut next = Vec::new();
        for (from, src) in &queue {
            for path in import_paths(src, from)? {
                if out.iter().any(|(p, _)| *p == path) {
                    continue;
                }
                let full = resolve_import(dir, &path)?;
                let text = std::fs::read_to_string(&full).map_err(|e| {
                    crate::tf!(
                        "불러올 스크립트를 읽지 못했습니다 {}: {e}",
                        "could not read imported script {}: {e}",
                        full.display()
                    )
                })?;
                // 비밀값은 여기도 막는다 — 불러온 파일도 결국 도는 코드다.
                if looks_like_known_key(&text) {
                    return Err(crate::tf!(
                        "불러온 스크립트 {path} 에 비밀값으로 보이는 리터럴이 있습니다",
                        "imported script {path} has a literal that looks like a secret"
                    ));
                }
                out.push((path.clone(), text.clone()));
                next.push((path, text));
            }
        }
        queue = next;
    }
    Ok(out)
}

/// 원문에서 `import "경로"` 의 경로들. 글자가 아닌 것은 거절한다.
///
/// 주석 안의 `import` 까지 세는 것은 넉넉한 쪽의 실수다 — 있지도 않은 파일을 찾다 적재가
/// 멈추면 이유가 분명하다. 반대(못 보고 지나치기)는 조용히 안 도는 쪽이라 더 나쁘다.
fn import_paths(src: &str, from: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    while let Some(rel) = src[i..].find("import") {
        let at = i + rel;
        i = at + "import".len();
        // 낱말이어야 한다 — `reimport` 나 `important` 는 아니다.
        let before_ok = at == 0 || !bytes[at - 1].is_ascii_alphanumeric() && bytes[at - 1] != b'_';
        let after = src[i..].trim_start();
        if !before_ok || after.len() == src[i..].len() {
            continue; // 뒤에 공백이 없으면 낱말이 아니다.
        }
        match after.strip_prefix('"').and_then(|r| r.split_once('"')) {
            Some((path, _)) if !path.trim().is_empty() => out.push(path.to_string()),
            _ => {
                let shown: String = after.chars().take(40).collect();
                return Err(crate::tf!(
                    "{from}: `import` 의 경로는 글자 그대로 적어야 합니다 (받은 것: {shown})",
                    "{from}: the `import` path must be written literally (got: {shown})"
                ));
            }
        }
    }
    Ok(out)
}

/// 불러올 경로를 실제 파일로. 플러그인 폴더 기준 상대 경로이거나 절대 경로다 — **폴더 밖도
/// 된다**(admin 결정). 대신 허용 화면이 목록을 보여 주고, 처음 한 번만 허락받는다.
fn resolve_import(dir: &Path, path: &str) -> Result<PathBuf, String> {
    let p = Path::new(path);
    let full = if p.is_absolute() {
        p.to_path_buf()
    } else {
        dir.join(p)
    };
    if full.extension().and_then(|e| e.to_str()) != Some("rhai") {
        return Err(crate::tf!(
            "불러올 수 있는 것은 `.rhai` 파일뿐입니다: {path}",
            "only `.rhai` files can be imported: {path}"
        ));
    }
    if !full.is_file() {
        return Err(crate::tf!(
            "불러올 스크립트가 없습니다: {}",
            "no such script to import: {}",
            full.display()
        ));
    }
    Ok(full)
}

/// 파일 하나를 읽고 **검증까지** 한다. 검증에 걸리면 적재하지 않는다.
pub fn read_def(manifest: &Path) -> AppResult<PluginDef> {
    let raw = std::fs::read_to_string(manifest).map_err(|e| {
        AppError::BadRequest(crate::tf!(
            "{MANIFEST} 읽기 실패: {e}",
            "could not read {MANIFEST}: {e}"
        ))
    })?;
    parse_def(&raw)
}

/// 정의를 파일과 같은 TOML 로 — 허용 전에 "무엇에 동의하는지" 보여 줄 때.
pub fn def_to_toml(def: &PluginDef) -> String {
    toml::to_string_pretty(def).unwrap_or_else(|e| {
        crate::tf!(
            "# TOML 로 옮기지 못했습니다: {e}",
            "# could not convert to TOML: {e}"
        )
    })
}

/// 정의 원문을 읽고 검증한다.
pub fn parse_def(raw: &str) -> AppResult<PluginDef> {
    let mut def: PluginDef = toml::from_str(raw).map_err(|e| {
        AppError::BadRequest(crate::tf!(
            "{MANIFEST} 형식 오류: {e}",
            "{MANIFEST} format error: {e}"
        ))
    })?;
    normalize(&mut def);
    // DEV-415: 묶음의 조건 · 데이터를 줄마다 합친다 — 그 뒤의 검증은 합친 줄을 본다.
    groups::expand(&mut def)?;
    validate(&def)?;
    Ok(def)
}

/// REQ-020: 설명 길이 상한. 설정 화면의 한 줄짜리 목록에 그대로 그려지고
/// 동의 지문에도 들어간다 — 상한이 없으면 목록에 문단이 들어오고 지문 파일이
/// 정의 하나로 부푼다. 긴 설명은 플러그인 폴더의 README 자리다.
pub const MAX_DESCRIPTION_CHARS: usize = 500;

/// 읽은 직후의 정규화. **검증 전에** 돈다.
///
/// REQ-020: 공백뿐인 설명을 없는 것으로 만든다. 지문에서는 `""` 와 "없음" 이
/// 다른 값이라, 화면에는 똑같이 아무것도 안 보이는 두 상태가 동의를 다시
/// 묻게 만든다. 앞뒤 공백도 여기서 턴다 — 화면과 지문이 같은 문자열을 본다.
fn normalize(def: &mut PluginDef) {
    if let Some(d) = def.description.take() {
        let trimmed = d.trim();
        if !trimmed.is_empty() {
            def.description = Some(trimmed.to_string());
        }
    }
}

/// 적재 전 검사.
///
/// **여기서 막지 못하면 나중에 못 막는다** — 특히 비밀값은 한 번 커밋되면
/// 이력에 남는다.
pub fn validate(def: &PluginDef) -> AppResult<()> {
    if def.name.trim().is_empty() {
        return Err(AppError::BadRequest(crate::tf!(
            "plugin.toml: name 이 비어 있습니다",
            "plugin.toml: name is empty"
        )));
    }
    // BUG-279: `name` 은 동의 파일의 키이자 데이터 폴더 이름이다. 경로 조각이
    // 될 수 없는 값을 적재 때 막는다 — 정의는 git 으로 남의 기계에 간다.
    if def.name.contains(['/', '\\']) || def.name.trim_matches('.').is_empty() {
        return Err(AppError::BadRequest(crate::tf!(
            "plugin.toml: `name` 에 경로 구분자나 점만 쓸 수 없습니다 (받은 값: {})",
            "plugin.toml: `name` cannot contain path separators or be only dots (got: {})",
            def.name
        )));
    }
    // REQ-020: 문자 수로 센다 — 바이트로 세면 한글 설명이 영어의 3분의 1 길이
    // 에서 막힌다.
    if let Some(d) = def.description.as_deref() {
        let n = d.chars().count();
        if n > MAX_DESCRIPTION_CHARS {
            return Err(AppError::BadRequest(crate::tf!(
                "{}: `description` 이 너무 깁니다 ({n}자, 최대 {MAX_DESCRIPTION_CHARS}자) — \
                 관리 → 플러그인 의 한 줄 설명 자리입니다. 긴 설명은 플러그인 폴더의 \
                 README 에 두세요.",
                "{}: `description` is too long ({n} chars, max {MAX_DESCRIPTION_CHARS}) — it is the one-line summary in Admin → Plugins. Put longer text in the plugin folder's README.",
                def.name
            )));
        }
    }
    if def.scope.is_empty() {
        return Err(AppError::BadRequest(crate::tf!(
            "{}: `scope` 가 비어 있습니다 — cli / gui / server 중 어디서 돌릴지 \
             명시해야 합니다(기본값을 두지 않는 이유는 놀라지 않기 위해서입니다)",
            "{}: `scope` is empty — say where it runs: cli / gui / server (there is no default, so nothing runs by surprise)",
            def.name
        )));
    }
    validate_handlers(def)?;
    validate_inputs(def)?;
    // DEV-469: 플러그인끼리의 순서 — 자기 자신은 가리킬 수 없다(없는 이름은 적재 때 넘어간다).
    for other in def.run_after.iter().chain(&def.run_before) {
        if other.trim().is_empty() || *other == def.name {
            return Err(AppError::BadRequest(crate::tf!(
                "{}: `run_after` · `run_before` 에는 **다른** 플러그인의 `name` 을 적습니다 (받은 값: {other:?})",
                "{}: `run_after` / `run_before` take the `name` of **another** plugin (got: {other:?})",
                def.name
            )));
        }
    }
    // 스크립트 경로는 플러그인 폴더 안이어야 한다. `../../..` 를 적으면
    // 정의만으로 임의 파일을 컴파일 대상으로 지정할 수 있게 된다.
    // (폴더 밖 코드를 쓰는 길은 스크립트 안의 `import` 다 — [[DEV-408]].)
    for rel in &def.scripts {
        if !is_inside_rel(rel) {
            return Err(AppError::BadRequest(crate::tf!(
                "{}: `scripts` 는 플러그인 폴더 안의 상대 경로여야 합니다 (받은 값: {rel})",
                "{}: `scripts` must be relative paths inside the plugin folder (got: {rel})",
                def.name
            )));
        }
    }
    check_no_literal_secret(def)?;
    Ok(())
}

/// BUG-346: `rel` 이 플러그인 폴더 **안**의 상대 경로인가 — **어느 OS 의 모양이든** 같은 답을 낸다. 길드는 git 으로
/// 맥 · 윈도우를 오가므로 지금 OS 의 규칙만 보면 다른 OS 에서 샌다(윈도우에서 `/etc/passwd` 는 드라이브가 없어 절대
/// 경로가 아니라 통과했고, 폴더에 붙이면 `C:\etc\passwd` 가 됐다).
///
/// 막는 것: 빈 값, `/` · `\` 로 시작(루트 · UNC), `:`(드라이브 `C:` · 대체 스트림), `/` 나 `\` 로 나눈 조각 중 `..`.
fn is_inside_rel(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with(['/', '\\'])
        && !rel.contains(':')
        && !rel.split(['/', '\\']).any(|seg| seg == "..")
}

/// DEV-406: 정의가 밝힐 수 있는 권한 — 스크립트가 길드에 시키는 일과 길드를 읽는 일.
pub const PERMISSIONS: &[&str] = &["notify", "backup", "query", "ask"];

/// DEV-403: 줄마다 "언제" 하나, "무엇" 하나. 가리키는 것이 다 있어야 한다.
fn validate_handlers(def: &PluginDef) -> AppResult<()> {
    use crate::events::Phase;
    use crate::events::names as ev;
    let bad = |m: String| Err(AppError::BadRequest(format!("{}: {m}", def.name)));
    if def.handlers.is_empty() {
        return bad(crate::tf!(
            "`[[handlers]]` 가 없습니다 — 언제 무엇을 할지 한 줄 이상 적으세요",
            "no `[[handlers]]` — add at least one line saying when to do what"
        ));
    }
    for name in def.actions.keys() {
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return bad(crate::tf!(
                "`actions` 의 이름은 영숫자·`_`·`-` 만 됩니다 (받은 값: {name})",
                "`actions` names may only use letters, digits, `_` and `-` (got: {name})"
            ));
        }
    }
    // DEV-406: 권한 이름은 아는 것만.
    for p in &def.permissions {
        if !PERMISSIONS.contains(&p.as_str()) {
            return bad(crate::tf!(
                "`permissions` 의 `{p}` 는 없는 권한입니다. 쓸 수 있는 것: {}",
                "`permissions` has `{p}`, which is not a permission. Available: {}",
                PERMISSIONS.join(", ")
            ));
        }
    }
    let mut ids = std::collections::HashSet::new();
    for (i, h) in def.handlers.iter().enumerate() {
        let who = h.label(i);
        if let Some(id) = &h.id {
            if id.trim().is_empty() {
                return bad(crate::tf!(
                    "{}번째 줄의 `id` 가 비어 있습니다",
                    "line {} has an empty `id`",
                    i + 1
                ));
            }
            if !ids.insert(id.clone()) {
                return bad(crate::tf!(
                    "줄 이름 `{id}` 가 겹칩니다",
                    "line name `{id}` is duplicated"
                ));
            }
        }
        let phase = h.phase();
        // DEV-458: 시간마다 도는 줄은 자기 검사를 따로 한다 — 이벤트 · 조건 · 연결 데이터가 없다.
        let scheduled = h.every.is_some();
        if scheduled && let Err(m) = schedule::validate_line(h) {
            return bad(format!("{who}: {m}"));
        }
        match (h.pre.is_empty(), h.post.is_empty()) {
            _ if scheduled => {}
            (true, true) => {
                return bad(crate::tf!(
                    "{who}: 언제 부를지가 없습니다 — `post`(바뀐 뒤) 나 `pre`(바뀌기 전) 에 이벤트를 적거나, `every` 로 시간마다 돌리세요",
                    "{who}: no trigger — put an event in `post` (after the change) or `pre` (before the change), or run it on a schedule with `every`"
                ));
            }
            (false, false) => {
                return bad(crate::tf!(
                    "{who}: `pre` 와 `post` 를 한 줄에 같이 쓸 수 없습니다 — 줄을 나누세요",
                    "{who}: `pre` and `post` cannot be on the same line — split it"
                ));
            }
            _ => {}
        }
        match (&h.call, &h.action) {
            (None, None) => {
                return bad(crate::tf!(
                    "{who}: 무엇을 할지가 없습니다 — `call`(스크립트 함수) 이나 `action` 을 적으세요",
                    "{who}: nothing to do — set `call` (a script function) or `action`"
                ));
            }
            (Some(_), Some(_)) => {
                return bad(crate::tf!(
                    "{who}: `call` 과 `action` 을 한 줄에 같이 쓸 수 없습니다 — 줄을 나누세요",
                    "{who}: `call` and `action` cannot be on the same line — split it"
                ));
            }
            (Some(f), None) => {
                if f.trim().is_empty() {
                    return bad(crate::tf!(
                        "{who}: `call` 이 비어 있습니다",
                        "{who}: `call` is empty"
                    ));
                }
                if def.scripts.is_empty() {
                    return bad(crate::tf!(
                        "{who}: 함수 `{f}` 를 부르는데 `scripts` 가 없습니다",
                        "{who}: calls function `{f}` but there are no `scripts`"
                    ));
                }
            }
            (None, Some(ActionRef::Named(n))) => {
                if !def.actions.contains_key(n) {
                    return bad(crate::tf!(
                        "{who}: `[actions]` 에 `{n}` 이 없습니다",
                        "{who}: `[actions]` has no `{n}`"
                    ));
                }
            }
            (None, Some(ActionRef::Inline(_))) => {}
        }
        // DEV-469: 댓글 명령은 댓글이 달릴 때만 뜻이 있다.
        if let Some(c) = &h.command {
            if c.trim().is_empty() {
                return bad(crate::tf!(
                    "{who}: `command` 가 비어 있습니다",
                    "{who}: `command` is empty"
                ));
            }
            if scheduled || h.patterns().iter().any(|p| p != ev::COMMENT_ADDED) {
                return bad(crate::tf!(
                    "{who}: `command` 는 `comment.added` 만 보는 줄에 씁니다",
                    "{who}: `command` is only for lines that watch `comment.added` alone"
                ));
            }
        }
        // 나머지(기다리기 · 조건 · 연결 데이터 · 이벤트 이름)는 이벤트에 걸리는 줄의 것이다.
        if scheduled {
            continue;
        }
        // DEV-407: 기다리기와 막기 정책은 단계가 정한다.
        if h.wait && phase == Phase::Pre {
            return bad(crate::tf!(
                "{who}: `pre` 줄은 원래 기다립니다 — `wait` 는 `post` 줄에 씁니다",
                "{who}: `pre` lines always wait — `wait` is for `post` lines"
            ));
        }
        for (what, p) in [("on_timeout", h.on_timeout), ("on_error", h.on_error)] {
            if p == Some(Policy::Block) && phase != Phase::Pre {
                return bad(crate::tf!(
                    "{who}: `{what} = \"block\"` 은 `pre` 줄에서만 됩니다 — 바뀐 뒤에는 막을 것이 없습니다",
                    "{who}: `{what} = \"block\"` only works on `pre` lines — after the change there is nothing to block"
                ));
            }
        }
        // REQ-025: 조건의 경로와 값 모양.
        when::validate(&h.when, &h.with, h.patterns(), h.phase(), &who)?;
        // DEV-405: 받을 데이터는 걸리는 이벤트의 대상이 정한다. 틀리면 쓸 수 있는 것을 알려 준다.
        if !h.with.is_empty() {
            let can = related::available_for(h.patterns(), h.phase());
            let mut seen = std::collections::HashSet::new();
            for w in &h.with {
                if !seen.insert(w) {
                    return bad(crate::tf!(
                        "{who}: `with` 에 `{w}` 가 두 번 있습니다",
                        "{who}: `{w}` appears twice in `with`"
                    ));
                }
                if !can.contains(&w.as_str()) {
                    return bad(if can.is_empty() {
                        crate::tf!(
                            "{who}: `with` 의 `{w}` — 이 줄의 이벤트에는 받을 수 있는 연결 데이터가 없습니다",
                            "{who}: `with` has `{w}` — this line's events have no linked data to receive"
                        )
                    } else {
                        crate::tf!(
                            "{who}: `with` 의 `{w}` 는 이 줄의 이벤트에서 받을 수 없습니다. 받을 수 있는 것: {}",
                            "{who}: `with` has `{w}`, which this line's events cannot receive. Available: {}",
                            can.join(", ")
                        )
                    });
                }
            }
        }
        // 아무 이벤트와도 안 맞는 패턴은 오타일 가능성이 높다. 조용히 안 도는 것보다
        // 적재 때 알려주는 편이 낫다.
        for pat in h.patterns() {
            let full = match phase {
                Phase::Pre => format!("pre:{pat}"),
                Phase::Post => pat.clone(),
            };
            let candidates: &[&str] = match phase {
                Phase::Pre => ev::PRE_CAPABLE,
                Phase::Post => ev::ALL,
            };
            // DEV-489: 들어감 · 커스텀(`custom.이름` · `custom.*`)도 있는 이벤트다 — 커스텀은 미리 알 수 없다.
            let quiet = phase == Phase::Post
                && (ev::is_quiet_pattern(pat)
                    || ev::LIFECYCLE.iter().any(|n| ev::matches(pat, n, phase)));
            if !quiet && !candidates.iter().any(|n| ev::matches(&full, n, phase)) {
                if phase == Phase::Pre
                    && (ev::is_quiet_pattern(pat)
                        || ev::LIFECYCLE
                            .iter()
                            .any(|n| ev::matches(pat, n, Phase::Post)))
                {
                    return bad(crate::tf!(
                        "{who}: `{pat}` 은 바뀐 일이 아니라 바뀌기 전(pre) 단계가 없습니다 — `post` 에 적으세요",
                        "{who}: `{pat}` is not a change, so it has no before-change (pre) stage — put it in `post`"
                    ));
                }
                if phase == Phase::Pre && ev::ALL.iter().any(|n| ev::matches(pat, n, Phase::Post)) {
                    // DEV-381: 이름은 맞는데 그 이벤트가 바뀌기 전 단계를 안 내는 경우.
                    return bad(crate::tf!(
                        "{who}: `{pat}` 은 바뀌기 전(pre) 단계를 내지 않습니다. 지금 pre 가 있는 것: {}",
                        "{who}: `{pat}` has no before-change (pre) stage. Events with pre: {}",
                        ev::PRE_CAPABLE.join(", ")
                    ));
                }
                return bad(crate::tf!(
                    "{who}: `{pat}` 는 어떤 이벤트와도 맞지 않습니다 — `openguild event list` 로 이름을 확인하세요",
                    "{who}: `{pat}` matches no event — check the names with `openguild event list`"
                ));
            }
        }
    }
    // DEV-414: 순서 — 없는 줄 · 자기 자신 · 도는 자리가 다른 줄 · 돌고 도는 순서는 적재 때 막는다.
    if let Err(m) = order::run_order(def) {
        return bad(m);
    }
    Ok(())
}

/// REQ-021: 입력 개수·길이 상한. 화면에 그대로 그려지고 동의 지문에도 들어간다.
pub const MAX_INPUTS: usize = 32;
pub const MAX_INPUT_OPTIONS: usize = 64;

/// REQ-021: `inputs` 검사.
///
/// 여기서 막지 못하면 **화면에서 드러난다** — 선택지 없는 선택상자, 저장할 수
/// 없는 기본값, 어느 칸에 넣어야 할지 모를 중복 키. 전부 적재 때 알 수 있는
/// 것들이다.
fn validate_inputs(def: &PluginDef) -> AppResult<()> {
    if def.inputs.len() > MAX_INPUTS {
        return Err(AppError::BadRequest(crate::tf!(
            "{}: `inputs` 가 너무 많습니다 ({}개, 최대 {MAX_INPUTS}개)",
            "{}: too many `inputs` ({}, max {MAX_INPUTS})",
            def.name,
            def.inputs.len()
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for i in &def.inputs {
        if i.key.trim().is_empty() {
            return Err(AppError::BadRequest(crate::tf!(
                "{}: `inputs` 의 `key` 가 비어 있습니다",
                "{}: an `inputs` `key` is empty",
                def.name
            )));
        }
        // 값 저장소의 키이자 `${...}` 안에 들어가는 이름이다. 아무 문자나
        // 받으면 `${A}B` 와 `${A}` + `B` 를 가를 수 없다.
        if !i
            .key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(AppError::BadRequest(crate::tf!(
                "{}: `inputs` 의 `key` 는 영숫자·`_`·`-` 만 됩니다 (받은 값: {})",
                "{}: `inputs` `key` may only use letters, digits, `_` and `-` (got: {})",
                def.name,
                i.key
            )));
        }
        if !seen.insert(&i.key) {
            return Err(AppError::BadRequest(crate::tf!(
                "{}: `inputs` 의 `key` 가 겹칩니다: {} — 화면도 저장소도 이 \
                 이름으로 구분합니다",
                "{}: `inputs` `key` is duplicated: {} — screens and storage tell values apart by this name",
                def.name,
                i.key
            )));
        }
        if let Some(h) = &i.help
            && h.chars().count() > MAX_DESCRIPTION_CHARS
        {
            return Err(AppError::BadRequest(crate::tf!(
                "{}: `{}` 의 `help` 가 너무 깁니다 (최대 {MAX_DESCRIPTION_CHARS}자)",
                "{}: `help` of `{}` is too long (max {MAX_DESCRIPTION_CHARS} chars)",
                def.name,
                i.key
            )));
        }
        match i.input_type {
            InputType::Select => {
                if i.options.is_empty() {
                    return Err(AppError::BadRequest(crate::tf!(
                        "{}: `{}` 은 select 인데 `options` 가 비어 있습니다 — \
                         고를 것이 없는 선택상자가 됩니다",
                        "{}: `{}` is a select but `options` is empty — it would be a dropdown with nothing to pick",
                        def.name,
                        i.key
                    )));
                }
                if i.options.len() > MAX_INPUT_OPTIONS {
                    return Err(AppError::BadRequest(crate::tf!(
                        "{}: `{}` 의 `options` 가 너무 많습니다 (최대 {MAX_INPUT_OPTIONS}개)",
                        "{}: `{}` has too many `options` (max {MAX_INPUT_OPTIONS})",
                        def.name,
                        i.key
                    )));
                }
                // 기본값이 목록에 없으면 화면이 아무것도 안 고른 채로 뜬다.
                if let Some(d) = i.default.as_ref().and_then(|v| v.as_str())
                    && !i.options.iter().any(|o| o.value == d)
                {
                    return Err(AppError::BadRequest(crate::tf!(
                        "{}: `{}` 의 `default`({d})가 `options` 에 없습니다",
                        "{}: `default` ({d}) of `{}` is not in `options`",
                        def.name,
                        i.key
                    )));
                }
            }
            // select 가 아닌데 선택지를 적었으면 type 을 빠뜨린 것이다.
            _ if !i.options.is_empty() => {
                return Err(AppError::BadRequest(crate::tf!(
                    "{}: `{}` 에 `options` 가 있는데 type 이 select 가 아닙니다",
                    "{}: `{}` has `options` but its type is not select",
                    def.name,
                    i.key
                )));
            }
            InputType::Checkbox if matches!(&i.default, Some(v) if !v.is_boolean()) => {
                return Err(AppError::BadRequest(crate::tf!(
                    "{}: `{}` 은 checkbox 인데 `default` 가 true/false 가 아닙니다",
                    "{}: `{}` is a checkbox but `default` is not true/false",
                    def.name,
                    i.key
                )));
            }
            InputType::Number if matches!(&i.default, Some(v) if !v.is_number()) => {
                return Err(AppError::BadRequest(crate::tf!(
                    "{}: `{}` 은 number 인데 `default` 가 숫자가 아닙니다",
                    "{}: `{}` is a number but `default` is not a number",
                    def.name,
                    i.key
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

/// 비밀값처럼 보이는 리터럴 거부(admin 확정).
///
/// `.guild/plugins/` 는 **git 에 커밋된다.** API 키를 적으면 이력에 남고,
/// 경고만 해서는 무시된다. 환경변수 참조(`${OPENAI_API_KEY}`)만 허용한다.
///
/// 판정은 **보수적으로** 한다 — 넓게 잡으면 멀쩡한 값이 막힌다. 두 갈래만 본다:
/// 1. 필드 이름이 비밀을 뜻하는데(authorization, api-key, token …) 값이
///    환경변수 참조가 아닌 경우.
/// 2. 어디에 있든 **알려진 키 접두사**(`sk-`, `ghp_`, `xox…`)로 시작하는 값.
fn check_no_literal_secret(def: &PluginDef) -> AppResult<()> {
    let reject = |what: &str| -> AppError {
        AppError::BadRequest(crate::tf!(
            "{}: {what} 에 비밀값으로 보이는 리터럴이 있습니다. \
             `.guild/plugins/` 는 git 에 커밋되므로 키를 그대로 적으면 이력에 남습니다 — \
             `${{ENV_VAR}}` 형태의 환경변수 참조를 쓰세요.",
            "{}: {what} has a literal that looks like a secret. `.guild/plugins/` is committed to git, so a key written here stays in history — use an environment variable reference like `${{ENV_VAR}}`.",
            def.name
        ))
    };
    let mut strings: Vec<(String, &String)> = Vec::new();
    for (at, action) in def.all_actions() {
        match action {
            Action::Post { url, headers, .. } => {
                strings.push((format!("{at}.url"), url));
                strings.extend(
                    headers
                        .iter()
                        .map(|(k, val)| (format!("{at}.headers.{k}"), val)),
                );
            }
            Action::Run {
                command, args, os, ..
            } => {
                strings.push((format!("{at}.command"), command));
                strings.extend(
                    args.iter()
                        .enumerate()
                        .map(|(i, a)| (format!("{at}.args[{i}]"), a)),
                );
                for (k, c) in os.all() {
                    strings.push((format!("{at}.{k}.command"), &c.command));
                    strings.extend(
                        c.args
                            .iter()
                            .enumerate()
                            .map(|(i, a)| (format!("{at}.{k}.args[{i}]"), a)),
                    );
                }
            }
        }
    }
    // REQ-020: 설명도 git 에 커밋되는 자유 텍스트다. 다른 필드는 막으면서
    // 여기만 열어 두면 토큰을 적을 자리를 하나 만들어 주는 셈이다. 필드 이름이
    // 비밀을 뜻하지는 않으므로 `looks_like_known_key` 쪽만 걸린다.
    for (field, value) in &strings {
        if looks_like_known_key(value) {
            return Err(reject(field));
        }
        // 이름 붙인 동작의 이름(`at`)은 사용자가 짓는 말이라 비밀 판정에서 뺀다 — `token-sync`
        // 라는 동작의 url 이 "비밀" 로 몰리면 안 된다. 칸 이름(마지막 조각)만 본다.
        let leaf = field.rsplit('.').next().unwrap_or(field);
        let key = if field.contains(".headers.") {
            leaf
        } else {
            ""
        };
        if field_name_means_secret(key) && !is_env_ref(value) {
            return Err(reject(field));
        }
    }

    // ── 산문에는 **접두사 검사만** 건다 ──
    //
    // REQ-021: 사람에게 보여주는 글이라 "이름이 비밀을 뜻하면 값도 비밀" 규칙을
    // 걸면 안 된다. `inputs.TELEGRAM_BOT_TOKEN.help` 는 필드 이름에 token 이
    // 들어가므로, "봇 토큰은 @BotFather 에게 받습니다" 라는 **안내문이** 통째로
    // 거부된다. 실제로 예제를 쓰다 밟았다 — [[DEV-380]] 에서 `task-runner` 가
    // `sk-` 를 품어 거부되던 것과 같은 계열의 오탐이다.
    //
    // 진짜로 막아야 할 것은 "예시랍시고 진짜 토큰을 적는" 경우이고, 그건
    // 접두사 검사가 잡는다.
    let mut prose: Vec<(String, &String)> = Vec::new();
    if let Some(d) = def.description.as_ref() {
        prose.push(("description".into(), d));
    }
    for i in &def.inputs {
        if let Some(h) = &i.help {
            prose.push((format!("inputs.{}.help", i.key), h));
        }
        if let Some(l) = &i.label {
            prose.push((format!("inputs.{}.label", i.key), l));
        }
    }
    for (field, value) in &prose {
        if looks_like_known_key(value) {
            return Err(reject(field));
        }
    }
    // 기본값은 "일단 내 토큰을 default 로" 가 그대로 커밋되는 자리다.
    for i in &def.inputs {
        if let Some(d) = i.default.as_ref().and_then(|v| v.as_str())
            && looks_like_known_key(d)
        {
            return Err(reject(&format!("inputs.{}.default", i.key)));
        }
    }
    Ok(())
}

fn field_name_means_secret(field: &str) -> bool {
    let f = field.to_ascii_lowercase();
    [
        "authorization",
        "api-key",
        "api_key",
        "apikey",
        "token",
        "secret",
        "password",
    ]
    .iter()
    .any(|k| f.contains(k))
}

/// 값 전체가 환경변수 참조인가 — `${VAR}` 하나, 또는 접두사 + 참조
/// (`Bearer ${OPENAI_API_KEY}`).
fn is_env_ref(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return true; // 빈 값은 비밀이 아니다.
    }
    // `${...}` 를 걷어낸 나머지에 영숫자 덩어리가 남으면 리터럴이 섞인 것이다.
    //
    // DEV-381: 예전엔 길이 검사(`stripped.len() > 8`)가 `any` **안**에 있었다.
    // 그건 문자마다 같은 값이라, 나머지가 8자 이하이면 `any` 가 통째로 false 가
    // 되어 `!false = true` — `Authorization: "Pa55word"` 같은 **짧은 비밀번호가
    // 환경변수 참조로 통과**했다. 길이로 봐주지 않는다.
    let rest = strip_env_refs(v);
    let rest = rest.trim();
    if rest.is_empty() || !rest.chars().any(|c| c.is_ascii_alphanumeric()) {
        return true;
    }
    // 인증 스킴 단어 하나만 남는 것은 정상이다 — `Bearer ${TOKEN}`.
    matches!(
        rest.to_ascii_lowercase().as_str(),
        "bearer" | "basic" | "token"
    )
}

fn strip_env_refs(v: &str) -> String {
    let mut out = String::new();
    let bytes: Vec<char> = v.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '$'
            && i + 1 < bytes.len()
            && bytes[i + 1] == '{'
            && let Some(close) = bytes[i..].iter().position(|c| *c == '}')
        {
            i += close + 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// 알려진 키 접두사. 여기 없다고 안전한 것은 아니지만, **확실한 것만** 잡는다.
fn looks_like_known_key(value: &str) -> bool {
    let v = value.trim();
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_live_",
        "sk_test_",
        "ghp_",
        "gho_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "AKIA",
    ];
    // DEV-380: `contains` 는 `sk-` 가 영어 단어 꼬리에 흔해서 오탐이 난다 —
    // `task-runner`, `desk-notify`, `risk-eval` 이 전부 "비밀값" 으로 적재
    // 거부됐다(실측). 토큰 시작에서만 본다.
    PREFIXES.iter().any(|p| {
        v.match_indices(p)
            .any(|(i, _)| i == 0 || !v.as_bytes()[i - 1].is_ascii_alphanumeric())
    })
}

/// `${VAR}` 를 실제 값으로. 없는 변수는 **빈 문자열이 아니라 오류** —
/// 조용히 인증 없이 요청을 보내면 원인을 찾기 어렵다.
pub fn expand_env(value: &str) -> AppResult<String> {
    expand_env_with(value, &BTreeMap::new())
}

/// BUG-279: `extra` 를 프로세스 환경변수보다 **먼저** 본다.
///
/// `run` 의 작업 디렉터리가 데이터 폴더로 바뀌면서 코드 폴더를 가리킬 수단이
/// 필요해졌다. 자식에게 `OPENGUILD_PLUGIN_DIR` 를 넘기지만, 그건 **자식의**
/// 환경이라 `args` 안의 `${OPENGUILD_PLUGIN_DIR}` 는 못 푼다 — 확장은 부모가
/// 하기 때문이다. 그대로 두면 "환경변수가 설정되지 않았습니다" 로 죽는다.
///
/// 그래서 같은 이름을 확장 쪽에도 심는다. `sh -c` 를 거치지 않는 명령
/// (`python ${OPENGUILD_PLUGIN_DIR}/hook.py`)도 옆 파일을 부를 수 있다.
pub fn expand_env_with(value: &str, extra: &BTreeMap<String, String>) -> AppResult<String> {
    let mut out = String::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$'
            && i + 1 < chars.len()
            && chars[i + 1] == '{'
            && let Some(rel) = chars[i..].iter().position(|c| *c == '}')
        {
            let name: String = chars[i + 2..i + rel].iter().collect();
            let got = match extra.get(&name) {
                Some(v) => v.clone(),
                None => std::env::var(&name).map_err(|_| {
                    AppError::BadRequest(crate::tf!(
                        "환경변수 {name} 가 설정되지 않았습니다",
                        "environment variable {name} is not set"
                    ))
                })?,
            };
            out.push_str(&got);
            i += rel + 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    Ok(out)
}
