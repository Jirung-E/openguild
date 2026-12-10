//! openguild desktop (Tauri v2) — library entry point.
//!
//! `run()` 은 Tauri 앱을 빌드/실행한다. `main.rs` 가 이를 호출.
//! lib.rs 로 분리해두는 이유:
//! - 모바일 / iOS / Android 빌드 시 동일 entry 를 공유할 수 있음 (Tauri v2 권장 구조)
//! - 단위 테스트에서 핸들러를 호출하기 쉬움

mod commands;
// DEV-265: Windows Snap Layout 히트테스트 훅 (WM_NCHITTEST) — Windows 전용,
// windows-sys 의존이라 다른 플랫폼에선 컴파일 대상에서 제외.
#[cfg(target_os = "windows")]
mod titlebar_win;
// DEV-265: Linux 네이티브 GTK 아이콘 테마/버튼 순서 조회 — 내부에서
// target_os="linux" 로 gtk 의존 부분만 갈라두어 다른 플랫폼에서도 파일
// 자체는 컴파일된다(스텁 반환).
mod titlebar_linux;

use openguild_core::Store;
use openguild_core::recents::strip_verbatim_prefix;
use std::path::{Path, PathBuf};

/// CLI argv[1] 을 guild 디렉토리로 해석.
///
/// 사용자가 `openguild-gui path/to/foo.guild` (파일 더블클릭) 또는
/// `openguild-gui path/to/dir` 로 실행할 때:
/// - `.guild` 확장자 파일이면 그 파일의 부모 디렉토리를 guild 로.
/// - 디렉토리면 그대로 (안의 `.guild` 파일은 Store::open 이 검증).
///
/// 잘못된 경로 (존재 안 함 / 권한 없음) 면 `None` 반환해 폴백.
pub(crate) fn arg_to_guild_path(arg: &Path) -> Option<PathBuf> {
    if !arg.exists() {
        return None;
    }
    if arg.is_file() {
        // .guild 파일이면 부모 디렉토리. 다른 파일은 무시.
        if arg.extension().and_then(|e| e.to_str()) == Some("guild") {
            return arg.parent().map(|p| p.to_path_buf());
        }
        return None;
    }
    if arg.is_dir() {
        return Some(arg.to_path_buf());
    }
    None
}

/// BUG-301: macOS 가 알려 준 `file://` 주소들에서 **열 길드**를 고른다.
///
/// 맥에서 Finder 더블클릭은 argv 로 안 온다 — Apple Event 로 오고, Tauri 는 그것을
/// `RunEvent::Opened { urls }` 로 준다. 그래서 argv 만 보던 앱은 welcome 으로 떨어졌다.
///
/// 주소 문자열만 받는 이유는 **시험하기 위해서**다(이벤트를 만들지 않고 규칙만 확인한다).
/// 경로 해석은 argv 와 **같은 함수**(`arg_to_guild_path`)를 쓴다 — 두 길이 갈라지면 한쪽에서만
/// 되는 일이 생긴다.
///
/// **다른 OS 에서는 안 쓰인다** — 그래서 `dead_code` 가 뜨고, CI 의 `-D warnings` 가 그것을
/// 오류로 만든다(리눅스 잡에서만 났다. 맥에서 `just test` 만 돌리면 안 보인다).
/// `#[cfg(macos)]` 로 통째로 잘라 내는 대신 **어디서나 컴파일되게** 두고 경고만 끈다 —
/// 규칙을 고정한 시험이 모든 OS 에서 돌아야 리눅스에서 무심코 깨뜨리는 일이 없다.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn opened_urls_to_guild<S: AsRef<str>>(urls: &[S]) -> Option<PathBuf> {
    urls.iter().find_map(|u| {
        let p = file_url_to_path(u.as_ref())?;
        arg_to_guild_path(&p)
    })
}

/// `file:///a/b%20c.guild` → `/a/b c.guild`. 다른 스킴은 없음(우리가 여는 것은 파일뿐).
/// 윈도우 모양 `file:///C:/a/b.guild` 는 `C:/a/b.guild` — 드라이브 앞의 `/` 를 뗀다(BUG-349).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    // `file://localhost/...` 형태도 있다 — 호스트가 비었거나 localhost 면 그 뒤가 경로다.
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let decoded = percent_decode(rest);
    let b = decoded.as_bytes();
    if b.len() >= 3 && b[1].is_ascii_alphabetic() && b[2] == b':' {
        return Some(PathBuf::from(&decoded[1..]));
    }
    Some(PathBuf::from(decoded))
}

/// `%20` 같은 것만 푼다 — 의존성을 들이지 않으려고 직접 한다(짧고, 하는 일이 다 보인다).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// DEV-052 후속: 디렉토리에 길드 마커 (`.guild` 파일 또는 `.guild/` 디렉토리)
/// 가 있는지. 없으면 "이 위치 초기화?" 흐름 (`LaunchMode::Uninit`) 으로 진입.
pub(crate) fn has_guild_marker(dir: &Path) -> bool {
    // (a) `.guild` 파일 (TOML 메타) — `<name>.guild` 같은 형태 등.
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) == Some("guild") {
                return true;
            }
        }
    }
    // (b) `.guild/` 디렉토리 (quests/types/statuses 보관). init 후엔 항상 존재.
    dir.join(".guild").is_dir()
}

/// DEV-052: `openguild-gui` 시작 모드.
///
/// - `Guild(path)` — 특정 guild 의 보드 / 디테일 페이지로 진입.
/// - `Welcome` — guild 인자 없이 시작. recents 표시 화면 (`/welcome`).
/// - `Uninit(path)` — argv 로 디렉토리는 받았지만 `.guild` 파일이 없음.
///   "이 위치를 길드로 초기화할지" 확인 UI 가 떠야 함 (DEV-052 후속).
#[derive(Debug, Clone)]
pub(crate) enum LaunchMode {
    Guild(PathBuf),
    Welcome,
    Uninit(PathBuf),
}

/// guild 디렉토리 해결 — 내부 구현, 환경 의존성 명시.
///
/// 우선순위:
/// 1. **CLI argv** — `openguild-gui foo.guild` 또는 `openguild-gui /path/to/guild-dir`.
///    .guild 파일 더블클릭 (OS file association, DEV-005) 도 이 경로로 들어옴.
///    **argv 가 명시되었는데 해석 실패 시 `Err` 반환** — 잘못된 경로 시 cwd 로
///    조용히 폴백하지 않고 사용자가 인지하도록 종료.
/// 2. `OPENGUILD_GUILD` env — 테스트 / 명시 지정. 잘못된 값이면 Welcome 으로 폴백.
/// 3. 그 외 → DEV-052: **`Welcome`** (이전엔 cwd 자동 탐색 + 부트스트랩이었지만
///    사용자가 명시 안 한 경우엔 welcome 화면이 더 자연스러움).
pub(crate) fn resolve_launch_mode<I, S>(
    args: I,
    env_guild: Option<String>,
) -> Result<LaunchMode, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    // 사용자 argv — 프로그램명 (skip 1) 제외, `--` 로 시작하는 옵션 플래그 제외.
    let user_args: Vec<_> = args
        .into_iter()
        .skip(1)
        .filter(|s| !s.as_ref().to_string_lossy().starts_with("--"))
        .collect();

    // 1. argv 있으면 해석 결과가 곧 답.
    //    DEV-052 후속: 디렉토리는 있는데 .guild 가 없으면 → Uninit (확인 UI).
    if let Some(first) = user_args.first() {
        let p = Path::new(first.as_ref());
        let resolved = arg_to_guild_path(p).ok_or_else(|| {
            format!(
                "'{}' 는 올바른 guild 경로가 아닙니다. \
                 디렉토리 또는 .guild 파일을 지정하세요.",
                p.display()
            )
        })?;
        // DEV-052 후속 (4회차): `.` / 상대경로 → 절대경로 정규화.
        // Uninit prompt 에서 `.` 그대로 표시되면 어딘지 알 수 없음.
        let resolved = absolutize(&resolved);
        return Ok(if has_guild_marker(&resolved) {
            LaunchMode::Guild(resolved)
        } else {
            LaunchMode::Uninit(resolved)
        });
    }

    // 2. env
    if let Some(path) = env_guild {
        let p = PathBuf::from(path);
        if p.exists() {
            let p = absolutize(&p);
            return Ok(if has_guild_marker(&p) {
                LaunchMode::Guild(p)
            } else {
                LaunchMode::Uninit(p)
            });
        }
        // env 가 잘못된 경우는 자동 폴백.
    }

    // 3. argv / env 모두 없으면 Welcome 으로 진입.
    Ok(LaunchMode::Welcome)
}

/// DEV-444: `openguild-gui <길드> <문서번호>` 의 문서번호 — 길드 뒤 두 번째 인자.
///
/// 앞뒤 공백과 `[[…]]` 는 벗긴다(복사해 온 링크를 그대로 붙여도 된다). 길드 없이
/// 문서번호만 줄 수는 없다 — 첫 인자는 늘 길드 경로로 읽는다.
pub(crate) fn launch_doc_arg<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let doc = args
        .into_iter()
        .skip(1)
        .map(|s| s.as_ref().to_string_lossy().into_owned())
        .filter(|s| !s.starts_with("--"))
        .nth(1)?;
    let doc = doc.trim();
    let doc = doc
        .strip_prefix("[[")
        .and_then(|d| d.strip_suffix("]]"))
        .unwrap_or(doc)
        .trim();
    (!doc.is_empty()).then(|| doc.to_string())
}

