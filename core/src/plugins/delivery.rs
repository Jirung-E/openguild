//! DEV-377: 이벤트를 **밖으로 내보낸다**. 코어가 소유하는 동작은 둘뿐이다.
//!
//! ```text
//! post   HTTP 로 보낸다
//! run    프로세스를 띄우고 stdin 으로 넘긴다
//! ```
//!
//! "밖으로 내보낸다" 의 최소 완전집합이다. slack/discord/email 같은 통합을
//! 코어에 쌓기 시작하면 끝없이 따라다녀야 한다 — 그건 사용자 프로그램 몫이고,
//! 여기 둘 중 하나로 닿는다.
//!
//! # HTTP 클라이언트는 코어가 갖는다
//!
//! 처음엔 컴포넌트가 주입하는 안도 있었다. 하지만 cli/gui/server 가 각자
//! 구현하면 같은 코드가 셋으로 갈라지고, gui 와 server 는 어차피 클라이언트를
//! 새로 들여야 한다. [`Delivery`](super::runtime::Delivery) 트레이트는 남겨
//! 둔다 — 테스트가 네트워크 없이 돌고, 나중에 다른 전송을 끼울 자리가 된다.
//!
//! # 여기서는 기다려도 된다
//!
//! 전달은 전용 스레드에서 돈다([[DEV-375]]) — mutation 경로는 이미 지나갔다.
//! 그래서 blocking 클라이언트를 쓴다(tokio 밖이라 오히려 이쪽이 맞다). 대신
//! **시한은 반드시 둔다** — 하나가 영원히 붙들면 뒤에 줄 선 것이 다 막힌다.

use super::runtime::Delivery;
use super::{Action, Plugin};
use crate::events::Event;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 죽은 자식을 거두러 오는 간격.
const REAP_TICK: Duration = Duration::from_millis(20);

/// BUG-336: 훅의 출력 중 **끝부분만** 남긴다 — 실패 이유는 대개 마지막 몇 줄에 있고, 빌드 로그 통째로는 아무에게도
/// 도움이 안 된다. 받는 쪽(문제 목록 · 오류 메시지)에 붙일 때 다시 줄 수로 자른다.
const TAIL_BYTES: usize = 4096;
/// 실패 메시지에 붙이는 줄 수.
const TAIL_LINES: usize = 8;
/// 자식이 끝난 뒤 출력을 마저 읽을 유예 — 훅이 남긴 백그라운드 프로그램이 출력 통로를 붙잡고 있으면 끝이 안 오므로
/// 오래 기다리지 않는다.
const TAIL_GRACE: Duration = Duration::from_millis(200);

/// BUG-336: 출력 통로 하나를 끝까지 읽으며 **마지막 [`TAIL_BYTES`] 만** 쥔다. 계속 읽어야 자식이 출력 통로가 가득 차
/// 멈추지 않는다. 다 읽으면(통로가 닫히면) `done` 을 켠다.
#[derive(Default)]
struct Tail {
    buf: std::sync::Mutex<std::collections::VecDeque<u8>>,
    done: std::sync::atomic::AtomicBool,
}

impl Tail {
    fn drain(self: std::sync::Arc<Self>, mut r: impl std::io::Read + Send + 'static) {
        let _ = std::thread::Builder::new()
            .name("openguild-plugin-output".into())
            .spawn(move || {
                let mut chunk = [0u8; 1024];
                while let Ok(n) = r.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut b) = self.buf.lock() {
                        b.extend(&chunk[..n]);
                        let over = b.len().saturating_sub(TAIL_BYTES);
                        b.drain(..over);
                    }
                }
                self.done.store(true, std::sync::atomic::Ordering::SeqCst);
            });
    }

    /// 마지막 몇 줄 — 빈 줄은 빼고, 앞뒤 공백은 다듬는다.
    fn lines(&self) -> Vec<String> {
        let bytes: Vec<u8> = self
            .buf
            .lock()
            .map(|b| b.iter().copied().collect())
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let all: Vec<String> = text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        all[all.len().saturating_sub(TAIL_LINES)..].to_vec()
    }
}

/// BUG-336: 자식의 출력 둘(stdout · stderr)을 모은다. 실패 메시지에는 **stderr 를 먼저**, 없으면 stdout 을 붙인다.
struct Output {
    out: std::sync::Arc<Tail>,
    err: std::sync::Arc<Tail>,
}

impl Output {
    fn capture(child: &mut std::process::Child) -> Self {
        let out = std::sync::Arc::new(Tail::default());
        let err = std::sync::Arc::new(Tail::default());
        if let Some(r) = child.stdout.take() {
            out.clone().drain(r);
        }
        if let Some(r) = child.stderr.take() {
            err.clone().drain(r);
        }
        Self { out, err }
    }

    /// 자식이 끝난 뒤 — 출력 통로가 닫힐 때까지 잠깐만 기다린다.
    fn settle(&self) {
        let until = Instant::now() + TAIL_GRACE;
        let done = |t: &Tail| t.done.load(std::sync::atomic::Ordering::SeqCst);
        while !(done(&self.out) && done(&self.err)) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// 실패 메시지 뒤에 붙일 것 — 아무 말도 없었으면 빈 문자열.
    fn suffix(&self) -> String {
        self.settle();
        let (label, lines) = match self.err.lines() {
            l if !l.is_empty() => ("stderr", l),
            _ => ("stdout", self.out.lines()),
        };
        if lines.is_empty() {
            return String::new();
        }
        let body: String = lines.iter().map(|l| format!("\n  {l}")).collect();
        crate::tf!(
            " — 마지막 출력({label}):{body}",
            " — last output ({label}):{body}"
        )
    }
}

/// 진짜로 내보내는 구현.
#[derive(Default)]
pub struct Outbound {
    /// 처음 `post` 를 만날 때 만든다 — `run` 만 쓰는 길드가 TLS 초기화 비용을
    /// 치를 이유가 없다.
    http: OnceLock<reqwest::blocking::Client>,
}

impl Outbound {
    pub fn new() -> Self {
        Self::default()
    }

