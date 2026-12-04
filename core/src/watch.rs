//! DEV-495: 길드 파일이 바뀐 것을 **열려 있는 화면에 알린다** — 새로고침하지 않아도 댓글이 보이게.
//!
//! 이벤트(`events`)는 쓰기를 한 그 프로세스 안에서만 난다. CLI · 에이전트가 단 댓글은 앱 · 서버가 모른다.
//! 그래서 쓰기 경로가 아니라 **파일**을 본다 — 누가 썼든(이 프로세스 · 다른 CLI · git pull) 같이 잡힌다.
//!
//! OS 의 파일 알림은 쓰지 않는다. macOS FSEvents 는 감시를 거는 데만 수십 초가 걸렸고, kqueue 는 폴더를
//! 보면 바뀐 파일을 잘못 짚고 파일마다 핸들을 쌓았다. 대신 가볍게 들여다본다:
//! - 1초마다 `quests/` · `campaigns/` **폴더의** 수정 시각만 본다(stat 두 번). openguild 는 파일을 이름 바꾸기로
//!   쓰므로 댓글이 바뀌면 폴더 시각이 바뀐다.
//! - 바뀌었거나 5초가 지났으면 `*.comments.md` 의 시각 · 크기를 지난번과 견준다 — 제자리에서 고친 것도 잡는다.
//!
//! 이것은 "언제 다시 읽을지" 의 신호이지 내용이 아니다. 빠지거나 겹쳐도 다음 신호 · 다시 열기에서 맞춰진다.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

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
    }
}

const SCOPES: [(&str, &str); 2] = [("quests", "quest"), ("campaigns", "campaign")];
const TICK: Duration = Duration::from_secs(1);
/// 폴더 시각이 그대로여도 이만큼마다 한 번은 파일을 견준다.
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
    start_with(guild_root, TICK)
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

fn start_with(guild_root: &Path, tick: Duration) -> GuildWatch {
    let (tx, _) = broadcast::channel(256);
    let stop = Arc::new(AtomicBool::new(false));
    let mut dirs: Vec<Dir> = SCOPES
        .iter()
        .map(|(sub, kind)| Dir::new(guild_root, sub, kind))
        .collect();
    let sender = tx.clone();
    let halt = stop.clone();
    // 런타임(tokio · Tauri)과 상관없이 돈다 — 하는 일이 stat 몇 번이라 스레드 하나면 된다.
    let _ = std::thread::Builder::new()
        .name("openguild-watch".into())
        .spawn(move || {
            let mut n: u32 = 0;
            while !halt.load(Ordering::Relaxed) {
                std::thread::sleep(tick);
                n = n.wrapping_add(1);
                let full = n.is_multiple_of(FULL_EVERY);
                for d in &mut dirs {
                    for c in d.poll(full) {
                        // 받는 쪽이 없으면 버린다 — 그게 정상이다.
                        let _ = sender.send(c);
                    }
                }
            }
        });
    GuildWatch { tx, stop }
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

    /// 실제로 돌려 듣는다 — 다른 프로세스(CLI)가 쓴 것과 같은 길이다.
    #[tokio::test]
    async fn a_written_comment_file_is_heard() {
        let r = root("live");
        let w = start_with(&r, Duration::from_millis(50));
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