/// DEV-444: 시동 때 받은 문서번호. 화면이 한 번 꺼내 가면 비운다 — 홈으로 돌아올 때마다
/// 다시 그 문서로 끌려가면 안 된다.
pub struct LaunchDoc(pub std::sync::Mutex<Option<String>>);

/// 상대 경로 (`.` / `..` / `foo` 등) → 절대 + Windows `\\?\` prefix 제거.
/// `canonicalize` 실패 시 원본 그대로 (방어적).
fn absolutize(p: &Path) -> PathBuf {
    let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy().to_string();
    PathBuf::from(strip_verbatim_prefix(&s))
}

/// DEV-052: managed state — frontend 가 invoke 로 조회하여 첫 진입 URL 결정.
pub struct LaunchInfo {
    pub mode: &'static str, // "guild" | "welcome" | "uninit"
    /// Uninit 모드일 때 사용자가 원하는 길드 path. "이 위치 초기화?" 확인 후
    /// `init_and_open_guild(path)` 호출에 사용.
    pub uninit_path: Option<PathBuf>,
}

/// BUG-041 후속: Windows release 의 `windows_subsystem = "windows"` 빌드는
/// stdout/stderr 이 부모 콘솔에서 분리됨. `AttachConsole(ATTACH_PARENT_PROCESS)`
/// 만으로는 부족 — Rust 의 stdout 핸들이 invalid 인 채라 println! 이 어디로도
/// 안 감. `CONOUT$` 파일을 열어 `SetStdHandle` 로 STDOUT/STDERR 를 redirect
/// 까지 해야 println!/eprintln! 이 콘솔에 보임.
///
/// 이미 stdout handle 이 valid (`>`/`|` 로 redirect / pipe 된 경우) 면 noop —
/// 그쪽으로 정상 흐름.
///
/// debug 빌드 / non-Windows / 부모 콘솔 없는 환경 (GUI launcher 더블클릭) 시 noop.
fn attach_parent_console() {
    #[cfg(windows)]
    unsafe {
        use std::ptr;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows_sys::Win32::System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE,
            STD_OUTPUT_HANDLE, SetStdHandle,
        };

        // stdout 이 이미 valid (redirect 등) 면 그대로 — 건드리면 그쪽으로 안 감.
        let cur = GetStdHandle(STD_OUTPUT_HANDLE);
        if !cur.is_null() && cur != INVALID_HANDLE_VALUE {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return; // 부모 콘솔 없음 — GUI launcher 등.
        }
        // `CONOUT$` (콘솔 출력 파일) 을 GENERIC_WRITE 로 open → handle 을
        // STD_OUTPUT_HANDLE / STD_ERROR_HANDLE 로 SetStdHandle.
        // GENERIC_WRITE = 0x4000_0000.
        const GENERIC_WRITE: u32 = 0x4000_0000;
        let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
        let h = CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return;
        }
        SetStdHandle(STD_OUTPUT_HANDLE, h);
        SetStdHandle(STD_ERROR_HANDLE, h);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// BUG-236 후속: placeholder 가 남긴 흔적 정리 (recents 항목 + 마커 디렉터리).
///
/// 실패해도 조용히 넘어간다 — 정리는 부가 작업이고, 이것 때문에 앱이 못 뜨면
/// 훨씬 나쁘다.
fn cleanup_welcome_placeholder_leftovers() {
    let ph = welcome_placeholder_path();

    // (1) recents 에 등록된 항목 제거.
    if let Ok(list) = openguild_core::recents::list() {
        for r in list {
            if is_welcome_placeholder(std::path::Path::new(&r.path)) {
                let _ = openguild_core::recents::remove(&r.path);
                eprintln!("[openguild-gui] BUG-236: recents 에서 placeholder 항목 제거");
            }
        }
    }

    // (2) 예전 빌드가 만든 `.guild/` 마커 제거 — 이게 남아 있으면
    //     `has_guild_marker` 가 통과해 다시 등록되는 경로가 살아난다.
    //     **placeholder 경로 하위만** 지운다(임시 디렉터리의 고정 이름).
    let marker = ph.join(".guild");
    if marker.is_dir() {
        match std::fs::remove_dir_all(&marker) {
            Ok(()) => eprintln!("[openguild-gui] BUG-236: placeholder 마커 잔재 제거"),
            Err(e) => eprintln!("[openguild-gui] warn: placeholder 마커 제거 실패 — {e}"),
        }
    }
}

/// BUG-236: Welcome / Uninit 이 in-memory Store 를 열 때 쓰는 **가짜** 길드 경로.
///
/// 진짜 길드가 아니므로 recents 등록·길드 열기 대상이 되면 안 된다. 경로 문자열이
/// 여러 곳에 흩어지면 한쪽만 고치는 사고가 나므로 여기 한 곳에서만 만든다.
/// DEV-379: 이 길드의 GUI 용 플러그인을 이벤트 출구에 꽂는다.
///
/// 길드를 열 때 한 번, 그리고 **동의가 바뀔 때마다** 다시 부른다 — 방금
/// 허용해 놓고 앱을 다시 켜야 도는 것은 고장으로 보인다. 돌 게 없으면 sink
/// 를 안 꽂으므로 `ops` 는 이벤트를 만들지도 않는다([[DEV-374]]).
/// DEV-406: 스크립트의 `notify()` 를 앱 화면으로 보낸다. 앱 핸들은 시동 뒤에 생기므로 한 번만
/// 담아 두고, 아직 없으면(시동 중) 표준 오류로 떨어진다.
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

pub struct AppNotifier;

/// DEV-479: 이 앱의 창들이 함께 쓰는 이름 — 로컬 길드의 플러그인은 어느 창이 일으켰는지 모르니 아무 창이나 답한다.
pub const LOCAL_ASK_CLIENT: &str = "app-local";

/// 화면이 듣기 전에 난 알림. 길드는 화면이 뜨기 전에 열리고 시간마다 도는 줄은 그 5초 뒤에 처음 도는데,
/// 화면이 아직 `plugin-notify` 를 듣지 않으면 보낸 알림은 그냥 사라진다 — 그 줄은 돈 것으로 적혀
/// 다음 차례(예: 내일)까지 다시 안 돈다. 그래서 화면이 준비됐다고 할 때까지([`take_early_notices`]) 모아 둔다.
/// `None` 이면 이미 준비됐다.
static EARLY: std::sync::Mutex<Option<Vec<serde_json::Value>>> =
    std::sync::Mutex::new(Some(Vec::new()));
/// 화면이 끝내 안 뜰 때 쌓이기만 하지 않게.
const MAX_EARLY: usize = 50;

/// 아직 화면이 듣지 않으면 모아 두고 `None`, 들으면 그대로 돌려준다.
fn hold_until_ready(payload: serde_json::Value) -> Option<serde_json::Value> {
    let mut early = EARLY.lock().unwrap_or_else(|e| e.into_inner());
    match early.as_mut() {
        Some(list) => {
            if list.len() < MAX_EARLY {
                list.push(payload);
            }
            None
        }
        None => Some(payload),
    }
}

/// 화면이 `plugin-notify` 를 듣기 시작했다 — 모아 둔 것을 넘기고, 그 뒤로는 바로 보낸다.
pub fn take_early_notices() -> Vec<serde_json::Value> {
    EARLY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default()
}

/// 화면으로 보내는 알림의 모양. 화면 쪽 `listenPluginNotices` 의 시험이 같은 모양을 쓴다 — 고치면 둘 다 고친다.
fn notice_payload(
    plugin: &str,
    text: &str,
    options: &openguild_core::plugins::guild::NoticeOptions,
) -> serde_json::Value {
    serde_json::json!({ "plugin": plugin, "text": text, "options": options })
}

impl openguild_core::plugins::guild::Notifier for AppNotifier {
    fn notify(&self, plugin: &str, text: &str) -> Result<(), String> {
        self.notify_with(plugin, text, &Default::default())
    }

    fn notify_with(
        &self,
        plugin: &str,
        text: &str,
        options: &openguild_core::plugins::guild::NoticeOptions,
    ) -> Result<(), String> {
        use tauri::Emitter;
        let Some(payload) = hold_until_ready(notice_payload(plugin, text, options)) else {
            return Ok(());
        };
        match APP.get() {
            Some(app) => app
                .emit("plugin-notify", payload)
                .map_err(|e| format!("알림을 화면에 못 보냈습니다: {e}")),
            None => openguild_core::plugins::guild::Stderr.notify(plugin, text),
        }
    }

    /// DEV-479: 확인 창 — 서버와 같은 중계(`plugins::asks`)에 이 앱의 이름([`LOCAL_ASK_CLIENT`])으로 묻는다.
    /// 화면은 창마다 질문을 가져가고(`wait_plugin_asks`) 먼저 답한 창의 답을 쓴다.
    fn ask(
        &self,
        plugin: &str,
        text: &str,
        options: &openguild_core::plugins::guild::AskOptions,
        _client: Option<&str>,
    ) -> Result<bool, String> {
        // 화면을 그리는 스레드에서 기다리면 창도 같이 멈춰 답할 수가 없다.
        if std::thread::current().name() == Some("main") {
            return Err(
                "화면 스레드에서는 확인 창을 기다릴 수 없습니다 — 아니요로 답했습니다".to_string(),
            );
        }
        Ok(openguild_core::plugins::asks::ask(
            LOCAL_ASK_CLIENT,
            plugin,
            text,
            options,
        ))
    }

