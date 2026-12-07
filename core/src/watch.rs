//! DEV-495: 길드 파일이 바뀐 것을 **열려 있는 화면에 알린다** — 새로고침하지 않아도 댓글이 보이게.
//!
//! 이벤트(`events`)는 쓰기를 한 그 프로세스 안에서만 난다. CLI · 에이전트가 단 댓글은 앱 · 서버가 모른다.
//! 그래서 쓰기 경로가 아니라 **파일**을 본다 — 누가 썼든(이 프로세스 · 다른 CLI · git pull) 같이 잡힌다.
//!
//! - **OS 가 알려 준다.** `quests/` · `campaigns/` 두 폴더를 OS 파일 알림(macOS FSEvents · Linux inotify ·
//!   Windows ReadDirectoryChangesW)으로 본다. 아무 일 없으면 깨어나지 않고, 바뀌면 수십 ms 안에 안다.
//! - **알림은 "다시 보라" 는 신호일 뿐이다.** 무엇이 바뀌었는지는 `*.comments.md` 의 시각 · 크기를 지난번과
//!   견주어 직접 정한다. openguild 는 임시 파일을 쓰고 이름을 바꾸므로 알림에 임시 파일이 섞이고, OS 는
//!   알림을 합치거나 빠뜨리기도 한다 — 견주기로 정하면 그래도 맞다.
//! - **폴더가 다시 생겨도.** 스냅숏 복원은 `quests/` 를 지우고 다시 만든다. Linux · Windows 의 감시는 지워진
//!   폴더와 함께 끊기므로 `.guild/` 도 보다가 두 폴더가 생기거나 지워지면 감시를 다시 건다. 처음에 없던
//!   `campaigns/` 도 생길 때 걸린다. `.guild/` 의 다른 것(index.db 등)이 바뀐 알림은 버린다.
//! - **잠깐 모은다.** 첫 알림 뒤 [`SETTLE`] 동안 조용해질 때까지 모았다가 한 번 견준다(git pull 같은 폭주).
//! - **안전망.** 네트워크 드라이브 · Docker 마운트 · WSL 의 `C:` 처럼 OS 알림이 안 오는 곳이 있다 —
//!   [`SAFETY`] 마다 한 번은 그냥 견준다. 그때 감시도 모두 다시 건다 — `.guild/` 가 통째로 지워졌다 다시
//!   생기는 드문 경우(Linux · Windows 는 감시가 끊긴다)도 늦어도 이만큼 뒤에는 다시 빨라진다.
//!   OS 알림을 아예 걸 수 없으면 [`TICK`] 마다 폴더 시각을 보는 예전 방식으로 돈다.
//!
//! 이것은 "언제 다시 읽을지" 의 신호이지 내용이 아니다. 빠지거나 겹쳐도 다음 신호 · 다시 열기에서 맞춰진다.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use notify::Watcher as _;
use notify::event::{AccessKind, AccessMode, EventKind};

use serde::Serialize;
use tokio::sync::broadcast;
/// 받는 쪽이 `tokio` 를 따로 들이지 않아도 되게.
pub use tokio::sync::broadcast::error::RecvError;

/// 바뀐 것 하나 — 화면이 다시 읽을 곳.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GuildChange {
    /// `"quest"` · `"campaign"`.
    pub kind: &'static str,
    /// 문서 번호(`DEV-001` · `C-001`).
    pub id: String,
    /// 무엇이 바뀌었나 — 지금은 `"comments"` 뿐.
    pub what: &'static str,
}

/// 감시를 쥐고 있는 동안만 본다 — 떨어뜨리면 멈춘다.
pub struct GuildWatch {
    tx: broadcast::Sender<GuildChange>,
    stop: Arc<AtomicBool>,
    /// 감시 스레드를 깨운다 — 놓을 때 기다리지 않고 곧바로 끝나게.
    wake: mpsc::Sender<Msg>,
    /// OS 알림으로 보고 있나 — 아니면 시각 보기로 돈다.
    os: bool,
}