    fn client(&self) -> &reqwest::blocking::Client {
        self.http.get_or_init(|| {
            reqwest::blocking::Client::builder()
                // 전체 시한은 요청마다 따로 건다. 여기서는 연결만 제한한다.
                .connect_timeout(Duration::from_secs(5))
                .build()
                .unwrap_or_default()
        })
    }
}

impl Delivery for Outbound {
    fn deliver(
        &self,
        plugin: &Plugin,
        action: &Action,
        event: &Event,
        body: &Value,
        values: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        // DEV-401: 이 플러그인이 일으키는 변경에 붙일 "누가 일으켰나" — 받은 목록 + 자기 이름.
        let next = event.origin.then(&plugin.def.name);
        match action {
            Action::Post { .. } => self.post(action, body, values, &next),
            Action::Run { .. } => {
                // BUG-294: 이 OS 에 적힌 명령이 있으면 그것.
                let (command, args) = action.run_command().expect("run 동작이다");
                run(plugin, command, args, action.timeout(), body, values, &next)
            }
        }
    }
}

impl Outbound {
    fn post(
        &self,
        action: &Action,
        body: &Value,
        values: &BTreeMap<String, String>,
        origin: &crate::events::origin::Origin,
    ) -> Result<(), String> {
        let Action::Post {
            url,
            headers,
            body_env,
            ..
        } = action
        else {
            return Err(crate::tf!("post 동작이 아닙니다", "not a post action"));
        };
        let timeout = action.timeout();
        // URL 과 헤더의 `${VAR}` 는 **보내기 직전에** 푼다. 정의에 리터럴을
        // 못 적게 해 둔 것([[DEV-375]])과 짝이다 — 값은 이 기계에만 있다.
        //
        // REQ-021: 설정 화면에서 넣은 값을 프로세스 환경변수보다 **먼저** 본다.
        let url = crate::plugins::expand_env_with(url, values).map_err(|e| e.to_string())?;
        let mut req = self.client().post(&url).timeout(timeout);
        for (k, v) in headers {
            let v = crate::plugins::expand_env_with(v, values)
                .map_err(|e| crate::tf!("헤더 {k}: {e}", "header {k}: {e}"))?;
            req = req.header(k, v);
        }
        // DEV-401: 받는 쪽이 openguild 서버(또는 그 API 를 부르는 중계)면 이 요청이 일으킨 변경이
        // 이 플러그인에게 돌아오지 않게 한다. 다른 서비스에는 무시되는 헤더다.
        req = req.header(crate::events::origin::HEADER, origin.to_header());
        // DEV-384: 정의가 지목한 키만 환경에서 채운다. 스크립트에는 I/O 가
        // 없어서 `payload()` 가 환경변수를 못 읽는데, 텔레그램의 `chat_id`
        // 처럼 본문에 개인 식별자를 요구하는 API 가 흔하다.
        let body = if body_env.is_empty() {
            std::borrow::Cow::Borrowed(body)
        } else {
            let mut obj = match body {
                Value::Object(m) => m.clone(),
                // 본문이 객체가 아니면 끼워 넣을 자리가 없다.
                other => {
                    let got = match other {
                        Value::Array(_) => crate::tf!("배열", "an array"),
                        Value::Null => crate::tf!("없음", "nothing"),
                        _ => crate::tf!("단일 값", "a single value"),
                    };
                    return Err(crate::tf!(
                        "body_env 를 쓰려면 payload 가 객체여야 합니다 (받은 것: {got})",
                        "body_env needs the payload to be an object (got {got})"
                    ));
                }
            };
            for (key, var) in body_env {
                // REQ-021: 여기도 설정값이 먼저다. `body_env` 는 값이 곧 변수
                // **이름**이라 `${...}` 문법을 안 쓴다 — 그래서 따로 본다.
                let got = match values.get(var) {
                    Some(v) => v.clone(),
                    None => std::env::var(var).map_err(|_| {
                        crate::tf!(
                            "body_env.{key}: {var} 값이 없습니다 — 관리 → 플러그인 에서 넣거나 \
                             환경변수로 지정하세요",
                            "body_env.{key}: {var} has no value — set it in Admin → Plugins or \
                             as an environment variable"
                        )
                    })?,
                };
                obj.insert(key.clone(), Value::String(got));
            }
            std::borrow::Cow::Owned(Value::Object(obj))
        };
        let res = req.json(body.as_ref()).send().map_err(|e| {
            // 받는 쪽이 죽어 있어도 길드는 멀쩡해야 한다 — 여기서 끝난다.
            crate::tf!(
                "{url} 로 보내지 못했습니다: {e}",
                "could not send to {url}: {e}"
            )
        })?;
        let status = res.status();
        if status.is_success() {
            return Ok(());
        }
        // 본문을 조금만 싣는다 — 오류 페이지 전체를 로그에 붓지 않는다.
        // DEV-381: `String::truncate` 는 200바이트째가 문자 경계가 아니면
        // 패닉한다. 한글 오류 페이지에서 실제로 걸린다 — 글자 단위로 자른다.
        let detail: String = res.text().unwrap_or_default().chars().take(200).collect();
        Err(crate::tf!(
            "{url} 이 {status} 로 답했습니다: {detail}",
            "{url} answered {status}: {detail}"
        ))
    }
}

/// DEV-385: 프로세스 그룹째 죽인다 — 손자를 남기지 않기 위해서다.
///
/// BUG-276: 처음엔 `libc` 를 안 들이려고 `kill(1)` 을 셸아웃했다. 그게 틀렸다 —
/// **BSD(macOS)와 procps(Linux)의 인자 해석이 달라** 리눅스에서만 손자가 안
/// 죽고 남았고, `while true` 훅이 CI 러너를 폭주시켜 러너가 통신을 잃었다.
/// macOS 는 통과했으므로 로컬에서는 영영 안 보였다.
///
/// 시그널은 셸 도구가 아니라 시스템 호출로 보낸다. 프로세스도 하나 덜 띄운다.
/// 실패는 무시한다 — 이미 끝났을 수도 있고, 여기서 실패한다고 길드가 멈출
/// 이유는 없다.
#[cfg(unix)]
fn kill_group(pid: u32) {
    // 자식을 `process_group(0)` 으로 띄웠으므로 pgid == 자식 pid 다.
    unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };
}

/// Windows 에는 프로세스 그룹이 없다 — 손자는 [`Job`] 으로 거둔다.
#[cfg(not(unix))]
fn kill_group(_pid: u32) {}

/// BUG-348: 윈도우에서 자식과 손자를 **한 번에** 거두는 묶음(job object).
///
/// `child.kill()` 은 직계 자식 하나만 죽인다. 그런데 윈도우에서 `sh` 는
/// `Git\bin\sh.exe`(46KB 런처)로 풀리는 일이 흔하고, 그 런처는 진짜 셸을
/// **자식으로** 띄운다 — 시한이 지나 런처를 죽여도 셸은 계속 돈다. CI 의 윈도우
/// 러너가 정확히 이 경로였다. 로컬에서는 PATH 에 `Git\usr\bin` 이 앞서 셸 본체가
/// 직계 자식이 되어 통과했으므로, 환경에 따라 보이고 안 보였다.
///
/// 유닉스의 프로세스 그룹과 같은 자리에서만 쓴다 — 시한이 지날 때 한 번
/// [`Job::terminate`]. 그래서 `KILL_ON_JOB_CLOSE` 는 걸지 않는다: 손잡이를 닫는
/// 것만으로 죽으면, 훅이 일부러 남긴 백그라운드 프로그램이 **정상 종료** 경로에서도
/// 죽어 유닉스와 동작이 갈린다.
#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Job {
    /// 묶음을 만들어 자식을 넣는다.
    ///
    /// **자식은 멈춘 채로 띄워 두고 불러야 한다**(`CREATE_SUSPENDED`). 띄운 뒤에
    /// 넣으면 그 사이에 자식이 손자를 띄울 수 있고, 그 손자는 묶음 밖이라 그대로
    /// 남는다 — 고치려던 바로 그 증상이다.
    ///
    /// 실패하면 `None`. 그때는 예전처럼 직계 자식만 죽는다 — 묶기 실패가 이벤트
    /// 전달 자체를 막을 이유는 없다.
    fn holding(child: &std::process::Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};

        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }
        let joined = unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as _) } != 0;
        if !joined {
            unsafe { CloseHandle(job) };
            return None;
        }
        Some(Self(job))
    }

    /// 묶음에 든 것을 전부 죽인다 — 자식, 손자, 그 아래까지.
    fn terminate(&self) {
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// BUG-348: 멈춰 띄운 자식을 깨운다.
///
/// `Command` 는 주 스레드 손잡이를 주지 않으므로(프로세스 손잡이만 준다) 그
/// 프로세스의 스레드를 훑어 깨운다 — 갓 띄운 프로세스라 하나뿐이다.
///
/// 깨우지 못하면 자식은 영원히 멈춘 채다. 부른 쪽이 그때는 죽이고 끝낸다.
#[cfg(windows)]
fn resume(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return false;
    }
    let mut woke = false;
    let mut e: THREADENTRY32 = unsafe { std::mem::zeroed() };
    e.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut more = unsafe { Thread32First(snap, &mut e) } != 0;
    while more {
        if e.th32OwnerProcessID == pid {
            let th = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, e.th32ThreadID) };
            if !th.is_null() {
                // -1 은 실패다. 이미 돌고 있었다면 0 이 돌아온다.
                woke |= unsafe { ResumeThread(th) } != u32::MAX;
                unsafe { CloseHandle(th) };
            }
        }
        more = unsafe { Thread32Next(snap, &mut e) } != 0;
    }
    unsafe { CloseHandle(snap) };
    woke
}