    /// DEV-478: 플러그인 실패 — 알림함에는 코어가 이미 적었다. 화면이 바로 알게만 한다.
    fn problem(&self, text: &str) {
        use tauri::Emitter;
        if let Some(app) = APP.get() {
            let _ = app.emit("plugin-problem", serde_json::json!({ "text": text }));
        }
    }
}

pub fn install_plugins_for_gui(store: &Store) {
    // DEV-380: Welcome / Uninit 은 in-memory placeholder 이고 그 guild_root 는
    // `$TMPDIR/openguild-welcome-placeholder` 다. 리눅스에서 그 부모는 누구나
    // 쓸 수 있는 `/tmp` — 다른 프로세스가 거기 정의를 심고 이 경로가 한 번
    // 신뢰된 적이 있으면 묻지 않고 돈다. **적재 자체를 막는다**(커맨드 쪽
    // 가드만으로는 시동 경로가 안 막힌다 — 시험이 그걸 잡았다).
    if is_welcome_placeholder(&store.paths.guild_root) {
        store.events.clear_sink();
        return;
    }
    let loaded = store.install_plugins_with(
        openguild_core::plugins::Scope::Gui,
        std::sync::Arc::new(openguild_core::plugins::delivery::Outbound::new()),
        std::sync::Arc::new(AppNotifier),
    );
    for (name, why) in &loaded.errors {
        eprintln!("[openguild-gui] warn: 플러그인 '{name}' 를 못 읽었습니다 — {why}");
    }
    if !loaded.needs_consent.is_empty() {
        eprintln!(
            "[openguild-gui] 플러그인 {} 개가 동의 전이라 돌지 않습니다 (관리 → 플러그인 에서 허용)",
            loaded.needs_consent.len()
        );
    }
}

pub fn welcome_placeholder_path() -> std::path::PathBuf {
    std::env::temp_dir().join("openguild-welcome-placeholder")
}

/// BUG-236: 그 placeholder 경로인가? 비교는 정규화한 문자열로 한다
/// (`/private/var/...` ↔ `/var/...` 같은 심볼릭 링크 차이를 흡수).
pub fn is_welcome_placeholder(p: &std::path::Path) -> bool {
    placeholder_key(p) == placeholder_key(&welcome_placeholder_path())
}

/// BUG-270: 비교용 정규 표기. **부모를 정규화하고 이름을 붙인다.**
///
/// 경로 자신을 `canonicalize` 하면 **없을 때 실패해서 원문이 그대로 남는다.**
/// placeholder 는 `temp_dir()` 안의 고정 경로라 있다가 없어지는데, 그때마다
/// 답이 달라졌다:
///
/// - recents 에는 정규 표기(`/private/var/...`)로 저장된다.
/// - 정리 시점에는 그 디렉터리가 이미 없다 → 오른쪽은 `/var/...` 로 남는다.
/// - 둘이 달라 판정이 false → **잔재 항목이 영영 안 지워진다**([[BUG-236]] 재발).
///
/// 테스트에서는 같은 이유로 macOS CI 만 간헐 실패했다 — 병렬로 도는 다른
/// 테스트가 그 디렉터리를 만들고 지우는 사이에 두 번의 `canonicalize` 가
/// 서로 다른 답을 냈다. 리눅스는 `/tmp` 가 심볼릭 링크가 아니라 안 드러난다.
///
/// 부모(`temp_dir()`)는 항상 존재하므로 여기서는 존재 여부가 결과를 바꾸지
/// 않는다 — 경합도 함께 사라진다.
fn placeholder_key(p: &std::path::Path) -> String {
    let parent = p.parent().unwrap_or(p);
    let canon = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    let joined = match p.file_name() {
        Some(name) => canon.join(name),
        None => canon,
    };
    openguild_core::recents::normalize_abs(&joined)
}

/// DEV-368: 패닉을 **파일에도** 남긴다.
///
/// Tauri 커맨드가 패닉하면 invoke 가 거부되지도 끝나지도 않는다 — 화면에는
/// 아무 신호가 없고, 기본 패닉 훅이 찍는 stderr 는 `.app` 으로 실행하면
/// 사실상 사라진다. 그러면 "가끔 멈춘다" 는 신고만 남고 원인을 되짚을 단서가
/// 없다.
///
/// 기본 훅을 대체하지 않고 **덧붙인다** — 개발 중 콘솔 출력은 그대로 두고
/// 파일에 한 줄 더 남기는 쪽이 안전하다.
fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "(위치 불명)".into());
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(문자열이 아닌 패닉 페이로드)".into());
        if let Some(path) = panic_log_path() {
            let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                use std::io::Write;
                let _ = writeln!(
                    f,
                    "[{}] {loc} — {msg}",
                    openguild_core::time::now_local_iso8601()
                );
            }
        }
        default_hook(info);
    }));
}

/// 패닉 로그 위치 — 설정과 같은 곳(`~/.openguild/`)에 둔다.
/// `OPENGUILD_HOME` 을 존중하므로 테스트가 실 홈을 건드리지 않는다.
fn panic_log_path() -> Option<std::path::PathBuf> {
    openguild_core::user_dirs::openguild_home()
        .ok()
        .map(|h| h.join("panic.log"))
}

/// BUG-260: 자식 창(문서 단일 보기) 라벨인가.
///
/// 라벨은 frontend 의 `lib/utils/open-item.ts` 가 `item-{ts}-{seq}` 로 만든다
/// ([[DEV-255]]). **접두사가 계약이다** — 여기와 저기가 갈리면 메인을 닫아도
/// 자식이 남거나(접두사 불일치), 엉뚱한 창이 닫힌다(너무 헐거운 판정).
/// frontend 의 `stores/windowKind.ts` 도 같은 접두사로 자식 여부를 본다.
pub fn is_child_window_label(label: &str) -> bool {
    label.starts_with(CHILD_WINDOW_PREFIX)
}

/// 이 창이 닫힐 때 자식 창들도 함께 닫아야 하나.
///
/// 메인 창일 때만이다. 자식 창을 닫는 것이 다른 창을 끌고 들어가면 안 된다.
pub fn closes_children(label: &str) -> bool {
    label == MAIN_WINDOW_LABEL
}

/// Tauri 가 설정의 첫 창에 붙이는 기본 라벨. `setup` 의 `get_webview_window`
/// (BUG-142)도 같은 값을 쓴다.
const MAIN_WINDOW_LABEL: &str = "main";
const CHILD_WINDOW_PREFIX: &str = "item-";