impl GuildWatch {
    /// OS 알림으로 보고 있나 — 아니면 시각 보기로 돈다.
    pub fn uses_os_events(&self) -> bool {
        self.os
    }
}

impl GuildWatch {
    /// 듣기 시작 — 받는 쪽마다 하나씩.
    pub fn subscribe(&self) -> broadcast::Receiver<GuildChange> {
        self.tx.subscribe()
    }
}

impl Drop for GuildWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.wake.send(Msg::Stop);
    }
}

const SCOPES: [(&str, &str); 2] = [("quests", "quest"), ("campaigns", "campaign")];
/// 첫 알림 뒤 이만큼 조용해지면 견준다.
pub const SETTLE: Duration = Duration::from_millis(100);
/// 알림이 계속 와도 이만큼 지나면 일단 견준다 — 쉬지 않고 쓰는 동안에도 화면이 멈춰 있지 않게.
const SETTLE_MAX: Duration = Duration::from_secs(1);
/// OS 알림이 와도 이만큼마다 한 번은 그냥 견준다 — 알림이 안 오는 곳(네트워크 드라이브 등)의 안전망.
pub const SAFETY: Duration = Duration::from_secs(30);
/// OS 알림을 못 걸었을 때 폴더 시각을 보는 주기.
pub const TICK: Duration = Duration::from_secs(1);
/// 시각 보기에서 폴더 시각이 그대로여도 이만큼마다 한 번은 파일을 견준다.
const FULL_EVERY: u32 = 5;

type Stamp = (Option<SystemTime>, u64);

/// 한 폴더의 `*.comments.md` → (시각, 크기).
fn comment_stamps(dir: &Path) -> HashMap<String, Stamp> {
    let mut out = HashMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for ent in rd.flatten() {
        let name = ent.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".comments.md")) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        if let Ok(m) = ent.metadata() {
            out.insert(id.to_string(), (m.modified().ok(), m.len()));
        }
    }
    out
}

fn dir_mtime(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|m| m.modified()).ok()
}

/// 지난번 → 이번에서 바뀐(생김 · 고침 · 지움) 번호들.
fn diff(before: &HashMap<String, Stamp>, now: &HashMap<String, Stamp>) -> Vec<String> {
    let mut ids: Vec<String> = now
        .iter()
        .filter(|(id, s)| before.get(*id) != Some(*s))
        .map(|(id, _)| id.clone())
        .chain(before.keys().filter(|id| !now.contains_key(*id)).cloned())
        .collect();
    ids.sort();
    ids
}

/// 한 폴더의 상태.
struct Dir {
    path: PathBuf,
    kind: &'static str,
    mtime: Option<SystemTime>,
    files: HashMap<String, Stamp>,
}

impl Dir {
    fn new(root: &Path, sub: &str, kind: &'static str) -> Self {
        let path = root.join(".guild").join(sub);
        Self {
            mtime: dir_mtime(&path),
            files: comment_stamps(&path),
            path,
            kind,
        }
    }

    /// 한 번 들여다본다 — 바뀐 것을 돌려준다.
    fn poll(&mut self, full: bool) -> Vec<GuildChange> {
        let m = dir_mtime(&self.path);
        if !full && m == self.mtime {
            return Vec::new();
        }
        self.mtime = m;
        let now = comment_stamps(&self.path);
        let ids = diff(&self.files, &now);
        self.files = now;
        ids.into_iter()
            .map(|id| GuildChange {
                kind: self.kind,
                id,
                what: "comments",
            })
            .collect()
    }
}

/// 길드(`.guild/` 를 품은 폴더)를 보기 시작한다. 지금 있는 것은 알리지 않고, 이후 바뀌는 것만 알린다.
pub fn start(guild_root: &Path) -> GuildWatch {
    start_with(guild_root, Mode::Os(SAFETY))
}