/// 프로세스를 띄우고 **stdin** 으로 이벤트를 넘긴다.
///
/// 인자로 넘기지 않는 이유는 길이 제한과 이스케이프다. 작업 디렉터리는
/// **길드 루트**(DEV-425) — 옆 파일은 `$OPENGUILD_PLUGIN_DIR`, 출력 자리는
/// `$OPENGUILD_PLUGIN_DATA_DIR` 로 알려 준다. 환경변수는 물려준다. 자식은 사용자가 **동의한** 코드이고([[DEV-375]]),
/// API 키를 환경에서 받는 것이 이 설계의 전제다.
fn run(
    plugin: &Plugin,
    command: &str,
    args: &[String],
    timeout: Duration,
    body: &Value,
    values: &BTreeMap<String, String>,
    origin: &crate::events::origin::Origin,
) -> Result<(), String> {
    // DEV-380: `${VAR}` 는 여기서도 푼다. 비밀값 검사가 `run` 의 command/args 도
    // 훑으므로 사용자는 **반드시** 참조로 적어야 하는데, 안 풀면 자식이 리터럴
    // `${MY_API_KEY}` 를 받는다. 오류 메시지에는 원문(`command`)을 쓴다 — 푼
    // 값에는 비밀이 들어 있다.
    // BUG-279: 작업 디렉터리가 플러그인 폴더가 아니므로 코드 폴더를 가리킬
    // 수단이 필요하다. 자식 환경에 넣는 것만으로는 **여기서** 푸는 `${...}` 를
    // 못 채우므로 확장 표에도 같이 심는다. 데이터 폴더는 작업 디렉터리가 아니어도
    // 미리 만든다 — 훅이 `$OPENGUILD_PLUGIN_DATA_DIR` 에 바로 쓸 수 있어야 한다.
    let data_path = plugin.data_dir().map_err(|e| {
        crate::tf!(
            "{command}: 데이터 폴더를 준비하지 못했습니다: {e}",
            "{command}: could not prepare the data folder: {e}"
        )
    })?;
    // REQ-021: 사용자가 넣은 값이 먼저, 그 위에 코어가 주는 경로 둘.
    // 경로를 나중에 넣는 이유는 설정값이 그 이름을 덮어쓰지 못하게 하려는
    // 것이다 — `OPENGUILD_PLUGIN_DIR` 를 정의가 갈아끼울 수 있으면 안 된다.
    // BUG-294: 훅에 넘기는 경로에는 Windows 의 `\\?\` 를 붙이지 않는다 — 어디서 들어왔든
    // (옛 기록, canonicalize) Windows PowerShell 5.1 이 그 경로를 `-File` 로 못 연다.
    let plugin_dir = crate::recents::strip_verbatim_prefix(&plugin.dir.to_string_lossy());
    let data_dir = crate::recents::strip_verbatim_prefix(&data_path.to_string_lossy());
    let guild_dir = crate::recents::strip_verbatim_prefix(&plugin.guild_root.to_string_lossy());
    let mut vars = values.clone();
    vars.insert("OPENGUILD_PLUGIN_DIR".to_string(), plugin_dir.clone());
    vars.insert("OPENGUILD_PLUGIN_DATA_DIR".to_string(), data_dir.clone());
    // DEV-494: 어디서 도나(cli · gui · server) — `${OPENGUILD_RUNTIME}` 로도 쓴다.
    let runtime = plugin.runtime.map(|s| s.as_str()).unwrap_or("");
    vars.insert("OPENGUILD_RUNTIME".to_string(), runtime.to_string());
    let exe =
        crate::plugins::expand_env_with(command, &vars).map_err(|e| format!("{command}: {e}"))?;
    let argv = args
        .iter()
        .map(|a| crate::plugins::expand_env_with(a, &vars))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{command}: {e}"))?;
    let mut cmd = Command::new(&exe);
    // DEV-385: 자식을 **자기 프로세스 그룹의 리더로** 띄운다. 이게 없으면
    // `child.kill()` 이 직계 자식 하나만 죽여서, 훅이 띄운 손자(백그라운드로
    // 던진 `curl &`, 셸이 부른 프로그램)는 시한이 지나도 계속 돈다.
    // 그룹 리더로 만들어 두면 `-pgid` 로 한 번에 거둘 수 있다.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    // BUG-294: Windows 에서 콘솔 프로그램(powershell 등)을 띄우면, 콘솔이 없는 데스크톱 앱에서는
    // **새 콘솔 창이 뜬다** — 이벤트마다 검은 창이 번쩍인다. CREATE_NO_WINDOW 로 막는다.
    // BUG-348: 자식을 **멈춘 채로** 띄운다 — 깨우기 전에 [`Job`] 에 넣어야 손자까지
    // 묶인다. 띄운 뒤에 넣으면 그 사이에 태어난 손자가 묶음 밖에 남는다.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    // DEV-425: 작업 디렉터리는 **길드 루트**다. AI 를 부르는 훅에서는 작업 디렉터리가 곧 AI 가
    // 보는 세상이라, 데이터 폴더에서 띄우면 길드를 못 보고 댓글 한 줄만 들고 답했다.
    // 플러그인 폴더로는 되돌리지 않는다(BUG-279) — 동의 지문이 그 폴더 전체를 보므로 훅이
    // 출력을 옆에 쓰는 순간 자기 동의를 깬다. 길드 루트는 지문 대상이 아니다. 출력은
    // `$OPENGUILD_PLUGIN_DATA_DIR` 에 절대경로로 쓰라고 문서 · 예제가 안내한다.
    // DEV-398: **설정값을 자식 환경에 넣는다.** 예전엔 `${...}` 치환에만 썼다 — 그래서
    // `run` 훅은 사용자가 설정 화면에 넣은 값을 읽을 방법이 사실상 없었다(args 로 넘기면
    // 토큰이 `ps` 에 보인다). `post` 는 url·헤더·body_env 로 값을 쓰지만 `run` 에는 그런
    // 자리가 없다. 아래 `.env` 둘을 **뒤에** 두어 코어가 주는 경로는 못 덮게 한다.
    for (k, v) in values {
        cmd.env(k, v);
    }
    let mut child = cmd
        .args(&argv)
        // BUG-294 와 같은 까닭으로 `\\?\` 를 뗀 경로를 준다 — cmd 는 그런 작업 폴더를 UNC 로 보고
        // 거절하고, Windows PowerShell 5.1 도 제대로 못 다룬다.
        .current_dir(&guild_dir)
        // 옆 파일(`notify.sh`)을 부르려면 코드 폴더를 알아야 한다 — 작업
        // 디렉터리가 더는 그곳이 아니기 때문이다.
        .env("OPENGUILD_PLUGIN_DIR", &plugin_dir)
        // 훅이 자기 출력 자리를 알아야 절대경로로 쓸 수도 있다.
        .env("OPENGUILD_PLUGIN_DATA_DIR", &data_dir)
        // BUG-330: **길드가 어디인지**. DEV-425 로 작업 디렉터리가 길드 루트가 됐어도 남긴다 —
        // 훅이 중간에 `cd` 하면 자동 탐색은 깨지지만 이 값은 산다. 탐색은 위로 올라가므로
        // 길드 안의 길드를 잘못 잡을 수도 있다(admin: 처방에서 `--guild` 를 걷지 말 것).
        .env("OPENGUILD_GUILD_DIR", &guild_dir)
        // DEV-494: 훅이 어디서 불렸는지 — `cli` · `gui` · `server`. 같은 훅이 CLI 에서는 조용히, 앱에서는 알리게.
        .env("OPENGUILD_RUNTIME", runtime)
        // DEV-401: 훅이 부른 `openguild` 가 이 목록을 이어 받는다 — 같은 훅이 다시 불리지 않게.
        .env(crate::events::origin::ENV, origin.to_env())
        .stdin(Stdio::piped())
        // 자식의 출력이 CLI 표준출력에 섞이면 파이프로 쓰는 사람이 깨진다 — 그래서 흘리지 않고 **받아 둔다**.
        // BUG-336: 예전엔 버려서 실패 이유가 "exit status: 1" 뿐이었다(claude 로그인 안내 · `no .guild file` 같은 진짜
        // 이유가 안 보여 같은 곳에서 두 번 막혔다). 끝부분만 실패 메시지에 붙인다.
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            crate::tf!(
                "{command} 를 띄우지 못했습니다: {e}",
                "could not start {command}: {e}"
            )
        })?;

    // BUG-336: 출력을 지금부터 읽는다 — 안 읽으면 출력이 많은 훅은 통로가 가득 차 멈춘다.
    let output = Output::capture(&mut child);

    // BUG-348: 멈춰 띄운 자식을 묶음에 넣고 **그 다음에** 깨운다 — 순서가 핵심이다.
    #[cfg(windows)]
    let job = Job::holding(&child);
    #[cfg(windows)]
    if !resume(child.id()) {
        // 못 깨우면 자식은 영원히 멈춘 채다 — 시한을 기다릴 일이 아니다.
        if let Some(job) = &job {
            job.terminate();
        }
        let _ = child.kill();
        let _ = child.wait();
        return Err(crate::tf!(
            "{command}: 멈춰 띄운 자식을 깨우지 못했습니다",
            "{command}: could not resume the suspended child"
        ));
    }

    // DEV-381: **stdin 쓰기를 시한 밖에 두면 안 된다.** 자식이 stdin 을 안 읽고
    // 페이로드가 파이프 버퍼(~64KB)를 넘으면 `write_all` 이 그 자리에서 영원히
    // 막힌다. 전달 스레드는 하나라 그 순간 모든 플러그인이 멈추고 `drain` 도
    // 못 구한다. 쓰기를 떼어 내고, 시한이 지나면 자식을 죽여 그 쓰기가 EPIPE
    // 로 풀리게 한다.
    //
    // 자식이 stdin 을 안 읽고 죽어도 EPIPE 는 실패로 안 삼는다 — 그건 자식의
    // 사정이고 판단은 종료 코드로 한다.
    if let Some(mut si) = child.stdin.take() {
        let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
        let spawned = std::thread::Builder::new()
            .name("openguild-plugin-stdin".into())
            .spawn(move || {
                let _ = si.write_all(&payload);
                // drop 으로 EOF — 이걸 안 하면 `cat` 류가 영원히 기다린다.
            });
        if spawned.is_err() {
            // 스레드를 못 띄우면 자식은 EOF 를 영영 못 본다 — 여기서 끝낸다.
            let _ = child.kill();
            let _ = child.wait();
            return Err(crate::tf!(
                "{command}: stdin 전달 스레드를 못 띄웠습니다",
                "{command}: could not start the stdin thread"
            ));
        }
    }

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(()),
            Ok(Some(st)) => {
                return Err(crate::tf!(
                    "{command} 가 {st} 로 끝났습니다{}",
                    "{command} ended with {st}{}",
                    output.suffix()
                ));
            }
            Ok(None) => {}
            Err(e) => {
                return Err(crate::tf!(
                    "{command} 상태를 못 읽었습니다: {e}",
                    "could not read the state of {command}: {e}"
                ));
            }
        }
        if Instant::now() >= deadline {
            // 죽이고 **반드시 거둔다** — wait 를 안 하면 좀비가 남는다.
            kill_group(child.id());
            // BUG-348: 윈도우는 묶음째 — 손자도 여기서 같이 죽는다.
            #[cfg(windows)]
            if let Some(job) = &job {
                job.terminate();
            }
            let _ = child.kill();
            let _ = child.wait();
            // BUG-336: 무엇을 하다 멈췄는지 — 그때까지 나온 것을 함께.
            return Err(crate::tf!(
                "{command} 가 {}ms 안에 안 끝나 중단했습니다{}",
                "{command} did not finish within {}ms and was stopped{}",
                timeout.as_millis(),
                output.suffix()
            ));
        }
        std::thread::sleep(REAP_TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Phase;
    use crate::plugins::{PluginDef, Scope};
    use std::collections::BTreeMap;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// 받은 요청을 그대로 적어 두는 최소 HTTP 대역 서버. 테스트 의존성을
    /// 하나도 안 들이려고 손으로 쓴다 — 우리가 보내는 것만 받으면 된다.
    struct Probe {
        url: String,
        got: Arc<Mutex<Vec<String>>>,
    }

    fn probe(answer: bool) -> Probe {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook", l.local_addr().unwrap());
        let got = Arc::new(Mutex::new(Vec::new()));
        let sink = got.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut s = s;
                s.set_read_timeout(Some(Duration::from_secs(5))).ok();
                let mut raw = Vec::new();
                let mut buf = [0u8; 2048];
                // 헤더 끝까지 읽고, content-length 만큼 더 읽는다.
                loop {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            raw.extend_from_slice(&buf[..n]);
                            let text = String::from_utf8_lossy(&raw).to_string();
                            if let Some(h) = text.find("\r\n\r\n") {
                                let len: usize = text
                                    .to_lowercase()
                                    .split("content-length:")
                                    .nth(1)
                                    .and_then(|t| t.split("\r\n").next())
                                    .and_then(|t| t.trim().parse().ok())
                                    .unwrap_or(0);
                                if raw.len() >= h + 4 + len {
                                    break;
                                }
                            }
                        }
                    }
                }
                sink.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&raw).to_string());
                if answer {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n");
                } else {
                    // 답하지 않는다 — 시한이 걸리는지 보려고.
                    std::thread::sleep(Duration::from_secs(30));
                }
            }
        });
        Probe { url, got }
    }

    /// 시험용 — 플러그인의 첫 줄에 적힌 동작으로 내보낸다.
    trait DeliverFirst {
        fn deliver_first(
            &self,
            p: &Plugin,
            e: &Event,
            b: &Value,
            v: &BTreeMap<String, String>,
        ) -> Result<(), String>;
    }
    impl DeliverFirst for Outbound {
        fn deliver_first(
            &self,
            p: &Plugin,
            e: &Event,
            b: &Value,
            v: &BTreeMap<String, String>,
        ) -> Result<(), String> {
            let r = p.def.handlers[0].action.as_ref().unwrap();
            let a = p.def.action_of(r).unwrap();
            self.deliver(p, a, e, b, v)
        }
    }

    fn plugin(action: Action, dir: std::path::PathBuf) -> Plugin {
        plugin_in(action, dir.clone(), dir)
    }

    fn plugin_in(
        action: Action,
        dir: std::path::PathBuf,
        guild_root: std::path::PathBuf,
    ) -> Plugin {
        Plugin {
            def: PluginDef {
                description: None,
                name: "p".into(),
                scope: vec![Scope::Cli],
                permissions: Vec::new(),
                run_after: Vec::new(),
                run_before: Vec::new(),
                scripts: Vec::new(),
                actions: Default::default(),
                handlers: vec![crate::plugins::Handler {
                    id: None,
                    wait: false,
                    timeout_ms: None,
                    on_timeout: None,
                    on_error: None,
                    when: Default::default(),
                    with: Vec::new(),
                    pre: Vec::new(),
                    post: vec!["quest.created".into()],
                    call: None,
                    action: Some(crate::plugins::ActionRef::Inline(action)),
                    ..Default::default()
                }],
                inputs: Vec::new(),
                groups: Vec::new(),
            },
            dir,
            guild_root,
            compiled: None,
            script_src: None,
            imports: Vec::new(),
            folder: Default::default(),
            source: None,
            runtime: None,
        }
    }

    /// DEV-425: `run` 은 **길드 루트**에서 돈다(BUG-279 때는 데이터 폴더). 그래서 시험은 두 가지를
    /// 지켜야 한다 — 훅이 상대 경로로 만든 파일을 길드 루트에서 찾을 것, 그리고 데이터 폴더를
    /// 만들므로 **사용자의 진짜 `~/.openguild` 를 절대 건드리지 않을 것.**
    ///
    /// `OPENGUILD_HOME` 은 프로세스 전역이라 다른 시험과 겹치면 서로의 홈을
    /// 지운다. crate 공통 `env_lock` 으로 직렬화한다.
    struct RunLab {
        _guard: std::sync::MutexGuard<'static, ()>,
        home: std::path::PathBuf,
        guild: std::path::PathBuf,
        /// 플러그인 폴더 — **코드**가 있는 곳. 훅이 여기 쓰면 안 된다.
        code: std::path::PathBuf,
    }

    impl RunLab {
        fn new(label: &str) -> Self {
            let guard = crate::test_env::env_lock();
            let root = tmp(label);
            let home = root.join("home");
            let guild = root.join("guild");
            let code = guild.join(".guild/plugins/p");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&code).unwrap();
            unsafe { std::env::set_var("OPENGUILD_HOME", &home) };
            Self {
                _guard: guard,
                home,
                guild,
                code,
            }
        }

        fn plugin(&self, action: Action) -> Plugin {
            plugin_in(action, self.code.clone(), self.guild.clone())
        }

        /// 훅의 작업 디렉터리 — 상대 경로로 쓴 파일이 떨어지는 자리(DEV-425: 길드 루트).
        fn cwd(&self) -> std::path::PathBuf {
            self.guild.clone()
        }

        /// 데이터 폴더 — 훅이 `$OPENGUILD_PLUGIN_DATA_DIR` 로 받는 출력 자리.
        ///
        /// 이것을 보는 시험이 `sh` 를 쓰는 유닉스 전용 하나라, 윈도우에서는 안 쓰이는 함수가 되어 clippy
        /// (`-D warnings`)가 막았다(DEV-425 CI). 쓰는 쪽과 같은 조건을 단다.
        #[cfg(unix)]
        fn data(&self) -> std::path::PathBuf {
            crate::plugins::data_dir(&self.guild, "p").unwrap()
        }
    }

    impl Drop for RunLab {
        fn drop(&mut self) {
            unsafe { std::env::remove_var("OPENGUILD_HOME") };
            let _ = std::fs::remove_dir_all(&self.home);
            let _ = std::fs::remove_dir_all(&self.guild);
        }
    }

    fn event() -> Event {
        Event {
            name: "quest.created",
            phase: Phase::Post,
            ts: "2026-09-07T00:00:00+09:00".into(),
            guild: "g".into(),
            ok: Some(true),
            error: None,
            data: Default::default(),
            origin: Default::default(),
            version: None,
        }
    }

    fn body() -> Value {
        serde_json::json!({ "text": "왔다" })
    }

    fn tmp(label: &str) -> std::path::PathBuf {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("og-deliver-{label}-{ns}-{}", crate::test_seq()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    // ── post ────────────────────────────────────────────

    /// **구독한 이벤트에서 실제로 요청이 나간다.**
    #[test]
    fn post_actually_sends() {
        let pr = probe(true);
        let d = tmp("post");
        let mut h = BTreeMap::new();
        h.insert("X-Source".to_string(), "openguild".to_string());
        let p = plugin(
            Action::Post {
                url: pr.url.clone(),
                headers: h,
                body_env: Default::default(),
                timeout_ms: Some(5_000),
            },
            d.clone(),
        );
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap();

        let got = pr.got.lock().unwrap().clone();
        assert_eq!(got.len(), 1, "요청이 안 왔다");
        assert!(got[0].starts_with("POST /hook "), "{}", got[0]);
        assert!(got[0].contains("x-source: openguild") || got[0].contains("X-Source: openguild"));
        // DEV-401: 받는 쪽이 openguild 서버라면 이 헤더로 "누가 일으켰나" 를 안다.
        let chain = got[0]
            .lines()
            .find_map(|l| {
                l.to_lowercase()
                    .starts_with("x-openguild-plugin-chain:")
                    .then(|| l[25..].trim().to_string())
            })
            .expect("체인 헤더가 없다");
        assert_eq!(
            crate::events::origin::Origin::parse(&chain).chain(),
            std::slice::from_ref(&p.def.name),
            "{chain}"
        );
        assert!(
            got[0].contains(r#"{"text":"왔다"}"#),
            "본문이 안 왔다: {}",
            got[0]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 비밀값은 **보내기 직전에** 환경에서 푼다 — 정의에는 참조만 있다([[DEV-375]]).
    #[test]
    fn env_refs_are_resolved_at_send_time() {
        let _guard = crate::test_env::env_lock();
        unsafe { std::env::set_var("OG_TEST_DELIVERY_KEY", "s3cret") };
        let pr = probe(true);
        let d = tmp("env");
        let mut h = BTreeMap::new();
        h.insert(
            "Authorization".to_string(),
            "Bearer ${OG_TEST_DELIVERY_KEY}".to_string(),
        );
        let p = plugin(
            Action::Post {
                url: pr.url.clone(),
                headers: h,
                body_env: Default::default(),
                timeout_ms: Some(5_000),
            },
            d.clone(),
        );
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap();
        assert!(
            pr.got.lock().unwrap()[0].contains("Bearer s3cret"),
            "환경변수가 안 풀렸다"
        );
        unsafe { std::env::remove_var("OG_TEST_DELIVERY_KEY") };
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 참조한 환경변수가 없으면 **조용히 빈 값으로 보내지 않는다.**
    #[test]
    fn a_missing_env_var_is_an_error_not_an_empty_header() {
        let _guard = crate::test_env::env_lock();
        unsafe { std::env::remove_var("OG_TEST_DELIVERY_ABSENT") };
        let pr = probe(true);
        let d = tmp("noenv");
        let mut h = BTreeMap::new();
        h.insert(
            "Authorization".to_string(),
            "Bearer ${OG_TEST_DELIVERY_ABSENT}".to_string(),
        );
        let p = plugin(
            Action::Post {
                url: pr.url.clone(),
                headers: h,
                body_env: Default::default(),
                timeout_ms: Some(5_000),
            },
            d.clone(),
        );
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(e.contains("OG_TEST_DELIVERY_ABSENT"), "{e}");
        assert!(pr.got.lock().unwrap().is_empty(), "빈 키로 보내 버렸다");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **받는 쪽이 죽어 있어도 길드는 멀쩡하다** — 실패가 값으로 돌아온다.
    #[test]
    fn a_dead_receiver_is_an_error_not_a_panic() {
        // 포트를 잡았다 놓아 아무도 안 듣는 주소를 만든다.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook", l.local_addr().unwrap());
        drop(l);
        let d = tmp("dead");
        let p = plugin(
            Action::Post {
                url,
                headers: Default::default(),
                body_env: Default::default(),
                timeout_ms: Some(2_000),
            },
            d.clone(),
        );
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(e.contains("보내지 못했습니다"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **시한이 걸린다.** 안 걸면 전달 스레드가 그대로 잠긴다.
    #[test]
    fn post_gives_up_at_the_timeout() {
        let pr = probe(false); // 받기만 하고 답하지 않는다
        let d = tmp("slow");
        let p = plugin(
            Action::Post {
                url: pr.url.clone(),
                headers: Default::default(),
                body_env: Default::default(),
                timeout_ms: Some(300),
            },
            d.clone(),
        );
        let t = Instant::now();
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "시한이 안 걸렸다 ({:?})",
            t.elapsed()
        );
        assert!(e.contains("보내지 못했습니다"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 시한 상한을 넘겨 적어도 상한까지만 — 하나가 스레드를 영원히 잡으면
    /// 뒤에 줄 선 것이 다 막힌다.
    #[test]
    fn the_timeout_is_capped() {
        let a = Action::Post {
            url: "https://x.test".into(),
            headers: Default::default(),
            body_env: Default::default(),
            timeout_ms: Some(9_999_999),
        };
        assert_eq!(
            a.timeout(),
            Duration::from_millis(super::super::MAX_TIMEOUT_MS)
        );
        let b = Action::Post {
            url: "https://x.test".into(),
            headers: Default::default(),
            body_env: Default::default(),
            timeout_ms: None,
        };
        assert_eq!(
            b.timeout(),
            Duration::from_millis(super::super::DEFAULT_TIMEOUT_MS)
        );
    }

    /// 2xx 가 아니면 문제로 남긴다 — 200 인 척 넘기면 왜 안 갔는지 못 찾는다.
    #[test]
    fn a_non_success_status_is_reported() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook", l.local_addr().unwrap());
        std::thread::spawn(move || {
            if let Some(mut s) = l.incoming().flatten().next() {
                let mut buf = [0u8; 2048];
                s.set_read_timeout(Some(Duration::from_secs(2))).ok();
                let _ = s.read(&mut buf);
                let _ = s.write_all(
                    "HTTP/1.1 500 Internal Server Error\r\ncontent-length: 6\r\n\r\n터짐"
                        .as_bytes(),
                );
            }
        });
        let d = tmp("500");
        let p = plugin(
            Action::Post {
                url,
                headers: Default::default(),
                body_env: Default::default(),
                timeout_ms: Some(5_000),
            },
            d.clone(),
        );
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(e.contains("500"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    // ── run ─────────────────────────────────────────────

    /// **stdin 으로 이벤트 JSON 이 들어간다.** 인자로 넘기면 길이 제한과
    /// 이스케이프 문제가 생긴다.
    #[test]
    fn run_feeds_the_event_on_stdin() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("run");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            // 작업 디렉터리가 길드 루트이므로 상대 경로는 그쪽에 떨어진다(DEV-425).
            args: vec!["-c".into(), "cat > got.json".into()],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap();
        let got = std::fs::read_to_string(lab.cwd().join("got.json")).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&got).unwrap(),
            body(),
            "stdin 으로 들어온 것이 본문과 다르다"
        );
        // BUG-279 의 핵심 — **코드 폴더에는 아무것도 안 생긴다.** 생기면 그
        // 순간 동의 지문이 바뀌어 플러그인이 스스로 꺼진다.
        assert!(
            !lab.code.join("got.json").exists(),
            "훅의 출력이 플러그인 폴더(코드)에 생겼다 — 자기 동의를 깬다"
        );
    }

    /// DEV-425: 훅은 **길드 루트**에서 돈다 — AI 를 부르는 훅이 길드를 보게. 출력 자리(데이터 폴더)는
    /// 따로 받는다: 미리 만들어져 있고, 길드 밖이다(훅의 기록이 길드의 git 에 안 섞이게).
    #[cfg(unix)]
    #[test]
    fn run_starts_in_the_guild_root_and_is_told_its_data_folder() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("run-cwd");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "pwd -P > \"$OPENGUILD_PLUGIN_DATA_DIR/cwd.txt\"".into(),
            ],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap();
        let cwd = std::fs::read_to_string(lab.data().join("cwd.txt")).unwrap();
        assert_eq!(
            std::path::Path::new(cwd.trim()),
            lab.guild.canonicalize().unwrap(),
            "훅이 길드 루트에서 돌지 않았다"
        );
        assert!(
            !lab.data().starts_with(&lab.guild),
            "데이터 폴더가 길드 안이다 — 훅의 기록이 git 에 섞인다"
        );
        // 출력을 데이터 폴더에 썼으니 길드 루트에는 아무것도 안 남았다.
        assert!(!lab.guild.join("cwd.txt").exists());
    }

    /// BUG-294: 이 OS 에 적힌 명령이 있으면 **그것을** 띄운다. 기본 명령은 실패하게 두어,
    /// 잘못 골랐으면 전달이 실패한다.
    #[cfg(unix)]
    #[test]
    fn run_uses_the_command_written_for_this_os() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("run-os");
        let here = super::super::RunCommand {
            command: "sh".into(),
            args: vec!["-c".into(), "cat > os.json".into()],
        };
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec!["-c".into(), "exit 7".into()],
            timeout_ms: Some(5_000),
            os: super::super::RunByOs {
                macos: Some(here.clone()),
                linux: Some(here),
                windows: None,
            },
        });
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap();
        assert!(
            lab.cwd().join("os.json").is_file(),
            "이 OS 의 명령이 안 돌았다"
        );
    }

    /// DEV-401: 훅 자식은 "받은 목록 + 자기 이름" 을 환경변수로 받는다 — 그 자식이 부른
    /// `openguild` 가 이어 받는다. 부모 환경이나 설정값의 같은 이름은 덮는다.
    #[cfg(unix)]
    #[test]
    fn run_hands_the_chain_to_the_child() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("run-chain");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "printf '%s' \"$OPENGUILD_PLUGIN_CHAIN\" > chain.txt".into(),
            ],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        let mut e = event();
        e.origin = crate::events::origin::Origin::from_chain(["먼저"]);
        let mut values = BTreeMap::new();
        values.insert(
            crate::events::origin::ENV.to_string(),
            "[\"위조\"]".to_string(),
        );
        Outbound::new()
            .deliver_first(&p, &e, &body(), &values)
            .unwrap();
        let got = std::fs::read_to_string(lab.cwd().join("chain.txt")).unwrap();
        let chain = crate::events::origin::Origin::parse(&got);
        assert_eq!(
            chain.chain(),
            ["먼저".to_string(), p.def.name.clone()],
            "{got}"
        );
    }

    /// DEV-494: 훅은 어디서 불렸는지(`OPENGUILD_RUNTIME`)를 환경변수로도, 인자의 `${...}` 로도 받는다.
    #[cfg(unix)]
    #[test]
    fn run_tells_the_hook_where_it_runs() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("run-runtime");
        let mut p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "printf '%s/%s' \"$OPENGUILD_RUNTIME\" \"$1\" > rt.txt".into(),
                "sh".into(),
                "${OPENGUILD_RUNTIME}".into(),
            ],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        p.runtime = Some(Scope::Server);
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &BTreeMap::new())
            .unwrap();
        let got = std::fs::read_to_string(lab.cwd().join("rt.txt")).unwrap();
        assert_eq!(got, "server/server");
    }

    /// BUG-336: **실패하면 훅이 한 말이 보인다** — stderr 를 먼저, 끝부분만.
    #[test]
    fn a_failing_hook_says_why() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("why");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "echo 표준출력; i=0; while [ $i -lt 30 ]; do echo 줄$i >&2; i=$((i+1)); done; echo 로그인이 필요합니다 >&2; exit 3"
                    .into(),
            ],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(
            e.contains("로그인이 필요합니다"),
            "진짜 이유가 안 보인다: {e}"
        );
        assert!(e.contains("stderr"), "{e}");
        assert!(!e.contains("줄0"), "앞부분까지 통째로 붙였다: {e}");
        assert!(!e.contains("표준출력"), "stderr 가 있으면 그것만: {e}");
    }

    /// BUG-336: stderr 가 비면 stdout 을 붙인다 — 예제처럼 이유를 stdout 에 찍는 훅도 있다.
    #[test]
    fn a_hook_that_only_prints_to_stdout_is_still_heard() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("why-out");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec!["-c".into(), "echo no .guild file at here; exit 1".into()],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(
            e.contains("no .guild file at here") && e.contains("stdout"),
            "{e}"
        );
    }

    /// BUG-336: 출력을 받아 두면서도 **많이 찍는 훅이 멈추지 않는다**(통로가 가득 차면 자식이 쓰다 멈춘다) — 성공은
    /// 성공 그대로, 붙는 말 없음.
    #[test]
    fn a_chatty_hook_neither_blocks_nor_fails() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("chatty");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "i=0; while [ $i -lt 20000 ]; do echo 한 줄 $i; i=$((i+1)); done".into(),
            ],
            timeout_ms: Some(20_000),
            os: Default::default(),
        });
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap();
    }

    /// BUG-336: 시한으로 죽일 때도 그때까지 한 말을 붙인다 — 무엇을 하다 멈췄는지.
    #[test]
    fn a_timed_out_hook_says_where_it_stopped() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("why-timeout");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec!["-c".into(), "echo 서버에 붙는 중 >&2; sleep 5".into()],
            timeout_ms: Some(500),
            os: Default::default(),
        });
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(e.contains("중단") && e.contains("서버에 붙는 중"), "{e}");
    }

    /// **오래 걸려도 길드가 안 멈춘다** — 시한에 죽이고 거둔다(좀비 없음).
    ///
    /// 시간만 재면 "포기하고 돌아왔다" 까지만 보이고 자식이 계속 도는지는
    /// 안 보인다. 그래서 자식이 살아 있으면 계속 커지는 파일을 두고, 돌아온
    /// 뒤로 **더 안 커지는지**를 본다.
    #[test]
    fn a_hanging_process_is_killed() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("hang");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                // BUG-276: **유한 루프**로 둔다. `while true` 였을 때, 죽이기가 리눅스에서
                // 깨지자 훅이 CI 러너에 영원히 남아 러너를 죽였다. 시험이
                // 무는 것과 별개로, 시험이 남기는 것도 시험의 책임이다.
                "i=0; while [ $i -lt 400 ]; do echo x >> ticks; sleep 0.05; i=$((i+1)); done"
                    .into(),
            ],
            timeout_ms: Some(300),
            os: Default::default(),
        });
        let t = Instant::now();
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "시한이 안 걸렸다 ({:?})",
            t.elapsed()
        );
        assert!(e.contains("중단"), "{e}");

        let ticks = lab.cwd().join("ticks");
        let a = std::fs::metadata(&ticks).map(|m| m.len()).unwrap_or(0);
        assert!(
            a > 0,
            "자식이 아예 안 돌았다 — 시험이 아무것도 안 보고 있다"
        );
        std::thread::sleep(Duration::from_millis(500));
        let b = std::fs::metadata(&ticks).map(|m| m.len()).unwrap_or(0);
        assert_eq!(a, b, "포기만 하고 자식은 계속 돌고 있다");
    }

    /// **`run` 도 `${VAR}` 를 푼다.** 비밀값 검사가 command/args 도 훑으므로
    /// 사용자는 반드시 참조로 적어야 하는데, 안 풀면 자식이 리터럴을 받는다.
    #[test]
    fn run_expands_env_refs_in_command_and_args() {
        if !crate::test_env::have_sh() {
            return;
        }
        // RunLab 이 env_lock 을 들고 있다 — 여기서 또 잡으면 자기 자신과
        // 교착한다.
        let lab = RunLab::new("runenv");
        unsafe { std::env::set_var("OG_TEST_RUN_TOKEN", "s3cret") };
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "printf %s \"$0\" > got.txt".into(),
                "tok=${OG_TEST_RUN_TOKEN}".into(),
            ],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(lab.cwd().join("got.txt")).unwrap(),
            "tok=s3cret",
            "자식이 리터럴 ${{VAR}} 를 받았다"
        );
        unsafe { std::env::remove_var("OG_TEST_RUN_TOKEN") };
    }

    /// DEV-384: **본문에 개인 식별자를 요구하는 API** (텔레그램의 `chat_id`)를
    /// 쓰려면 이게 있어야 한다. 스크립트에는 I/O 가 없어서 `payload()` 가
    /// 환경변수를 못 읽는다 — 그게 샌드박스의 요점이라 바꿀 수 없다.
    #[test]
    fn body_env_fills_named_keys_from_the_environment() {
        let _guard = crate::test_env::env_lock();
        unsafe { std::env::set_var("OG_TEST_CHAT_ID", "987654321") };
        let pr = probe(true);
        let d = tmp("bodyenv");
        let mut be = BTreeMap::new();
        be.insert("chat_id".to_string(), "OG_TEST_CHAT_ID".to_string());
        let p = plugin(
            Action::Post {
                url: pr.url.clone(),
                headers: Default::default(),
                body_env: be,
                timeout_ms: Some(5_000),
            },
            d.clone(),
        );
        Outbound::new()
            .deliver_first(
                &p,
                &event(),
                &serde_json::json!({ "text": "왔다" }),
                &Default::default(),
            )
            .unwrap();
        let got = pr.got.lock().unwrap()[0].clone();
        assert!(got.contains(r#""chat_id":"987654321""#), "{got}");
        // 스크립트가 만든 것도 그대로 남는다.
        assert!(got.contains(r#""text":"왔다""#), "{got}");
        unsafe { std::env::remove_var("OG_TEST_CHAT_ID") };
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 지목한 키만 건드린다 — 사용자가 쓴 댓글에 `${HOME}` 이 들어 있어도
    /// 확장되지 않아야 한다. 본문 전체를 훑지 않는 이유가 이것이다.
    #[test]
    fn body_env_never_expands_user_text() {
        let _guard = crate::test_env::env_lock();
        unsafe { std::env::set_var("OG_TEST_CHAT_ID2", "42") };
        let pr = probe(true);
        let d = tmp("bodyenv-safe");
        let mut be = BTreeMap::new();
        be.insert("chat_id".to_string(), "OG_TEST_CHAT_ID2".to_string());
        let p = plugin(
            Action::Post {
                url: pr.url.clone(),
                headers: Default::default(),
                body_env: be,
                timeout_ms: Some(5_000),
            },
            d.clone(),
        );
        Outbound::new()
            .deliver_first(
                &p,
                &event(),
                &serde_json::json!({ "text": "경로는 ${HOME} 입니다" }),
                &Default::default(),
            )
            .unwrap();
        let got = pr.got.lock().unwrap()[0].clone();
        assert!(
            got.contains("${HOME}"),
            "사용자가 쓴 글자가 환경변수로 확장됐다: {got}"
        );
        unsafe { std::env::remove_var("OG_TEST_CHAT_ID2") };
        let _ = std::fs::remove_dir_all(&d);
    }

    /// DEV-398: 설정 화면에 넣은 값은 **자식 환경변수로** 온다. `run` 훅에는 `post` 의
    /// url·헤더·body_env 같은 자리가 없어서, 이게 없으면 값을 읽을 방법이 사실상 없다.
    #[test]
    fn run_puts_configured_values_in_the_child_environment() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("runvalues");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec!["-c".into(), "printf '%s' \"$ARCHIVE_DIR\" > got.txt".into()],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        let mut values = BTreeMap::new();
        values.insert("ARCHIVE_DIR".to_string(), "/tmp/보관".to_string());
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &values)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(lab.cwd().join("got.txt")).unwrap(),
            "/tmp/보관"
        );
    }

    /// 코어가 주는 경로는 설정값이 못 덮는다 — 훅이 자기 코드 폴더를 잘못 찾으면 안 된다.
    #[test]
    fn configured_values_cannot_override_the_core_paths() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("runvalues-override");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "printf '%s' \"$OPENGUILD_PLUGIN_DIR\" > got.txt".into(),
            ],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        let mut values = BTreeMap::new();
        values.insert("OPENGUILD_PLUGIN_DIR".to_string(), "/tmp/가짜".to_string());
        Outbound::new()
            .deliver_first(&p, &event(), &body(), &values)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(lab.cwd().join("got.txt")).unwrap(),
            lab.code.display().to_string()
        );
    }

    /// 참조한 변수가 없으면 리터럴로 넘기지 않고 실패로 남긴다.
    #[test]
    fn run_with_a_missing_env_var_fails_loudly() {
        if !crate::test_env::have_sh() {
            return;
        }
        // BUG-289: run 은 데이터 폴더를 만든다 — 임시 홈 없이 돌면 실제 홈에 남는다.
        // RunLab 이 env_lock 도 쥔다.
        let lab = RunLab::new("runenv-missing");
        unsafe { std::env::remove_var("OG_TEST_RUN_ABSENT") };
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec!["-c".into(), "true".into(), "${OG_TEST_RUN_ABSENT}".into()],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(e.contains("OG_TEST_RUN_ABSENT"), "{e}");
    }

    /// **stdin 을 안 읽는 자식이 전달 스레드를 잡아먹으면 안 된다.**
    ///
    /// 파이프 버퍼(~64KB)를 넘는 페이로드를 쓰는 동안 자식이 읽지 않으면
    /// `write_all` 이 그 자리에서 막힌다. 전달 스레드는 하나뿐이라 그러면 모든
    /// 플러그인이 멈춘다 — 시한 안에 돌아오는지 본다.
    #[test]
    fn a_child_that_never_reads_stdin_does_not_wedge_the_thread() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("nostdin");
        let big = serde_json::json!({ "text": "가".repeat(200_000) });
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            // stdin 을 아예 안 읽고 그냥 잔다.
            args: vec!["-c".into(), "sleep 30".into()],
            timeout_ms: Some(400),
            os: Default::default(),
        });
        let t = Instant::now();
        let e = Outbound::new()
            .deliver_first(&p, &event(), &big, &Default::default())
            .unwrap_err();
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "stdin 쓰기에 막혀 전달 스레드가 잠겼다 ({:?})",
            t.elapsed()
        );
        assert!(e.contains("중단"), "{e}");
    }

    /// 응답 본문이 멀티바이트면 자를 때 패닉하지 않는다.
    #[test]
    fn a_multibyte_error_body_does_not_panic() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook", l.local_addr().unwrap());
        std::thread::spawn(move || {
            if let Some(mut s) = l.incoming().flatten().next() {
                let mut buf = [0u8; 4096];
                s.set_read_timeout(Some(Duration::from_secs(2))).ok();
                let _ = s.read(&mut buf);
                // 200바이트째가 문자 중간에 오도록 3바이트 글자로 채운다.
                let body = "오".repeat(300);
                let _ = s.write_all(
                    format!(
                        "HTTP/1.1 500 Internal Server Error\r\ncontent-length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .as_bytes(),
                );
            }
        });
        let d = tmp("mb500");
        let p = plugin(
            Action::Post {
                url,
                headers: Default::default(),
                body_env: Default::default(),
                timeout_ms: Some(5_000),
            },
            d.clone(),
        );
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(e.contains("500"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// DEV-385: **손자도 거둬야 한다.** 훅이 백그라운드로 던진 프로그램은
    /// `child.kill()` 로는 안 죽는다 — 시한이 지났다고 보고해 놓고 실제로는
    /// 계속 도는 것이 제일 나쁘다.
    ///
    /// BUG-348: 예전엔 `#[cfg(unix)]` 였다 — 그래서 윈도우에는 이 보장이 아예 없었고,
    /// 실제로 없었다(묶음이 없어 손자가 그대로 남았다). OS 별로 다른 것은 **손자를
    /// 만드는 방법**뿐이므로 거기만 갈라 두고 보장은 양쪽에서 함께 고정한다.
    #[test]
    fn a_timeout_kills_grandchildren_too() {
        #[cfg(unix)]
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("grandchild");

        // 손자를 백그라운드로 띄우고 자기는 잔다. 손자는 살아 있는 동안 계속
        // 파일을 키운다. 숫자는 **유한하게** — BUG-276 에서 `while true` 훅이 CI
        // 러너에 남아 러너를 죽인 적이 있다.
        #[cfg(unix)]
        let (command, args, timeout_ms, settle_ms) = (
            "sh",
            vec![
                "-c".to_string(),
                "(i=0; while [ $i -lt 400 ]; do echo x >> grand.log; sleep 0.05; i=$((i+1)); done) & sleep 30"
                    .to_string(),
            ],
            400u64,
            600u64,
        );
        // BUG-348: 윈도우는 `sh` 에 기대지 않는다 — Git Bash 가 없는 기계에서 건너뛰면
        // 거기서는 이 보장이 다시 사라진다. PowerShell 은 시동이 느리고(둘을 띄운다)
        // 그 비용을 시한과 재는 창에 넉넉히 얹는다.
        #[cfg(windows)]
        let (command, args, timeout_ms, settle_ms) = (
            "powershell",
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "Start-Process -NoNewWindow powershell -ArgumentList \
                 '-NoProfile','-Command',\
                 'for($i=0;$i -lt 200;$i++){ Add-Content -Path grand.log -Value x; \
                 Start-Sleep -Milliseconds 50 }'; Start-Sleep -Seconds 30"
                    .to_string(),
            ],
            6_000u64,
            1_500u64,
        );

        let p = lab.plugin(Action::Run {
            command: command.into(),
            args,
            timeout_ms: Some(timeout_ms),
            os: Default::default(),
        });
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(e.contains("중단"), "{e}");

        let log = lab.cwd().join("grand.log");
        let a = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
        assert!(
            a > 0,
            "손자가 아예 안 돌았다 — 시험이 아무것도 안 보고 있다"
        );
        std::thread::sleep(Duration::from_millis(settle_ms));
        let b = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
        assert_eq!(a, b, "직계만 죽이고 손자는 계속 돌고 있다");
    }

    /// 실패한 프로세스는 조용히 넘어가지 않는다.
    #[test]
    fn a_failing_process_is_reported() {
        if !crate::test_env::have_sh() {
            return;
        }
        let lab = RunLab::new("fail");
        let p = lab.plugin(Action::Run {
            command: "sh".into(),
            args: vec!["-c".into(), "exit 3".into()],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(e.contains("3"), "{e}");
    }

    /// 없는 명령은 적재가 아니라 전달에서 걸린다 — 정의만으로는 그 기계에
    /// 그 프로그램이 있는지 알 수 없다.
    #[test]
    fn a_missing_command_is_reported() {
        let lab = RunLab::new("nocmd");
        let p = lab.plugin(Action::Run {
            command: "og-no-such-program-42".into(),
            args: vec![],
            timeout_ms: Some(5_000),
            os: Default::default(),
        });
        let e = Outbound::new()
            .deliver_first(&p, &event(), &body(), &Default::default())
            .unwrap_err();
        assert!(e.contains("띄우지 못했습니다"), "{e}");
    }
}