pub fn run() {
    install_panic_hook();
    // BUG-144: Linux(WebKitGTK) 전반 버벅임 완화 — WebKitGTK 2.4x 의 DMABUF
    // renderer 가 특정 드라이버(특히 NVIDIA/일부 Mesa) 조합에서 GPU 가속이
    // 깨져 소프트웨어 합성으로 떨어지며 캔버스(보드)·스크롤 전반이 심하게
    // 느려지는 것으로 널리 보고됨(Tauri 커뮤니티 표준 완화책). 사용자가
    // 직접 지정한 경우는 존중하고, 미지정일 때만 비활성.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        // SAFETY: 다른 스레드가 생기기 전(run 최초 진입)에 1회 설정.
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }

    // BUG-041 후속: `--version` / `--help` 짧은 flag 처리.
    // Tauri 시동 전에 stdout 으로 답하고 종료 — launcher / 스크립트 친화.
    //
    // Windows release 는 windows_subsystem="windows" 로 빌드되어 cmd 에서 직접
    // 실행 시 stdout 이 부모 콘솔에서 detach (cmd 가 즉시 prompt 복귀).
    // `attach_parent_console()` 로 부모 콘솔 attach 후 stdout/stderr redirect.
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--version" | "-V" => {
                attach_parent_console();
                println!("openguild-gui {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--help" | "-h" => {
                attach_parent_console();
                println!(
                    "openguild-gui — desktop GUI\n\
                     \n\
                     Usage:\n  \
                       openguild-gui [GUILD_PATH [DOC]]\n\
                     \n\
                     GUILD_PATH 가 디렉토리 / `.guild` 파일이면 해당 길드로 시동.\n\
                     미지정 시 welcome 화면.\n\
                     DOC 를 주면 홈 대신 그 문서를 연다 — DEV-001 · C-001 · BOOK-001 ·\n\
                     규칙 이름. `rule:이름` 처럼 종류를 붙여도 된다.\n\
                     \n\
                     Env:\n  \
                       OPENGUILD_GUILD=PATH  argv 대신 환경변수로 길드 지정.\n\
                     \n\
                     Flags:\n  \
                       -V, --version   버전 출력 후 종료\n  \
                       -h, --help      이 도움말 출력 후 종료"
                );
                std::process::exit(0);
            }
            _ => {}
        }
    }

    let launch_mode =
        match resolve_launch_mode(std::env::args_os(), std::env::var("OPENGUILD_GUILD").ok()) {
            Ok(m) => m,
            Err(msg) => {
                eprintln!("[openguild-gui] error: {msg}");
                std::process::exit(2);
            }
        };

    // BUG-041: Welcome / Uninit 모드는 진짜 길드 없이 시동 — 디스크에 placeholder
    // DB 를 만들면 그 DB 가 binary 의 schema 만큼 migrate 된 채 영구 남아, 이후
    // 더 이전 (mig 모르는) binary 가 같은 placeholder 를 열면 brick. → Welcome
    // /Uninit 은 **in-memory DB** 로 시동, 디스크 placeholder 안 만듦. 사용자가
    // 실제 길드를 선택하면 commands 가 file-backed Store 로 swap.
    let (mode_label, store_path, uninit_path) = match &launch_mode {
        LaunchMode::Guild(p) => ("guild", Some(p.clone()), None),
        LaunchMode::Welcome => ("welcome", None, None),
        LaunchMode::Uninit(p) => ("uninit", None, Some(p.clone())),
    };
    let launch_info = LaunchInfo {
        mode: mode_label,
        uninit_path,
    };
    // DEV-444: 길드를 열 때만 — 시작 화면 · 초기화 확인에는 열 문서가 없다.
    let launch_doc = LaunchDoc(std::sync::Mutex::new(
        store_path
            .as_ref()
            .and_then(|_| launch_doc_arg(std::env::args_os())),
    ));
    eprintln!(
        "[openguild-gui] launch mode: {} (path: {})",
        launch_info.mode,
        store_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<in-memory>".into())
    );

    // Store::open 은 async — Tauri 의 async runtime 으로 동기 실행.
    let store = tauri::async_runtime::block_on(async {
        match &store_path {
            Some(p) => Store::open(p).await,
            // BUG-041: Welcome / Uninit 은 in-memory — paths 인자는 임시
            // placeholder (디렉토리 만들기 위함이지만 in-memory pool 은 디스크
            // 에 안 씀).
            None => {
                let tmp = welcome_placeholder_path();
                Store::open_in_memory(&tmp).await
            }
        }
    })
    .expect("Store::open 실패 — guild 디렉토리 손상 또는 권한 없음");

    // DEV-299: GUI 도 장수 프로세스 — auto-snapshot 을 백그라운드로 돌려
    // 상태 변경/관계 변경이 스냅샷 생성(~2초) 때문에 멈추지 않게 한다.
    store.set_background_snapshots(true);

    // DEV-379: `scope: ["gui"]` 플러그인을 꽂는다. 동의 전인 것은 여기서
    // 걸러지고, 설정 화면에서 허용하면 즉시 다시 꽂힌다.
    install_plugins_for_gui(&store);
    // DEV-479: 화면이 질문을 가지러 오기 전(시동 직후의 `every` 줄)에도 물을 수 있게 — 화면은 곧 온다.
    openguild_core::plugins::asks::touch(LOCAL_ASK_CLIENT);

    // BUG-236 후속: 이미 등록돼 버린 placeholder 항목과, 예전 빌드가 남긴 마커
    // 잔재를 시동 때 한 번 치운다.
    //
    // 1차 수정은 "앞으로 안 생기게" 만 했다. 그런데 그 이전 빌드를 쓰던 환경에는
    // recents 항목과 `.guild/` 마커가 이미 남아 있고, **아무도 지우지 않는다** —
    // 사용자 입장에선 고쳤다는데 목록에 계속 보인다. 스스로 치워야 끝난다.
    cleanup_welcome_placeholder_leftovers();

    // Recent guild 자동 등록 (DEV-006). Welcome / Uninit 은 placeholder 라 등록 안 함.
    if let Some(p) = &store_path
        && let Err(e) = openguild_core::recents::add(p)
    {
        eprintln!("[openguild-gui] warn: recents 갱신 실패 — {e:#}");
    }

    // BUG-049 / DEV-121: 시동 시 외부 편집 sync. 사용자가 CLI / 외부 편집으로
    // 파일을 바꿨다면 index.db 가 stale.
    //
    // DEV-121: `incremental::sync_on_open` — modified file 들 cheap UPDATE +
    // 필요 시 풀 reindex fallback. 대부분 case 가 빠름 (stat() 만으로 감지).
    // Welcome / Uninit 은 in-memory 라 sync 없음.
    if store_path.is_some() {
        match tauri::async_runtime::block_on(openguild_core::incremental::sync_on_open(&store)) {
            Ok((inc, Some(rep))) => eprintln!(
                "[openguild-gui] incremental {} + full reindex: {} quests / {} deps / {} campaigns",
                inc.updated, rep.quests_loaded, rep.dependencies_loaded, rep.campaigns_loaded
            ),
            Ok((inc, None)) if inc.updated > 0 => {
                eprintln!(
                    "[openguild-gui] incremental sync: {} quests updated",
                    inc.updated
                )
            }
            Ok(_) => {}
            Err(e) => eprintln!("[openguild-gui] warn: sync_on_open 실패 — {e:#}"),
        }
    }

    // DEV-247: 번들 문서(설치 폴더 docs/)를 ~/.openguild/docs/ 로 동기화 —
    // 에이전트가 설치 폴더(%LOCALAPPDATA%) 접근에서 샌드박스 권한 문제를
    // 겪는 것 회피(admin 보고). 첫 실행 복사 + 앱 업데이트 후 갱신 반영.
    // 개발 실행(docs/ 없음)이나 실패는 조용히 skip — 부가 기능.
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        match openguild_core::user_dirs::sync_bundled_docs(&dir.join("docs")) {
            Ok(n) if n > 0 => {
                eprintln!("[openguild-gui] bundled docs synced to ~/.openguild/docs ({n} files)")
            }
            Ok(_) => {}
            Err(e) => eprintln!("[openguild-gui] warn: docs sync 실패 — {e:#}"),
        }
        // DEV-264: 배포용 스킬(Claude Code plugin marketplace 구조)을
        // ~/.openguild/skill-marketplace/ 로 동기화 — 사용자가 `/plugin
        // marketplace add ~/.openguild/skill-marketplace` 로 등록 가능.
        match openguild_core::user_dirs::sync_bundled_skill_marketplace(&dir.join("skills")) {
            Ok(n) if n > 0 => {
                eprintln!(
                    "[openguild-gui] bundled skills synced to ~/.openguild/skill-marketplace ({n} files)"
                )
            }
            Ok(_) => {}
            Err(e) => eprintln!("[openguild-gui] warn: skills sync 실패 — {e:#}"),
        }
    }

    // DEV-087: setup closure 로 넘길 asset scope 대상 — 길드 root.
    let asset_scope_path = store_path.clone();

    tauri::Builder::default()
        // DEV-053: 디렉토리 선택 dialog — Welcome 의 "폴더 열기".
        .plugin(tauri_plugin_dialog::init())
        // DEV-063: auto-update — updater (체크/다운로드/설치) + process (relaunch).
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        // BUG-040: 외부 링크 시스템 브라우저로.
        .plugin(tauri_plugin_opener::init())
        .manage(store)
        .manage(launch_info)
        .manage(launch_doc)
        .invoke_handler(tauri::generate_handler![
            // DEV-379: 플러그인 — 이 기계에서 남의 코드를 돌릴지 정한다.
            commands::plugin_status,
            commands::plugin_allow,
            commands::plugin_revoke,
            commands::plugin_allow_all,
            commands::plugin_revoke_all,
            commands::plugin_set_auto_allow,
            // DEV-400 / DEV-394: 길드 밖 플러그인 + 다시 읽기.
            commands::plugin_sources,
            commands::plugin_add_folder,
            commands::plugin_use,
            commands::plugin_stop_using,
            commands::plugin_source_remove,
            commands::plugin_reload,
            commands::plugin_set_value,
            commands::launch_mode,
            commands::take_launch_doc,
            commands::current_guild_path,
            commands::current_guild_name,
            // BUG-041: DB schema 가 binary 보다 새로운지 — banner 표시용.
            commands::get_db_schema_status,
            // BUG-170: 디버그 빌드 여부(프런트 디버그 훅 노출 조건).
            commands::is_debug_build,
            commands::inspect_guild_path,
            commands::open_guild_in_current_window,
            commands::init_and_open_guild,
            // meta
            commands::list_quest_types,
            commands::list_quest_statuses,
            // quests (read)
            commands::list_quests,
            commands::search_docs,
            commands::query_highlights,
            commands::search_comments,
            commands::list_deleted_quests,
            commands::get_quest,
            commands::get_quest_by_slug,
            commands::add_quest_attachment,
            commands::remove_quest_attachment,
            commands::add_campaign_attachment,
            commands::remove_campaign_attachment,
            commands::add_book_attachment,
            commands::remove_book_attachment,
            commands::list_quest_candidates,
            commands::list_quest_positions,
            // DEV-478: 알림함
            commands::get_notices,
            commands::mark_notices_seen,
            commands::dismiss_notice,
            commands::clear_notices,
            commands::plugin_notices_ready,
            // DEV-495: 파일 변화 → 화면
            commands::watch_guild_changes,
            commands::wait_plugin_asks,
            commands::fire_guild_entered,
            commands::answer_plugin_ask,
            // DEV-443: 개인 형광펜
            commands::list_highlights,
            commands::add_highlight,
            commands::edit_highlights,
            commands::remove_highlight,
            commands::list_quest_dependencies,
            commands::list_quest_history,
            // quests (mutation)
            commands::create_quest,
            commands::update_quest,
            commands::change_quest_status,
            commands::change_quest_parent,
            // DEV-076 / BUG-031: 희망 / 필수 기한 — Tauri transport invoke.
            commands::set_quest_due_dates,
            // DEV-068: tag 전체 교체.
            commands::set_quest_tags,
            commands::edit_quest_tags,
            commands::change_quest_type,
            commands::delete_quest,
            commands::restore_quest,
            commands::add_prerequisite,
            commands::remove_prerequisite,
            commands::update_quest_position,
            commands::update_quest_positions,
            // admin
            commands::admin_create_snapshot,
            // BUG-274: 앱의 언어를 Rust 쪽에도.
            commands::set_locale,
            // DEV-436: 길드 밖 백업 파일로 복원.
            commands::admin_inspect_backup_file,
            commands::admin_restore_backup_file,
            commands::admin_list_snapshots,
            commands::admin_delete_snapshot,
            commands::admin_restore,
            commands::admin_check_drift,
            commands::admin_reindex,
            // DEV-162: 런타임 정비 (vacuum / journal tail).
            commands::admin_vacuum,
            commands::admin_journal_tail,
            commands::list_problem_files,
            // admin meta (DEV-014)
            commands::admin_list_types,
            commands::admin_create_type,
            commands::admin_update_type,
            commands::admin_delete_type,
            commands::admin_list_statuses,
            commands::admin_create_status,
            commands::admin_update_status,
            commands::admin_delete_status,
            // DEV-068: tag defs
            commands::admin_list_tag_defs,
            commands::admin_upsert_tag_def,
            commands::admin_delete_tag_def,
            // recents (DEV-006)
            commands::list_recents,
            commands::clear_recents,
            commands::remove_recent,
            // campaigns (DEV-011)
            commands::list_campaigns,
            commands::create_campaign,
            commands::get_campaign,
            commands::update_campaign,
            commands::delete_campaign,
            commands::campaign_history,
            // DEV-249: 커스텀 테마 프리셋 파일 IO.
            commands::load_custom_themes,
            commands::save_custom_themes,
            commands::campaign_link_quest,
            commands::campaign_unlink_quest,
            commands::campaign_checklist_add,
            commands::campaign_checklist_set,
            commands::campaign_checklist_rm,
            commands::list_campaign_all_summaries,
            commands::list_campaign_active_summaries,
            commands::list_campaign_upcoming_summaries,
            commands::list_campaigns_for_quest,
            // DEV-016: 길드 규칙.
            commands::get_rules,
            commands::set_rules,
            // DEV-016 (multi-file): 다중 규칙 CRUD.
            commands::list_rules,
            commands::get_rule,
            commands::rule_history,
            commands::set_rule,
            commands::create_rule,
            commands::delete_rule,
            commands::rename_rule,
            commands::set_rule_tags,
            commands::edit_rule_tags,
            // DEV-217: 도서관.
            commands::list_books,
            commands::get_book,
            commands::library_history,
            commands::create_book,
            commands::update_book,
            commands::delete_book,
            commands::set_book_tags,
            commands::edit_book_tags,
            // DEV-239: 도서관 폴더.
            commands::list_library_folders,
            commands::create_library_folder,
            commands::move_library_folder,
            commands::delete_library_folder,
            // DEV-167: 작업 기록.
            commands::worklog_activities,
            commands::worklog_summary,
            commands::worklog_note_get,
            commands::worklog_note_set,
            commands::worklog_notes,
            // DEV-012 / DEV-094: 메모 (단일 텍스트) + 댓글 (entry 단위).
            commands::get_memo,
            commands::set_memo,
            commands::list_comments,
            commands::add_comment,
            commands::update_comment,
            commands::delete_comment,
            commands::toggle_comment_reaction,
            commands::toggle_comment_discussion,
            commands::toggle_comment_resolved,
            commands::toggle_comment_pinned,
            // DEV-100: 캠페인 댓글 / 메모.
            commands::list_campaign_comments,
            commands::add_campaign_comment,
            commands::update_campaign_comment,
            commands::delete_campaign_comment,
            commands::toggle_campaign_comment_reaction,
            commands::toggle_campaign_comment_pinned,
            commands::get_campaign_memo,
            commands::set_campaign_memo,
            // DEV-087: 캠페인 배너 이미지 (파일 선택은 frontend dialog plugin).
            commands::set_campaign_banner,
            commands::clear_campaign_banner,
            // DEV-060: 퀘스트 템플릿 (NewQuestModal 의 선택 dropdown).
            commands::list_templates,
            // DEV-158: 현재 입력을 템플릿으로 저장.
            commands::save_template,
            // DEV-069: 본문 첨부 (paste / drag&drop 업로드).
            commands::save_attachment,
            commands::save_attachment_from_path,
            // DEV-323: 진행 중 업로드 취소.
            commands::cancel_attachment_upload,
            // BUG-081: 첨부 열기(미리보기) / 다운로드(복사).
            commands::list_backlinks,
            commands::open_guild_file,
            commands::copy_guild_file,
            // REQ-028: 도서관을 파일 시스템으로 — 폴더 구조 그대로.
            commands::library_export,
            commands::library_copy_to_clipboard,
            // DEV-265: 커스텀 타이틀바 창 컨트롤 — Windows Snap Layout
            // 히트테스트 / Linux 네이티브 아이콘 테마 조회.
            commands::set_maximize_hit_rect,
            commands::get_native_titlebar_style,
        ])
        // DEV-087: asset protocol scope — 길드 경로가 동적이라 (사용자가 임의
        // 폴더 open) config scope 대신 런타임 allow. `.guild/assets/` 의 배너
        // 이미지와 (DEV-069) 본문 로컬 이미지를 convertFileSrc 로 표시 가능.
        //
        // BUG-223: guild_root 자체가 아니라 **`guild_root/.guild`** 를
        // allow_directory 해야 한다. Tauri 의 asset scope 매칭은
        // require_literal_leading_dot 이 Unix 기본값 true 라 `*`/`**` 와일드
        // 카드가 `.` 로 시작하는 경로 컴포넌트(`.guild`)를 건너뛰지 못한다 —
        // guild_root 기준으로 허용하면 그 아래 `.guild/**` 전체가 매칭 안 돼
        // 첨부/본문 이미지가 전부 깨졌다. `.guild` 를 패턴에 리터럴로 넣어야
        // (와일드카드가 아니라 실제 문자로 존재) 옵션과 무관하게 매칭된다.
        // BUG-260(admin 보고): 메인 창을 닫아도 자식 창이 남았다.
        //
        // 지금까지 창 이벤트 처리가 **아예 없었다.** 자식 창은 자기 생명주기대로
        // 남고, 창이 하나라도 살아 있으면 프로세스도 계속 산다 — 사용자에겐
        // "껐는데 안 꺼진" 상태다.
        //
        // `Destroyed` 가 아니라 `CloseRequested` 에서 처리한다. 이미 닫힌 뒤면
        // 늦다 — 그 사이 자식만 남은 순간이 생긴다.
        .on_window_event(|window, event| {
            if !matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
                return;
            }
            if !closes_children(window.label()) {
                return;
            }
            use tauri::Manager;
            // `webview_windows()` 는 복제본을 준다 — 순회 중에 닫아도 안전하다.
            for (label, child) in window.app_handle().webview_windows() {
                if !is_child_window_label(&label) {
                    continue;
                }
                if let Err(e) = child.close() {
                    // 하나가 실패해도 나머지는 계속 닫는다. 메인의 닫힘을
                    // 막지도 않는다 — 그러면 앱이 안 꺼지는 더 나쁜 상태가 된다.
                    eprintln!("[openguild-gui] warn: BUG-260 자식 창 닫기 실패 ({label}) — {e:#}");
                }
            }
        })
        .setup(move |app| {
            // DEV-406: 플러그인 알림을 띄울 창을 이때 잡아 둔다.
            let _ = APP.set(app.handle().clone());
            if let Some(p) = &asset_scope_path {
                use tauri::Manager;
                let scope = app.asset_protocol_scope();
                if let Err(e) = scope.allow_directory(p.join(".guild"), true) {
                    eprintln!("[openguild-gui] warn: asset scope allow 실패 — {e:#}");
                }
            }
            // BUG-142: 독바 아이콘 매칭 — `tauri.linux.conf.json` 에서 메인
            // 창을 `visible: false` 로 만들어뒀으므로, 아직 화면에 매핑되기
            // 전에 `_GTK_APPLICATION_ID` 를 쓰고 나서 여기서 직접 보여준다
            // (타이밍 이유는 titlebar_linux::set_gtk_application_id 참조).
            #[cfg(target_os = "linux")]
            {
                use tauri::Manager;
                if let Some(w) = app.get_webview_window("main") {
                    if let Ok(gtk_win) = w.gtk_window() {
                        titlebar_linux::set_gtk_application_id(&gtk_win, "openguild");
                    }
                    if let Err(e) = w.show() {
                        eprintln!("[openguild-gui] warn: BUG-142 창 show 실패 — {e:#}");
                    }
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        // BUG-301: 맥에서 `.guild` 더블클릭은 **argv 로 안 온다** — Finder 가 Apple Event 로
        // 알리고, Tauri 는 그것을 `RunEvent::Opened` 로 준다. 그 처리가 없어서 늘 welcome 이
        // 떴다. 앱이 이미 떠 있을 때도 여기로 오므로, 창을 새로 띄우지 않고 그 길드로 바꾼다.
        .run(|app_handle, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &event {
                let strs: Vec<String> = urls.iter().map(|u| u.to_string()).collect();
                match opened_urls_to_guild(&strs) {
                    Some(path) => {
                        if let Err(e) = commands::open_guild_in_current_window(
                            app_handle.clone(),
                            path.display().to_string(),
                            None,
                        ) {
                            eprintln!("[openguild-gui] .guild 열기 실패 — {e}");
                        }
                    }
                    None => eprintln!("[openguild-gui] 열 수 없는 항목: {strs:?}"),
                }
            }
            let _ = (app_handle, event);
        });
}

#[cfg(test)]
mod plugin_ipc_tests;

#[cfg(test)]
mod tests {
    /// 화면이 듣기 전의 알림은 모아 두었다가 한 번 넘기고, 그 뒤로는 바로 보낸다.
    #[test]
    fn notices_before_the_screen_listens_are_kept_for_it() {
        let a = serde_json::json!({ "plugin": "daily", "text": "a" });
        assert_eq!(super::hold_until_ready(a.clone()), None);
        assert_eq!(super::take_early_notices(), vec![a.clone()]);
        assert_eq!(super::hold_until_ready(a.clone()), Some(a));
        assert!(super::take_early_notices().is_empty());
    }

    /// 없는 옵션은 칸째 빠져야 한다. `null` 로 가면 화면이 `seconds: null` 을 0초(닫을 때까지)로,
    /// `comment: null` 을 `?comment=null` 로 읽는다.
    #[test]
    fn notice_payload_is_what_the_screen_reads() {
        use openguild_core::plugins::guild::NoticeOptions;
        assert_eq!(
            super::notice_payload("p", "글", &NoticeOptions::default()),
            serde_json::json!({ "plugin": "p", "text": "글", "options": {} })
        );
        let full = NoticeOptions {
            seconds: Some(10.0),
            open: Some("DEV-001".into()),
            comment: Some(3),
            icon: Some("created".into()),
        };
        assert_eq!(
            super::notice_payload("p", "글", &full),
            serde_json::json!({
                "plugin": "p",
                "text": "글",
                "options": { "seconds": 10.0, "open": "DEV-001", "comment": 3, "icon": "created" }
            })
        );
    }

    // BUG-260: 메인 창을 닫으면 자식 창도 닫힌다.
    //
    // 창 이벤트 자체는 GUI 없이 못 돌리므로, **판정 두 개**를 고정한다.
    // 판정이 어긋나면 증상이 곧바로 돌아온다 — 접두사가 갈리면 자식이 남고,
    // `closes_children` 이 헐거워지면 자식 창을 닫을 때 다른 창까지 끌려간다.
    /// BUG-301: 맥에서 `.guild` 더블클릭은 argv 가 아니라 Apple Event 로 온다. 이벤트 자체는
    /// GUI 없이 못 만들지만, **주소를 길드로 바꾸는 규칙**은 여기서 고정할 수 있다.
    #[test]
    fn a_windows_file_url_becomes_a_drive_path() {
        // BUG-349: `file:///C:/…` 의 드라이브 앞 `/` 를 뗀다 — 남기면 윈도우에서 `\C:\…` 라는 없는 경로가 된다.
        assert_eq!(
            crate::file_url_to_path("file:///C:/Users/me/%EB%82%B4%20%EA%B8%B8%EB%93%9C.guild"),
            Some(std::path::PathBuf::from("C:/Users/me/내 길드.guild"))
        );
        assert_eq!(
            crate::file_url_to_path("file:///a/b%20c.guild"),
            Some(std::path::PathBuf::from("/a/b c.guild"))
        );
        assert_eq!(crate::file_url_to_path("file://C:\\x.guild"), None);
    }

    #[test]
    fn opened_urls_resolve_to_the_same_guild_as_argv() {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("og-opened-{ns}-{}", {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        }));
        let inner = dir.join("내 길드");
        std::fs::create_dir_all(&inner).unwrap();
        let marker = inner.join("내 길드.guild");
        std::fs::write(&marker, "name = \"내 길드\"\n").unwrap();

        // BUG-349: 주소는 OS 에 맞는 모양으로 — 윈도우는 `file:///C:/…`(예전엔 `file://C:\…` 를 만들어 윈도우에서 깨졌다).
        let file_url = |p: &std::path::Path| {
            let s = p
                .display()
                .to_string()
                .replace('\\', "/")
                .replace(' ', "%20");
            if s.starts_with('/') {
                format!("file://{s}")
            } else {
                format!("file:///{s}")
            }
        };
        let url = file_url(&marker);
        // 파일을 가리키면 그 부모 폴더가 길드다 — argv 경로와 같은 답.
        assert_eq!(
            crate::opened_urls_to_guild(std::slice::from_ref(&url)),
            crate::arg_to_guild_path(&marker),
            "Apple Event 와 argv 가 다른 답을 낸다"
        );
        assert_eq!(crate::opened_urls_to_guild(&[url]), Some(inner.clone()));

        // 폴더를 그대로 던져도 된다(Finder 에서 폴더를 앱에 떨어뜨리는 경우).
        let dir_url = file_url(&inner);
        assert_eq!(crate::opened_urls_to_guild(&[dir_url]), Some(inner));

        // 열 수 없는 것은 조용히 `None` — welcome 으로 두는 편이 낫다.
        assert_eq!(
            crate::opened_urls_to_guild(&["file:///없는/경로.guild"]),
            None
        );
        assert_eq!(
            crate::opened_urls_to_guild(&["https://example.test/x.guild"]),
            None
        );
        assert_eq!(crate::opened_urls_to_guild::<&str>(&[]), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn child_window_label_matches_frontend_contract() {
        // frontend 의 `open-item.ts` 가 만드는 실제 형태.
        assert!(crate::is_child_window_label("item-1788084736240-0"));
        assert!(crate::is_child_window_label("item-0-0"));
        // 메인은 자식이 아니다.
        assert!(!crate::is_child_window_label("main"));
        // 접두사를 포함만 해서는 안 된다 — 시작해야 한다.
        assert!(!crate::is_child_window_label("not-item-1"));
        assert!(!crate::is_child_window_label(""));
    }

    #[test]
    fn only_main_window_closes_children() {
        assert!(crate::closes_children("main"));
        // 자식 창을 닫는 것이 형제 창을 끌고 들어가면 안 된다.
        assert!(!crate::closes_children("item-1788084736240-0"));
        assert!(!crate::closes_children("other"));
    }

    /// 두 판정은 서로 배타적이어야 한다. 한 라벨이 "메인이면서 자식" 이면
    /// 자식 창 하나를 닫을 때 나머지가 전부 딸려 닫힌다.
    #[test]
    fn main_and_child_predicates_are_disjoint() {
        for label in ["main", "item-1-0", "item-", "other", ""] {
            assert!(
                !(crate::closes_children(label) && crate::is_child_window_label(label)),
                "라벨 {label:?} 가 메인이자 자식으로 판정됐다"
            );
        }
    }

    // BUG(admin 보고): Welcome 화면에서 만들어진 히스토리 항목이 placeholder 를
    // "현재 길드" 로 표식해, 뒤로가기로 그 항목에 가면 그 경로를 길드로 열려다
    // 거부되고 "히스토리의 길드를 열지 못했습니다" 토스트가 떴다.
    // frontend 가 지켜야 했던 주석 계약을 백엔드에서 강제한다(BUG-136 과 동형).
    #[test]
    fn guild_path_for_frontend_hides_welcome_placeholder() {
        let ph = crate::welcome_placeholder_path();
        assert_eq!(
            crate::commands::guild_path_for_frontend(&ph),
            "",
            "placeholder 는 빈 문자열이어야 한다 — frontend 가 '길드 없음' 으로 읽는다"
        );
    }

    #[test]
    fn guild_path_for_frontend_passes_real_path_through() {
        let real = std::path::Path::new("/tmp/some-real-guild");
        assert_eq!(
            crate::commands::guild_path_for_frontend(real),
            "/tmp/some-real-guild"
        );
    }

    use super::*;

    /// BUG-236 후속: placeholder 경로 판별. 경로 문자열이 흩어지면 한쪽만
    /// 고치는 사고가 나므로, 판별이 실제로 그 경로를 집는지 고정해 둔다.
    #[test]
    fn detects_welcome_placeholder_path() {
        let ph = welcome_placeholder_path();
        assert!(is_welcome_placeholder(&ph), "placeholder 자신을 못 알아봄");
        // 심볼릭 링크 차이(/var ↔ /private/var)를 흡수하는지 — mac 에서 실제로
        // 두 표기가 다 나온다.
        let alt = std::path::Path::new("/private").join(ph.strip_prefix("/").unwrap_or(&ph));
        if alt.exists() || ph.starts_with("/var") {
            assert!(is_welcome_placeholder(&alt) || is_welcome_placeholder(&ph));
        }
    }

    /// BUG-270: 비교 표기는 **디렉터리 존재 여부와 무관해야 한다.**
    ///
    /// 예전 구현은 경로 자신을 `canonicalize` 했는데, 없으면 실패해서 원문이
    /// 그대로 남았다. placeholder 는 `temp_dir()` 안의 고정 경로라 있다가
    /// 없어지므로 답이 흔들렸다:
    ///
    /// - recents 에는 정규 표기(`/private/var/...`)로 저장된다.
    /// - 정리 시점에는 그 디렉터리가 이미 없다 → 다른 쪽은 `/var/...`.
    /// - 둘이 달라 판정 실패 → 잔재 항목이 안 지워진다(BUG-236 재발).
    ///
    /// macOS CI 가 이 성질 때문에 간헐 실패했다 — 병렬로 도는
    /// `cleanup_removes_leftover_marker_dir` 가 그 디렉터리를 만들고 지우는
    /// 사이에 두 번의 `canonicalize` 가 서로 다른 답을 냈다.
    ///
    /// **placeholder 경로를 쓰지 않는다.** 그걸 쓰면 이 테스트도 같은 경합에
    /// 걸려 결과가 흔들린다(실제로 처음엔 그렇게 썼다가, 병렬 테스트가 마침
    /// 디렉터리를 만들어 둔 순간에 통과해 버렸다). 아무도 건드리지 않는
    /// 이름으로 **불변식만** 고정한다.
    #[test]
    fn placeholder_key_is_independent_of_existence() {
        let tmp = std::env::temp_dir();
        let canon_tmp = std::fs::canonicalize(&tmp).expect("temp_dir 은 항상 존재한다");
        // 존재하지 않는 이름 — 이 테스트 전용.
        const NAME: &str = "openguild-bug270-absent";
        let raw = tmp.join(NAME);
        let canon = canon_tmp.join(NAME);
        assert!(!raw.exists(), "이 테스트는 없는 경로를 전제로 한다");
        assert_eq!(
            placeholder_key(&raw),
            placeholder_key(&canon),
            "같은 위치의 두 표기(/var ↔ /private/var)가 다른 키가 됐다 — \
             경로가 없을 때 canonicalize 가 실패해 원문이 남으면 이렇게 된다"
        );
    }

    /// 진짜 길드 경로는 placeholder 로 오인하면 안 된다.
    #[test]
    fn real_guild_path_is_not_placeholder() {
        let dir = fresh_tmp("not-placeholder");
        assert!(!is_welcome_placeholder(&dir));
    }

    /// 잔재 마커를 실제로 지우는지. (recents 는 사용자 홈을 건드리므로
    /// 여기서는 마커 정리만 검증한다.)
    #[test]
    fn cleanup_removes_leftover_marker_dir() {
        let ph = welcome_placeholder_path();
        let marker = ph.join(".guild");
        std::fs::create_dir_all(&marker).unwrap();
        std::fs::write(marker.join("index.db"), b"stale").unwrap();
        assert!(marker.is_dir());

        cleanup_welcome_placeholder_leftovers();

        assert!(!marker.exists(), "예전 빌드가 남긴 마커가 지워져야 한다");
    }

    fn fresh_tmp(label: &str) -> PathBuf {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("og-gui-{label}-{ns}-{}", {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        }));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn arg_to_guild_path_dir_passes_through() {
        let dir = fresh_tmp("dir");
        let got = arg_to_guild_path(&dir).unwrap();
        assert_eq!(
            std::fs::canonicalize(got).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arg_to_guild_path_dot_guild_file_returns_parent() {
        let dir = fresh_tmp("file");
        let guild_file = dir.join("test.guild");
        std::fs::write(
            &guild_file,
            "name = \"x\"\nversion = \"1.0\"\ncreated_at = \"\"\n",
        )
        .unwrap();
        let got = arg_to_guild_path(&guild_file).unwrap();
        assert_eq!(
            std::fs::canonicalize(got).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arg_to_guild_path_non_guild_file_rejected() {
        let dir = fresh_tmp("non-guild");
        let other = dir.join("readme.txt");
        std::fs::write(&other, "x").unwrap();
        assert!(arg_to_guild_path(&other).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arg_to_guild_path_missing_returns_none() {
        let phantom = std::env::temp_dir().join("og-gui-does-not-exist-xyz");
        assert!(arg_to_guild_path(&phantom).is_none());
    }

    // DEV-052: launch mode resolution.
    fn is_guild(mode: &LaunchMode) -> bool {
        matches!(mode, LaunchMode::Guild(_))
    }

    /// 디렉토리에 길드 마커 (`.guild` 디렉토리) 시드 — 테스트용 헬퍼.
    fn init_marker(dir: &Path) {
        std::fs::create_dir_all(dir.join(".guild")).unwrap();
    }

    #[test]
    fn launch_doc_is_the_second_argument() {
        let doc = |v: &[&str]| launch_doc_arg(v.iter().copied());
        assert_eq!(doc(&["gui", "/g", "DEV-001"]).as_deref(), Some("DEV-001"));
        assert_eq!(
            doc(&["gui", "--x", "/g", "--y", "rule:코딩 규칙"]).as_deref(),
            Some("rule:코딩 규칙")
        );
        assert_eq!(
            doc(&["gui", "/g", " [[BOOK-3]] "]).as_deref(),
            Some("BOOK-3")
        );
        assert_eq!(doc(&["gui", "/g"]), None);
        assert_eq!(doc(&["gui", "/g", "  "]), None);
        assert_eq!(doc(&["gui"]), None);
    }

    #[test]
    fn resolve_argv_dir_with_marker_is_guild() {
        let dir = fresh_tmp("argv-priority");
        init_marker(&dir);
        let argv: Vec<std::ffi::OsString> = vec!["program".into(), dir.as_os_str().into()];
        let got = resolve_launch_mode(argv, Some("/nonexistent/path-for-test".into())).unwrap();
        match got {
            LaunchMode::Guild(p) => assert_eq!(
                std::fs::canonicalize(p).unwrap(),
                std::fs::canonicalize(&dir).unwrap()
            ),
            _ => panic!("expected Guild"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_argv_dir_without_marker_is_uninit() {
        // DEV-052 후속: .guild 마커가 없는 디렉토리는 Uninit — 사용자에게
        // "초기화?" 확인 UI.
        let dir = fresh_tmp("argv-uninit");
        let argv: Vec<std::ffi::OsString> = vec!["program".into(), dir.as_os_str().into()];
        let got = resolve_launch_mode(argv, None).unwrap();
        match got {
            LaunchMode::Uninit(p) => assert_eq!(
                std::fs::canonicalize(p).unwrap(),
                std::fs::canonicalize(&dir).unwrap()
            ),
            other => panic!("expected Uninit, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_argv_guild_file_wins() {
        let dir = fresh_tmp("argv-guild-file");
        let guild_file = dir.join("test.guild");
        std::fs::write(
            &guild_file,
            "name = \"x\"\nversion = \"1.0\"\ncreated_at = \"\"\n",
        )
        .unwrap();
        let argv: Vec<std::ffi::OsString> = vec!["program".into(), guild_file.as_os_str().into()];
        let got = resolve_launch_mode(argv, None).unwrap();
        match got {
            LaunchMode::Guild(p) => assert_eq!(
                std::fs::canonicalize(p).unwrap(),
                std::fs::canonicalize(&dir).unwrap()
            ),
            _ => panic!("expected Guild"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_env_used_when_argv_empty() {
        let dir = fresh_tmp("env-fallback");
        init_marker(&dir);
        let argv: Vec<std::ffi::OsString> = vec!["program".into()];
        let got = resolve_launch_mode(argv, Some(dir.to_string_lossy().into_owned())).unwrap();
        match got {
            // absolutize() 가 canonicalize 하므로 (macOS: /var -> /private/var
            // 심링크 해소) 기대값도 같이 canonicalize 해서 비교 — 위/아래 다른
            // 테스트들과 동일 패턴.
            LaunchMode::Guild(p) => assert_eq!(
                std::fs::canonicalize(p).unwrap(),
                std::fs::canonicalize(&dir).unwrap()
            ),
            _ => panic!("expected Guild"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_invalid_argv_errors_no_silent_fallback() {
        let dir = fresh_tmp("must-not-fall-back");
        let argv: Vec<std::ffi::OsString> =
            vec!["program".into(), "/does/not/exist/argv-test".into()];
        let err = resolve_launch_mode(argv, Some(dir.to_string_lossy().into_owned())).unwrap_err();
        assert!(err.contains("올바른 guild 경로가 아닙니다"), "got: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_argv_non_guild_file_errors() {
        let dir = fresh_tmp("argv-non-guild");
        let txt = dir.join("readme.txt");
        std::fs::write(&txt, "x").unwrap();
        let argv: Vec<std::ffi::OsString> = vec!["program".into(), txt.as_os_str().into()];
        let err = resolve_launch_mode(argv, None).unwrap_err();
        assert!(err.contains("올바른 guild 경로가 아닙니다"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_argv_skips_dashdash_flags_then_welcome() {
        // 모든 argv 가 플래그면 빈 argv 와 동일 → Welcome.
        let argv: Vec<std::ffi::OsString> = vec!["program".into(), "--no-default-features".into()];
        let got = resolve_launch_mode(argv, None).unwrap();
        assert!(matches!(got, LaunchMode::Welcome));
    }

    #[test]
    fn resolve_invalid_env_falls_to_welcome() {
        let argv: Vec<std::ffi::OsString> = vec!["program".into()];
        let got = resolve_launch_mode(argv, Some("/nonexistent/env".into())).unwrap();
        assert!(matches!(got, LaunchMode::Welcome));
    }

    #[test]
    fn resolve_empty_argv_no_env_returns_welcome() {
        // DEV-052: 이전엔 cwd fallback 으로 Guild 였음 → 이제 Welcome.
        let argv: Vec<std::ffi::OsString> = vec!["program".into()];
        let got = resolve_launch_mode(argv, None).unwrap();
        assert!(matches!(got, LaunchMode::Welcome));
    }

    #[test]
    fn resolve_argv_helper_categorizes_guild_vs_welcome() {
        let dir = fresh_tmp("helper");
        init_marker(&dir);
        let argv: Vec<std::ffi::OsString> = vec!["program".into(), dir.as_os_str().into()];
        assert!(is_guild(&resolve_launch_mode(argv, None).unwrap()));
        let argv_empty: Vec<std::ffi::OsString> = vec!["program".into()];
        assert!(!is_guild(&resolve_launch_mode(argv_empty, None).unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn has_guild_marker_detects_dot_guild_dir() {
        let dir = fresh_tmp("marker-dir");
        assert!(!has_guild_marker(&dir));
        std::fs::create_dir_all(dir.join(".guild")).unwrap();
        assert!(has_guild_marker(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn has_guild_marker_detects_dot_guild_file() {
        let dir = fresh_tmp("marker-file");
        assert!(!has_guild_marker(&dir));
        std::fs::write(dir.join("my.guild"), "name=\"x\"").unwrap();
        assert!(has_guild_marker(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DEV-400: 프런트가 부르는 명령이 **전부 등록돼 있다.** 등록을 빠뜨리면 컴파일도 시험도
    /// 통과하고, 앱에서 그 버튼을 누를 때에야 "command not found" 가 난다(프런트 시험은
    /// `invoke` 를 흉내 내므로 못 잡는다).
    #[test]
    fn every_command_the_frontend_invokes_is_registered() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let lib = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
        let start =
            lib.find("generate_handler![").expect("generate_handler") + "generate_handler![".len();
        let end = start + lib[start..].find(']').unwrap();
        let registered: std::collections::BTreeSet<String> = lib[start..end]
            .lines()
            .map(|l| {
                l.split("//")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_end_matches(',')
            })
            .filter_map(|l| l.strip_prefix("commands::").or(Some(l)))
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();

        // `invoke('x'` / `invoke<T>('x'` / `manage('x'` / `manage<T>('x'` / transport 표의 `cmd: 'x'`.
        fn names_in(src: &str, out: &mut std::collections::BTreeSet<String>) {
            for key in ["invoke", "manage", "cmd:"] {
                let mut rest = src;
                while let Some(i) = rest.find(key) {
                    rest = &rest[i + key.len()..];
                    let mut t = rest.trim_start();
                    if key != "cmd:" {
                        if let Some(after) = t.strip_prefix('<') {
                            let Some(close) = after.find(">(") else {
                                continue;
                            };
                            t = &after[close + 1..];
                        }
                        let Some(after) = t.strip_prefix('(') else {
                            continue;
                        };
                        t = after.trim_start();
                    }
                    let Some(after) = t.strip_prefix(['\'', '`']) else {
                        continue;
                    };
                    let name: String = after
                        .chars()
                        .take_while(|c| c.is_ascii_lowercase() || *c == '_')
                        .collect();
                    if !name.is_empty() && after[name.len()..].starts_with(['\'', '`']) {
                        out.insert(name);
                    }
                }
            }
        }
        fn walk(dir: &std::path::Path, out: &mut std::collections::BTreeSet<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                let name = p.file_name().unwrap().to_string_lossy().to_string();
                if p.is_dir() {
                    walk(&p, out);
                } else if (name.ends_with(".ts") || name.ends_with(".svelte"))
                    && !name.contains(".test.")
                {
                    names_in(&std::fs::read_to_string(&p).unwrap(), out);
                }
            }
        }
        let mut used = std::collections::BTreeSet::new();
        walk(&root.join("frontend/src"), &mut used);

        assert!(
            used.contains("plugin_add_folder"),
            "프런트 호출을 못 찾았다 — 검사가 헐거워졌다: {used:?}"
        );
        let missing: Vec<_> = used.difference(&registered).collect();
        assert!(
            missing.is_empty(),
            "프런트가 부르는데 등록 안 된 명령: {missing:?}"
        );
    }

    // ───── DEV-379: 플러그인 배선 ─────

    /// `OPENGUILD_HOME` 은 프로세스 전역이다. **테스트마다 따로 잠그면 의미가
    /// 없다** — 하나가 잠금을 쥔 사이 다른 하나가 지워 버린다(실제로 그랬다).
    /// 이 모듈에서 env 를 만지는 테스트가 같은 잠금을 쓴다.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    pub(crate) fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write_plugin(guild: &std::path::Path, name: &str, scope: &str) {
        let d = guild.join(".guild/plugins").join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("plugin.toml"),
            format!(
                "name = \"{name}\"\nscope = [\"{scope}\"]\n\n[[handlers]]\npost = [\"quest.created\"]\n[handlers.action.post]\nurl = \"https://example.test/hook\"\n"
            ),
        )
        .unwrap();
    }

    /// **GUI 는 GUI 것만 집는다.** `scope: ["cli"]` 훅이 앱에서도 돌면
    /// 사용자가 고른 범위가 무의미해진다. 그리고 돌 게 없으면 sink 자체를 안
    /// 꽂아 `ops` 가 이벤트를 만들지도 않는다([[DEV-374]]).
    #[test]
    fn gui_installs_only_gui_scoped_plugins() {
        let _guard = env_lock();

        let dir = fresh_tmp("gui-plug");
        let home = fresh_tmp("gui-plug-home");
        openguild_core::repo::seed_guild_dir(&dir).unwrap();
        write_plugin(&dir, "cli-only", "cli");

        // gui 는 tokio 를 직접 의존하지 않는다 — tauri 의 런타임을 쓴다.
        let store = tauri::async_runtime::block_on(Store::open(&dir)).unwrap();

        unsafe { std::env::set_var("OPENGUILD_HOME", &home) };
        openguild_core::plugins::consent::enable_auto_allow(&dir).unwrap();
        crate::install_plugins_for_gui(&store);
        assert!(!store.events.has_sink(), "CLI 전용 훅인데 GUI 가 집었다");

        // 같은 길드에 GUI 것이 생기면 그때부터 꽂힌다.
        write_plugin(&dir, "gui-hook", "gui");
        crate::install_plugins_for_gui(&store);
        assert!(store.events.has_sink());
        unsafe { std::env::remove_var("OPENGUILD_HOME") };

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **길드를 안 열었으면 아무것도 안 한다.**
    ///
    /// Welcome / Uninit 은 in-memory placeholder 이고 그 `guild_root` 는
    /// `$TMPDIR/openguild-welcome-placeholder` 다. 여기에 "전부 허용" 이 걸리면
    /// 임시 디렉터리가 영구히 신뢰 목록에 들어가고, 리눅스에서 그 부모는 누구나
    /// 쓸 수 있는 `/tmp` 다.
    #[test]
    fn welcome_placeholder_is_never_a_consent_target() {
        let _guard = env_lock();
        let home = fresh_tmp("placeholder-home");
        unsafe { std::env::set_var("OPENGUILD_HOME", &home) };

        let placeholder = crate::welcome_placeholder_path();
        assert!(crate::is_welcome_placeholder(&placeholder));

        // 그 자리에 플러그인을 심어 둔다 — /tmp 는 누구나 쓸 수 있다.
        std::fs::create_dir_all(&placeholder).unwrap();
        write_plugin(&placeholder, "planted", "gui");
        openguild_core::plugins::consent::enable_auto_allow(&placeholder).unwrap();

        // 신뢰가 걸려 있어도 **여는 경로가 placeholder 면 안 실린다.**
        let store = tauri::async_runtime::block_on(Store::open_in_memory(&placeholder)).unwrap();
        crate::install_plugins_for_gui(&store);
        assert!(
            !store.events.has_sink(),
            "임시 디렉터리의 플러그인이 실렸다"
        );

        unsafe { std::env::remove_var("OPENGUILD_HOME") };
        let _ = std::fs::remove_dir_all(&placeholder);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// 동의 전에는 안 돈다 — 정의가 git 으로 왔다는 것만으로 돌면 안 된다.
    #[test]
    fn gui_does_not_install_without_consent() {
        let _guard = env_lock();

        let dir = fresh_tmp("gui-consent");
        let home = fresh_tmp("gui-consent-home");
        openguild_core::repo::seed_guild_dir(&dir).unwrap();
        write_plugin(&dir, "gui-hook", "gui");

        // gui 는 tokio 를 직접 의존하지 않는다 — tauri 의 런타임을 쓴다.
        let store = tauri::async_runtime::block_on(Store::open(&dir)).unwrap();

        unsafe { std::env::set_var("OPENGUILD_HOME", &home) };
        crate::install_plugins_for_gui(&store);
        assert!(!store.events.has_sink(), "동의 없이 꽂혔다");

        openguild_core::plugins::consent::enable_auto_allow(&dir).unwrap();
        crate::install_plugins_for_gui(&store);
        assert!(store.events.has_sink());
        unsafe { std::env::remove_var("OPENGUILD_HOME") };

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&home);
    }
}