/// 같은 길드를 보는 쪽(서버의 SSE 연결들 · 앱의 창들)이 감시 하나를 나눠 쓴다. 다 놓으면 멈춘다.
pub fn shared(guild_root: &Path) -> Arc<GuildWatch> {
    use std::sync::{Mutex, OnceLock, Weak};
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Weak<GuildWatch>>>> = OnceLock::new();
    let mut all = ALL
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    all.retain(|_, w| w.strong_count() > 0);
    if let Some(w) = all.get(guild_root).and_then(Weak::upgrade) {
        return w;
    }
    let w = Arc::new(start(guild_root));
    all.insert(guild_root.to_path_buf(), Arc::downgrade(&w));
    w
}

#[derive(Clone, Copy)]
enum Mode {
    /// OS 알림(안전망 주기) — 못 걸면 `Poll(TICK)` 로 내려간다.
    Os(Duration),
    /// 폴더 시각 보기(이 주기로) — 시험이 OS 알림 없는 길을 걸어 보려고 쓴다.
    #[cfg_attr(not(test), allow(dead_code))]
    Poll(Duration),
}

/// 감시 스레드가 받는 것.
#[derive(Debug, PartialEq)]
enum Msg {
    /// 두 폴더 안에서 무엇이 바뀌었다 — 견줄 때다.
    Changed,
    /// 두 폴더 중 하나가 생기거나 지워졌다(스냅숏 복원 · 첫 캠페인) — 감시를 다시 건다.
    Rearm(usize),
    /// 그만 — 감시를 놓았다.
    Stop,
}

/// 바뀐 것이 아닌 알림 — 읽으려고 연 것(Linux inotify 는 열기 · 읽기도 알린다).
fn is_read_only(kind: &EventKind) -> bool {
    matches!(kind, EventKind::Access(a) if *a != AccessKind::Close(AccessMode::Write))
}

/// 알림의 경로 하나 → 할 일. `.guild/` 바로 아래의 다른 것(index.db 등)은 버린다.
/// 경로는 OS 가 바꿔 줄 수 있어(macOS `/var` → `/private/var`) 이름으로만 본다.
fn classify(path: &Path) -> Option<Msg> {
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).map(str::to_owned);
    let scope = |n: &str| SCOPES.iter().position(|(sub, _)| *sub == n);
    let parent = path.parent()?;
    if name(parent).as_deref() == Some(".guild") {
        return scope(&name(path)?).map(Msg::Rearm);
    }
    let up = parent.parent()?;
    (name(up).as_deref() == Some(".guild") && scope(&name(parent)?).is_some())
        .then_some(Msg::Changed)
}

/// `.guild/` 와 두 폴더에 OS 알림을 건다. 걸지 못하면 `None`.
fn os_watch(dot: &Path, dirs: &[Dir], tx: mpsc::Sender<Msg>) -> Option<notify::RecommendedWatcher> {
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
        Ok(e) if is_read_only(&e.kind) => {}
        Ok(e) => {
            for m in e.paths.iter().filter_map(|p| classify(p)) {
                let _ = tx.send(m);
            }
        }
        // 무엇이 빠졌는지 모르니 견주면 된다.
        Err(_) => {
            let _ = tx.send(Msg::Changed);
        }
    })
    .ok()?;
    // 두 폴더가 생기고 지워지는 것을 보려고 `.guild/` 도 본다. 이것을 못 걸면 OS 알림을 믿지 않는다.
    w.watch(dot, notify::RecursiveMode::NonRecursive).ok()?;
    for d in dirs {
        // 아직 없는 폴더(캠페인을 한 번도 안 만든 길드)는 생길 때 건다.
        let _ = w.watch(&d.path, notify::RecursiveMode::NonRecursive);
    }
    Some(w)
}

/// 지워졌다 다시 생긴 폴더에 감시를 다시 건다. 지워진 채면 놓기만 한다(Windows 가 폴더를 붙잡지 않게).
fn rearm(w: &mut notify::RecommendedWatcher, dir: &Path) {
    let _ = w.unwatch(dir);
    if dir.is_dir() {
        let _ = w.watch(dir, notify::RecursiveMode::NonRecursive);
    }
}

