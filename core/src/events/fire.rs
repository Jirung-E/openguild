//! DEV-489: 바뀐 일 없이 이벤트를 일으킨다 — 길드에 들어감(`guild.entered`)과 커스텀 이벤트(`custom.이름`).
//!
//! 바뀐 일의 이벤트는 `ops` 가 변경 지점에서 내지만, 이 둘은 일어난 변경이 없다. 앱이 길드에 들어갈 때,
//! 사람이 `openguild event fire` 할 때 여기를 부른다. **내장 이벤트(바뀐 일)는 여기서 못 일으킨다** —
//! 일어나지 않은 변경을 꾸며 다른 플러그인(막는 줄 · 기록하는 줄)을 속일 수 있어서다.

use serde_json::{Map, Value, json};
use std::time::Duration;

use super::{Event, Phase, names, origin::Origin};
use crate::error::{AppError, AppResult};

/// 일으킨 결과.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fired {
    /// 받은 플러그인이 있었나. 없으면 아무 일도 안 했다.
    pub listened: bool,
    /// 시간 안에 다 끝났나(기다렸을 때).
    pub finished: bool,
    /// 이번에 생긴 문제(실패한 줄).
    pub problems: Vec<String>,
}

/// `custom.이름` 을 일으키고 받은 줄이 끝날 때까지 `budget` 만큼 기다린다. `data` 는 `e.data` 로 간다.
///
/// 기다리는 동안 이 스레드를 붙든다 — 서버는 `spawn_blocking` 안에서 부른다(그러면 요청의 origin 이
/// 안 따라오니 `origin` 으로 넘긴다).
pub fn fire_custom(
    store: &crate::Store,
    name: &str,
    data: Value,
    origin: Origin,
    budget: Duration,
) -> AppResult<Fired> {
    if !names::is_custom(name) {
        return Err(AppError::BadRequest(
            if names::ALL.contains(&name) || names::LIFECYCLE.contains(&name) {
                crate::tf!(
                    "`{name}` 은 길드가 내는 이벤트라 직접 일으킬 수 없습니다 — 일으킬 수 있는 것은 `custom.이름` 뿐입니다",
                    "`{name}` is raised by the guild itself and cannot be fired by hand — only `custom.<name>` can"
                )
            } else {
                crate::tf!(
                    "`{name}` — 커스텀 이벤트 이름은 `custom.` 뒤에 영문 소문자 · 숫자 · `_` · `-` 1~48자입니다",
                    "`{name}` — a custom event name is `custom.` followed by 1–48 lowercase letters, digits, `_` or `-`"
                )
            },
        ));
    }
    let mut m = Map::new();
    m.insert("data".into(), data);
    Ok(fire(store, name, m, origin, Some(budget)))
}

/// 앱 · 웹이 길드에 들어갔다. 기다리지 않는다 — 들어가는 화면을 붙들지 않게.
pub fn fire_entered(store: &crate::Store, via: &str, origin: Origin) -> Fired {
    let via = if via == "web" { "web" } else { "app" };
    let mut m = Map::new();
    m.insert("via".into(), json!(via));
    fire(store, names::GUILD_ENTERED, m, origin, None)
}

fn fire(
    store: &crate::Store,
    name: &str,
    data: Map<String, Value>,
    origin: Origin,
    wait: Option<Duration>,
) -> Fired {
    let events = &store.events;
    if !events.wants(name, Phase::Post) {
        return Fired {
            finished: true,
            ..Fired::default()
        };
    }
    let before = events.problems();
    events.dispatch(Event {
        name: names::intern(name),
        phase: Phase::Post,
        ts: crate::time::now_local_iso8601(),
        guild: store.guild_name.clone(),
        ok: Some(true),
        error: None,
        data,
        origin,
        version: None,
    });
    // 기다리라고 적은 줄(`wait`)은 여기서 돈다 — 잠근 것이 없으니 바로.
    events.after_unlock();
    let finished = wait.is_none_or(|b| events.drain(b));
    let problems = new_since(&before, &events.problems());
    Fired {
        listened: true,
        finished,
        problems,
    }
}

/// 문제 목록은 상한이 있어 넘치면 앞에서 버린다 — 개수만 빼면 틀린다. 앞의 목록의 끝과 겹치는 만큼을 뺀 뒤쪽이 새것이다.
fn new_since(before: &[String], after: &[String]) -> Vec<String> {
    for k in 0..=after.len() {
        let kept = &after[..after.len() - k];
        if kept.len() <= before.len() && before[before.len() - kept.len()..] == *kept {
            return after[after.len() - k..].to_vec();
        }
    }
    after.to_vec()
}

#[cfg(test)]
mod tests {
    use super::new_since;

    #[test]
    fn new_problems_survive_a_full_list() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(new_since(&s(&["a", "b"]), &s(&["a", "b", "c"])), s(&["c"]));
        // 상한에 차서 앞의 것이 밀려났다.
        assert_eq!(
            new_since(&s(&["a", "b", "c"]), &s(&["b", "c", "d"])),
            s(&["d"])
        );
        assert_eq!(new_since(&s(&["a"]), &s(&["a"])), Vec::<String>::new());
        assert_eq!(new_since(&[], &s(&["x"])), s(&["x"]));
    }
}