fn start_with(guild_root: &Path, mode: Mode) -> GuildWatch {
    let (tx, _) = broadcast::channel(256);
    let stop = Arc::new(AtomicBool::new(false));
    let mut dirs: Vec<Dir> = SCOPES
        .iter()
        .map(|(sub, kind)| Dir::new(guild_root, sub, kind))
        .collect();
    let (wake, rx) = mpsc::channel();
    let mut os = match mode {
        Mode::Os(_) => os_watch(&guild_root.join(".guild"), &dirs, wake.clone()),
        Mode::Poll(_) => None,
    };
    if matches!(mode, Mode::Os(_)) && os.is_none() {
        tracing::debug!("OS 파일 알림을 못 걸어 {TICK:?} 마다 폴더 시각을 본다");
    }
    let using_os = os.is_some();
    let (tick, safety) = match mode {
        Mode::Poll(t) => (t, SAFETY),
        Mode::Os(s) => (TICK, s),
    };
    let sender = tx.clone();
    let halt = stop.clone();
    // 런타임(tokio · Tauri)과 상관없이 돈다 — 하는 일이 stat 몇 번이라 스레드 하나면 된다.
    let _ = std::thread::Builder::new()
        .name("openguild-watch".into())
        .spawn(move || {
            let mut n: u32 = 0;
            loop {
                let full = match os.as_mut() {
                    Some(w) => {
                        let first = match rx.recv_timeout(safety) {
                            Ok(m) => Some(m),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        };
                        if !settle(first, &rx, w, &dirs) {
                            break;
                        }
                        true
                    }
                    None => match rx.recv_timeout(tick) {
                        Ok(Msg::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        _ => {
                            n = n.wrapping_add(1);
                            n.is_multiple_of(FULL_EVERY)
                        }
                    },
                };
                if halt.load(Ordering::Relaxed) {
                    break;
                }
                for d in &mut dirs {
                    for c in d.poll(full) {
                        // 받는 쪽이 없으면 버린다 — 그게 정상이다.
                        let _ = sender.send(c);
                    }
                }
            }
        });
    GuildWatch {
        tx,
        stop,
        wake,
        os: using_os,
    }
}

/// 첫 알림 뒤 [`SETTLE`] 동안 조용해질 때까지 모은다 — 길어도 [`SETTLE_MAX`]. 그만이면 `false`.
fn settle(
    first: Option<Msg>,
    rx: &mpsc::Receiver<Msg>,
    w: &mut notify::RecommendedWatcher,
    dirs: &[Dir],
) -> bool {
    let until = Instant::now() + SETTLE_MAX;
    let mut next = first;
    loop {
        match next {
            Some(Msg::Stop) => return false,
            Some(Msg::Rearm(i)) => rearm(w, &dirs[i].path),
            // 안전망이 깨웠다 — 모을 것은 없고, 감시를 모두 다시 건다(끊겼어도 이어지게).
            None => {
                if let Some(dot) = dirs.first().and_then(|d| d.path.parent()) {
                    rearm(w, dot);
                }
                for d in dirs {
                    rearm(w, &d.path);
                }
                return true;
            }
            Some(Msg::Changed) => {}
        }
        if Instant::now() >= until {
            return true;
        }
        next = match rx.recv_timeout(SETTLE) {
            Ok(m) => Some(m),
            Err(mpsc::RecvTimeoutError::Timeout) => return true,
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(label: &str) -> PathBuf {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let r = std::env::temp_dir().join(format!("og-watch-{label}-{ns}-{}", crate::test_seq()));
        std::fs::create_dir_all(r.join(".guild/quests")).unwrap();
        std::fs::create_dir_all(r.join(".guild/campaigns")).unwrap();
        r
    }

    #[test]
    fn only_comment_files_count_and_removed_ones_too() {
        let r = root("diff");
        let q = r.join(".guild/quests");
        std::fs::write(q.join("DEV-001.comments.md"), "a").unwrap();
        std::fs::write(q.join("DEV-002.comments.md"), "a").unwrap();
        let mut d = Dir::new(&r, "quests", "quest");
        assert!(d.poll(true).is_empty(), "처음 있던 것은 알리지 않는다");

        std::fs::write(q.join("DEV-001.comments.md"), "ab").unwrap(); // 고침(크기 다름)
        std::fs::remove_file(q.join("DEV-002.comments.md")).unwrap(); // 지움
        std::fs::write(q.join("DEV-003.comments.md"), "a").unwrap(); // 생김
        std::fs::write(q.join("DEV-004.md"), "a").unwrap(); // 댓글 아님
        std::fs::write(q.join("DEV-001.memo.md"), "a").unwrap(); // 댓글 아님
        let ids: Vec<String> = d.poll(true).into_iter().map(|c| c.id).collect();
        assert_eq!(ids, vec!["DEV-001", "DEV-002", "DEV-003"]);
        assert!(
            d.poll(true).is_empty(),
            "한 번 알린 것은 다시 알리지 않는다"
        );
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn shared_gives_one_watch_per_guild_while_held() {
        let r = root("shared");
        let a = shared(&r);
        let b = shared(&r);
        assert!(Arc::ptr_eq(&a, &b));
        drop((a, b));
        let c = shared(&r);
        assert_eq!(Arc::strong_count(&c), 1, "다 놓은 뒤에는 새로 만든다");
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn opening_to_read_is_not_a_change() {
        use notify::event::{CreateKind, ModifyKind};
        assert!(is_read_only(&EventKind::Access(AccessKind::Open(
            AccessMode::Any
        ))));
        assert!(is_read_only(&EventKind::Access(AccessKind::Close(
            AccessMode::Read
        ))));
        assert!(!is_read_only(&EventKind::Access(AccessKind::Close(
            AccessMode::Write
        ))));
        assert!(!is_read_only(&EventKind::Create(CreateKind::File)));
        assert!(!is_read_only(&EventKind::Modify(ModifyKind::Any)));
    }

    #[test]
    fn only_the_two_folders_and_their_files_count() {
        let p = |s: &str| classify(Path::new(s));
        assert_eq!(
            p("/g/.guild/quests/DEV-001.comments.md"),
            Some(Msg::Changed)
        );
        assert_eq!(p("/g/.guild/campaigns/.tmp-x"), Some(Msg::Changed));
        assert_eq!(p("/g/.guild/quests"), Some(Msg::Rearm(0)));
        assert_eq!(p("/g/.guild/campaigns"), Some(Msg::Rearm(1)));
        assert_eq!(p("/g/.guild/index.db-wal"), None);
        assert_eq!(p("/g/.guild/library/x.md"), None);
        assert_eq!(p("/g/quests/DEV-001.comments.md"), None, ".guild 밖");
    }

    async fn hear(rx: &mut broadcast::Receiver<GuildChange>, id: &str, what: &str) {
        let got = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(c) = rx.recv().await
                    && c.id == id
                {
                    return c;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}: 5초 안에 {id} 를 못 들었다"));
        assert_eq!(got.id, id);
    }

    /// 스냅숏 복원처럼 폴더를 통째로 지우고 다시 만들어도 계속 듣는다 — 그리고 지우는 것을 막지 않는다(Windows).
    #[tokio::test]
    async fn a_folder_removed_and_made_again_is_still_heard() {
        let r = root("rearm");
        std::fs::remove_dir_all(r.join(".guild/campaigns")).unwrap();
        let w = start(&r);
        assert!(w.uses_os_events());
        let mut rx = w.subscribe();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let q = r.join(".guild/quests");
        std::fs::write(q.join("DEV-001.comments.md"), "a").unwrap();
        hear(&mut rx, "DEV-001", "처음").await;

        std::fs::remove_dir_all(&q).expect("감시 중인 폴더를 못 지웠다");
        std::fs::create_dir_all(&q).expect("지운 폴더를 다시 못 만들었다");
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(q.join("DEV-002.comments.md"), "a").unwrap();
        hear(&mut rx, "DEV-002", "다시 만든 뒤").await;

        // 처음에 없던 캠페인 폴더도 생기면 듣는다.
        let c = r.join(".guild/campaigns");
        std::fs::create_dir_all(&c).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(c.join("C-001.comments.md"), "a").unwrap();
        hear(&mut rx, "C-001", "새 캠페인 폴더").await;
        drop(w);
        let _ = std::fs::remove_dir_all(&r);
    }

    /// `.guild/` 를 통째로 지우고 다시 만들면 Linux · Windows 는 감시가 끊긴다 — 안전망이 다시 건다.
    #[tokio::test]
    async fn the_safety_net_watches_again_after_dot_guild_is_made_again() {
        let r = root("dot");
        let w = start_with(&r, Mode::Os(Duration::from_secs(1)));
        assert!(w.uses_os_events());
        let mut rx = w.subscribe();
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::remove_dir_all(r.join(".guild")).expect("감시 중인 .guild 를 못 지웠다");
        std::fs::create_dir_all(r.join(".guild/quests")).expect(".guild 를 다시 못 만들었다");
        // 안전망이 한 번 돌아 다시 걸 때까지.
        tokio::time::sleep(Duration::from_millis(1600)).await;
        let t0 = std::time::Instant::now();
        std::fs::write(r.join(".guild/quests/DEV-009.comments.md"), "a").unwrap();
        hear(&mut rx, "DEV-009", ".guild 를 다시 만든 뒤").await;
        // 안전망(1초)을 기다리지 않고 곧바로 들었으면 OS 알림이 다시 걸린 것이다.
        assert!(
            t0.elapsed() < Duration::from_millis(300),
            "다시 걸리지 않았다: {:?}",
            t0.elapsed()
        );
        drop(w);
        let _ = std::fs::remove_dir_all(&r);
    }

    /// OS 알림으로 듣는다 — 이름 바꾸기로 쓴 것(openguild 가 쓰는 길)과 제자리에서 고친 것 모두.
    #[tokio::test]
    async fn os_events_hear_a_comment_quickly() {
        let r = root("os");
        let w = start(&r);
        assert!(w.uses_os_events(), "OS 알림을 못 걸었다");
        let mut rx = w.subscribe();
        // OS 가 감시를 붙이는 틈 — FSEvents 는 건 직후 잠깐 못 듣는다.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let q = r.join(".guild/quests");
        for (i, how) in ["rename", "in-place"].into_iter().enumerate() {
            let f = q.join("DEV-001.comments.md");
            let body = "x".repeat(i + 1);
            let t0 = std::time::Instant::now();
            if how == "rename" {
                std::fs::write(q.join(".tmp"), &body).unwrap();
                std::fs::rename(q.join(".tmp"), &f).unwrap();
            } else {
                use std::io::Write as _;
                let mut h = std::fs::OpenOptions::new().append(true).open(&f).unwrap();
                h.write_all(b"y").unwrap();
            }
            // 안전망(30초)보다 한참 빨라야 OS 알림으로 들은 것이다.
            let got = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap_or_else(|_| panic!("{how}: 5초 안에 못 들었다"))
                .unwrap();
            assert_eq!(got.id, "DEV-001", "{how}");
            eprintln!("{how}: {:?}", t0.elapsed());
        }
        drop(w);
        let _ = std::fs::remove_dir_all(&r);
    }

    /// OS 알림을 못 걸 때의 길 — 폴더 시각을 본다. 다른 프로세스(CLI)가 쓴 것과 같은 길이다.
    #[tokio::test]
    async fn a_written_comment_file_is_heard() {
        let r = root("live");
        let w = start_with(&r, Mode::Poll(Duration::from_millis(50)));
        let mut rx = w.subscribe();
        std::fs::write(r.join(".guild/campaigns/C-002.comments.md"), "x").unwrap();
        let got = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("5초 안에 못 들었다")
            .unwrap();
        assert_eq!(
            got,
            GuildChange {
                kind: "campaign",
                id: "C-002".into(),
                what: "comments"
            }
        );
        drop(w);
        let _ = std::fs::remove_dir_all(&r);
    }
}
