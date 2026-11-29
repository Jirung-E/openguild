+++
book_id = "BOOK-007"
title = "플러그인 · 이벤트"
path = "아키텍처/상세"
created_at = "2026-09-23T11:49:54+09:00"
updated_at = "2026-11-30T00:31:47+09:00"
deleted = false
version = 6
+++

# 플러그인 · 이벤트

> 지금 모습이다. **왜 이 모양인지**는 [[BOOK-004]](플러그인 구조 개편 설계)와 각 파일 맨 위
> 주석에 있다. 플러그인을 **만드는** 사람을 위한 설명은 배포되는 스킬(`reference/plugins.md` ·
> `openguild-plugins`)이 맡는다 — 이 문서는 openguild 를 **고치는** 사람을 위한 것이다.

## 네 부분

```mermaid
graph LR
    OPS["ops<br/>변경 함수"] -->|ask_pre / emit_post| EV["events<br/>이름 · 모양 · 누가"]
    EV -->|EventSink| RT["plugins::runtime<br/>줄 고르기 · 순서 · 격리"]
    RT -->|call| SC["plugins::script<br/>rhai — 판단만, 명령은 기록"]
    SC -->|기록된 명령| RT
    RT -->|send · run| DL["plugins::delivery<br/>HTTP · 자식 프로세스"]
    RT -->|notify · backup| GD["plugins::guild<br/>길드 일"]
    LOAD["plugins::mod<br/>정의 · 적재 · 동의"] -->|install_plugins| RT
```

| 부분 | 한 줄 |
|---|---|
| **이벤트** (`events/`) | `ops` 가 **성공·실패 지점에서 직접** 낸다. 이름과 페이로드가 공개 계약이다 — 내부 함수명·구조체를 그대로 내보내지 않는다 |
| **적재** (`plugins/mod.rs` 외) | 정의를 찾아 읽고, 검사하고, 이 기계의 동의가 있는 것만 꽂는다 |
| **실행** (`plugins/runtime.rs` · `script.rs`) | 이벤트마다 줄을 고르고, `when` 으로 거르고, `with` 를 읽어 함수에 넘긴다. 스크립트는 **판단만** 하고 할 일을 기록한다. 시간마다 도는 줄(`every`)은 `schedule.rs` 가 부른다 |
| **전달** (`plugins/delivery.rs` · `guild.rs`) | 기록된 일을 실제로 한다 — 밖으로(`post` · `run`), 길드에(`notify` · `backup`) |

## 이벤트

- **구독자가 없으면 페이로드를 만들지도 않는다.** 플러그인을 안 쓰는 사용자는 비용이 없다. 적재 결과
  돌릴 것이 하나도 없으면 `Store` 에 출구(sink)를 아예 안 꽂는다.
- **journal 을 겸하지 않는다.** journal 은 실패할 시도도 적고, 결과(새 번호)가 없고, 복원 때 재생된다.
- **이름** `리소스.동사` — `events/names.rs` 한 곳에 모은다.
- **모양** — `events/payload.rs`. 내부 구조체 대신 공개용 모양을 따로 만든다. 모든 이벤트에 대상
  (`subject`)이 같은 모양으로 실린다.
- **누락 검사** — `events/catalog.rs` 가 "내부 변경 ↔ 공개 이벤트" 대조표를 들고, 새 변경 함수가
  이벤트를 빠뜨리면 시험이 깨진다. 빠뜨리면 그 이벤트만 **조용히 구독 불가**가 되기 때문이다.
- **단계** — `pre`(바뀌기 전, `Store::ask_pre`)와 `post`(바뀐 뒤, `Store::emit_post` /
  `emit_post_failed`). 실패도 같은 이름으로 나가고 `ok` 만 갈린다.
- **누가 일으켰나** — `events/origin.rs`. 아래 "되돌이 막기".
- **바뀐 일이 아닌 이벤트** — `guild.entered` 와 `custom.이름`(DEV-489). 변경 지점이 아니라 `events/fire.rs` 가 낸다. 아래 절.
- **번호** — 바뀐 뒤 이벤트에 그 파일의 `version`(DEV-433). 받는 쪽이 늦게 온 알림을 거르는 데 쓴다.
  `Store::emit` 이 이벤트의 대상으로 파일을 찾아 읽는다 — 변경이 잠금을 쥔 채 내므로 방금 쓴 번호다. 본문과
  댓글은 따로 센다. 번호를 적고 읽는 것은 `repo/version.rs` 한 곳.

**이벤트는 쓰기를 한 그 프로세스가 만든다.** 파일을 지켜보다 내는 것이 아니다. 훅이 부른 CLI 가
댓글을 달면 `comment.added` 는 **그 CLI 안에서** 나고 거기 꽂힌 플러그인이 받는다. 같은 길드를 연
앱은 그 댓글에 대해 아무것도 내지 않는다.

## 정의가 어디서 오나

| 출처 | 어디 | 공유 |
|---|---|---|
| 길드 | `.guild/plugins/{name}/` — 항상 읽는다 | git 으로 팀과 |
| 소스 | 사용자가 등록한 폴더(여러 플러그인을 담은 폴더, 또는 플러그인 폴더 하나). 등록은 `~/.openguild/plugin-sources.json`, "이 길드에서 쓴다" 표시도 거기 | 이 기계만 |

소스의 플러그인은 **제자리에서** 읽는다(복사하지 않는다). 원본을 고치면 바로 반영된다 — 동의가
다시 필요해지는 것까지 포함해서.

**scope** — 정의가 `cli` / `gui` / `server` 중 어디서 돌지 밝힌다. **비어 있으면 적재하지 않는다**
(기본값을 두면 모르는 사이에 서버에서 돈다). 서버에 걸린 것은 그 서버를 쓰는 모두에게 적용된다.

## 동의 — 이 기계에만

- `~/.openguild/plugin-consent.json`. **git 으로 오지 않는다** — 동료가 올린 정의가 내 기계에서 저절로
  돌면 안 된다.
- **지문은 플러그인 폴더의 모든 파일**을 본다. `hook.py` 를 몰래 바꿔치기하지 못하게. 그래서 한 글자를
  고쳐도 다시 묻는다.
- 폴더 밖 `import` 는 **처음 한 번만** 묻고 그 파일이 바뀌어도 다시 묻지 않는다 — 허용 화면이 그
  사실을 밝힌다.
- **자동 허용**(`plugin trust`) — 혼자 쓰는 길드용. 직접 철회한 것은 계속 뺀다.
- 서버는 **HTTP 로 동의를 받지 않는다.** 팀이 공유하는 주소로 받으면 누구의 동의인지 흐려지고
  `run` 을 여는 원격 구멍이 된다. 서버가 도는 기계에서 CLI 로 한다.
- 무엇에 동의하는지는 `plugins/summary.rs` 가 사람 말로 만들고, CLI(`plugin allow`)와 앱이 같은
  재료를 쓴다(`plugins/view.rs`) — 두 화면이 다른 사실을 말하면 안 된다.

**설정값**(`[[inputs]]`)은 `~/.openguild/plugin-values.json` 에 둔다. 정의에는 비밀값 **리터럴을
적을 수 없다** — `${ENV}` 참조만 받는다. 값은 이벤트마다 읽으므로 바꾸면 다음 이벤트부터 먹는다.

## 한 이벤트가 지나가는 길

```text
ops 변경 함수
 ├─ ask_pre ──────────────► pre 줄들: 그 자리에서, 적힌 순서대로        [잠금 전]
 │                            이유를 돌려주면 막고, 칸을 돌려주면 값을 바꾼다
 ├─ lock_docs / lock_guild ─ 잠금
 ├─ journal · 캐시 · 파일
 ├─ emit_post ────────────► post + wait 줄들: 줄 세워 둠 (with 는 지금 읽어 둠)
 │                        └► 나머지 post 줄: 전용 스레드 큐에 넣고 바로 돌아온다 (with 는 지금 읽어 둠)
 └─ 잠금 풀림 ─────────────► post + wait 줄들: 여기서 돈다 — 끝나야 명령이 반환된다   [잠금 밖]
                              전용 스레드(하나, 순서 보존)
                               └─ 줄마다: when → with 읽기 → call(rhai) 또는 action
                                   └─ 기록된 명령: send/run → delivery
                                                  notify/backup → guild (함수가 끝난 뒤)
```

- **훅은 어떤 잠금 안에서도 돌지 않는다**(BUG-339). 기다리는 줄은 변경 안에서 줄만 세우고, 잠금이 풀리는 순간
  (`MutationGuard` 가 사라질 때, 함수가 반환되기 전) 돈다. 그래서 그 줄이 `openguild` 로 같은 길드를 고쳐도
  막히지 않는다 — 예전엔 잠금을 쥔 채 돌아 시한(8초)까지 멈췄다가 잘렸다. 바뀌기 전(`pre`) 줄도 전부 잠금 전에
  묻는다(삭제 · 캠페인 댓글도).
- **`with` 는 변경 순간의 모습이다.** 줄이 도는 때는 잠금이 풀린 뒤라, 그때 파일을 읽으면 그사이 다른 변경이
  고친 모습을 본다. 그래서 알림을 보내는 순간(잠금 안) 읽어 일감에 싣는다.
- **전달 스레드는 하나다.** 전달은 대부분 기다림(HTTP 응답)이고, 순서가 보존되면 플러그인 쪽에서
  다시 맞출 필요가 없다. 풀을 만들어 얻는 것 없이 실패 모드만 는다.
- **스크립트는 I/O 가 없다.** rhai 샌드박스에서 판단만 하고 `send` · `run` · `notify` · `backup` 은
  **기록만** 한다. 실행은 함수가 끝난 뒤 한다 — 판단 도중 길드가 안 바뀌고, 시험은 기록만 보면 된다.
  읽기용 편의 함수(`status_name` · `link` 등)는 코어가 채워 준다(`plugins/info.rs`).
- **시한** — 줄마다 `timeout_ms`(기본 10초, 코어가 60초에서 자른다). 넘기면 `on_timeout` 대로.
  스크립트가 던지면 `on_error` 대로. 안 적으면 **그냥 진행** — 플러그인이 망가져도 길드는 쓸 수 있게.
- **격리** — 플러그인 하나의 패닉은 `catch_unwind` 로 끊는다. 실패는 삼키지 않고 문제 목록에
  모은다(`Store::plugin_problems`) — 앱의 관리 → 플러그인 '문제' 칸, CLI 의 stderr.

## 시간마다 도는 줄 — `every` (DEV-458)

이벤트가 아니라 시간이 되면 돈다. 줄에는 `every`(`m` · `h` 는 경과 시간, `d` 는 날짜, 최소 `1m`)와 `call` 만 적고,
함수는 **아무것도 받지 않는다** — 읽을 것은 함수가 `query("quest", "due:overdue")` 로 고른다(권한 `query`).

- **앱과 서버만 잰다.** CLI 는 명령이 끝나면 꺼지므로 안 돈다. `Ticker` 가 전용 스레드에서 30초마다 보고, 런타임이 버려지면
  (다시 불러오기 · 길드 바꾸기) 함께 멈춘다.
- **한 기계에서 한 번.** 줄마다 마지막으로 돈 시각을 `~/.openguild/plugin-schedule/{길드}/{플러그인}.json` 에 적고 옆의
  `.lock` 을 잠근 채 고른다 — 같은 기계의 앱과 서버가 둘 다 열어도 한쪽만 돈다. 다른 기계는 각자 돈다. 훅이 보는 데이터
  폴더에 두지 않은 것은 훅이 지우면 몰래 다시 돌기 때문이다.
- 처음 허용하면 곧 한 번 돈다. 꺼져 있던 동안 놓친 것은 켜질 때 **한 번만** 돈다.

## 바뀐 일 없이 — 들어감 · 커스텀 이벤트 (DEV-489)

길드가 바뀐 것이 아니라 **그 순간**을 알리는 이벤트 둘. 변경 지점(`ops`)이 아니라 `events/fire.rs` 가 만들어 같은 출구로
보낸다 — 줄 고르기 · `when` · 전달은 다른 이벤트와 같다.

- **`guild.entered`** — 앱 · 웹 화면이 길드에 들어갔다(`e.via` = `app` / `web`). 화면이 옮겨 간 뒤 길드가 바뀌었으면
  (처음 · 다른 길드 · 원격 서버 · 홈에 나갔다 다시) `POST /api/events/entered` — 로컬이면 앱 명령 `fire_guild_entered`(scope
  gui), 원격 · 웹이면 서버(scope server, 알림은 그 창으로). 새 창으로 연 문서 창은 안 알린다. CLI 는 내지 않는다 — 명령마다
  길드를 여닫아 매번 날 것이다. 기다리지 않는다.
- **`custom.이름`** — 길드는 내지 않고 `openguild event fire` 로만 난다(`e.data` = `--data`). 받은 줄이 끝날 때까지
  기다린 뒤(`drain`) 알림과 이번에 생긴 문제를 돌려준다 — CLI 는 모은 알림을 stdout 으로, 서버는 `POST /api/events/fire` 의
  응답으로(이름 없는 요청은 그 요청만의 창 이름을 지어 받는다). **내장 이벤트는 못 일으킨다** — 일어나지 않은 변경을 꾸며
  막는 줄 · 기록하는 줄을 속일 수 있어서다.
- **`*` · `*.동사` 에 안 걸린다** — 이름(`guild.*` · `custom.*` 까지)으로만. 바뀐 일을 다 받아 옮기는 플러그인에 갑자기
  섞이지 않게. `pre` 단계는 없고(적재 때 막는다), 대상(`subject`)이 없어 `with` 도 없다. `when` 은 `via` · `data.…`.
- 커스텀 이름은 미리 알 수 없어 `names::ALL` 밖이다 — 적재 검사는 모양(`custom.` + 소문자 · 숫자 · `_` · `-`)만 보고,
  이벤트 이름 자리(`&'static str`)에는 구독하는 줄이 있을 때만 `names::intern` 으로 넣는다.

## 전달

| | `post` | `run` |
|---|---|---|
| 무엇 | HTTP 요청 (reqwest blocking) | 자식 프로세스 |
| 받는 것 | 본문 JSON · 헤더 `X-OpenGuild-Plugin-Chain` | stdin 에 JSON · 아래 환경변수 |
| 비밀값 | url · 헤더 · `body_env` 에서 `${ENV}` 를 **보낼 때** 푼다 | 설정값이 자식 환경에 들어간다(args 로 넘기면 `ps` 에 보이므로) |
| 끝 | 2xx 가 아니면 실패 | 종료 코드 0 이 아니면 실패. 시한이 지나면 **프로세스 그룹째** 죽인다(손자까지) |
| OS 차이 | 없음 | `[actions.*.run.windows]` 등으로 갈래. Windows 에서는 콘솔 창을 안 띄운다 |

`run` 자식이 받는 환경변수 — 코어가 **항상** 넣고, 설정값이 이 이름을 덮어쓰지 못한다.

| 이름 | 무엇 |
|---|---|
| `OPENGUILD_PLUGIN_DIR` | 플러그인 코드 폴더 |
| `OPENGUILD_PLUGIN_DATA_DIR` | 이 플러그인의 데이터 폴더 — `~/.openguild/plugin-data/{길드}-{해시}/{플러그인}/` |
| `OPENGUILD_GUILD_DIR` | 길드 루트 — 훅이 `openguild` 를 다시 부를 수 있게(BUG-330) |
| `OPENGUILD_PLUGIN_CHAIN` | 거쳐 온 플러그인 — 되돌이 막기 |

**작업 폴더는 길드 루트다**(DEV-425). AI 를 부르는 훅에서는 작업 폴더가 곧 AI 가 보는 세상이라, 데이터 폴더에서
띄우면 길드를 못 봤다. 플러그인 폴더로는 되돌리지 않는다 — 동의 지문이 그 폴더의 모든 파일을 보므로 훅이 출력을 옆에
쓰는 순간 자기 동의를 깨고 한 번 돌고 멈췄다(BUG-279). 출력은 `$OPENGUILD_PLUGIN_DATA_DIR` 에 절대경로로 쓴다.

stdout · stderr 는 CLI 의 표준출력에 섞지 않는다(파이프가 깨진다). 대신 끝까지 읽으며 **마지막 4KB · 8줄만** 쥐었다가,
실패하면 그 끝부분을 실패 메시지에 싣는다(BUG-336) — 종료 코드만으로는 이유를 알 수 없었다.

## 되돌이 막기

이벤트마다 **거쳐 온 플러그인 목록**(체인)을 싣는다. 목록에 이미 있는 플러그인에는 보내지 않는다.
목록은 서로 다른 이름으로만 자라므로 반복은 반드시 끝난다 — A → B 는 되고 A → A, A → B → A 는 막힌다.

| 어디서 | 어떻게 |
|---|---|
| 체인이 붙는 곳 | `origin::current()` — 작업(tokio task)에 붙은 값 → 프로세스 기본값 → 없으면 사람 |
| `run` 자식에게 | `OPENGUILD_PLUGIN_CHAIN` (JSON 배열). 환경변수라 파이프 건너 손자까지 간다 |
| CLI 가 받을 때 | 시작할 때 환경에서 읽어 프로세스 기본값으로 — `cli/src/main.rs` 의 `set_process_default` |
| HTTP 로 | 헤더 `X-OpenGuild-Plugin-Chain` (퍼센트 인코딩). 서버는 요청마다 작업에 붙인다 |
| 거르는 곳 | `runtime.rs` — `event.origin.has(이름)` |

**체인이 끊기면 막을 것도 없다.** `env -i` 로 환경을 비우거나, 떼어 던져 놓고 나중에 다른 길로 길드를
바꾸면 "사람이 한 것" 이 된다.

## 컴포넌트마다 다른 것

| | CLI | 앱 | 서버 |
|---|---|---|---|
| 적재 | **명령마다** 새로 읽는다 | 길드를 열 때 한 번 | 시작할 때 한 번 |
| 정의가 바뀌면 | 다음 명령에 바로 | 관리 → 플러그인 **[다시 읽기]** (자동 감지 없음). 허용·철회·길드 전환 때도 다시 꽂는다 | `openguild plugin reload --remote …` (서버 기계에서만) |
| 끝날 때 | 전달을 **2초만** 기다리고 나간다(`OPENGUILD_PLUGIN_DRAIN_MS`). 못 끝내면 경고 — `run` 자식은 부모가 죽어도 혼자 끝낸다 | 계속 산다 | 종료 때 유예 |
| `notify` 가 가는 곳 | stderr(`event fire` 는 모아 stdout 으로) | 앱 알림(`AppNotifier` → `plugin-notify` 이벤트) — 표시 시간(`seconds`, 0 이면 닫을 때까지)과 누르면 열 문서 · 댓글(`open` · `comment`)을 받는다(DEV-477) | stderr, 그리고 **그 일을 일으킨 창**(DEV-490, `asks::Remote::notify_to`) — 창마다 알림 줄에 쌓여 앱 · 웹은 `GET /api/plugin-asks?notices=1` 로 질문과 함께 가져가 카드로, 원격 `event fire` 는 응답으로 받는다. 창이 없거나 닫혔으면 안 쌓는다 |
| 알림함(DEV-478) | `notify` 와 실패를 `.guild/notices/` 에 적는다(`core/src/notices.rs`) | 같은 파일. 실패는 `plugin-problem` 이벤트로 빨간 실패 카드를 띄우고 종을 다시 읽게 한다(BUG-407 — DEV-381 · DEV-478 때는 시끄럽다고 카드를 안 띄웠는데, 실패를 모르고 지나갔다) | 같은 파일 — 원격은 `/api/notices` 로 읽는다 |
| `ask()` 가 묻는 곳(DEV-479) | 터미널이면 `(y/N)`(`guild::Terminal`), 아니면 아니요 | 앱 창 — 같은 중계(`plugins::asks`)에 이 앱 이름으로 묻고, 화면이 `wait_plugin_asks` 로 가져가 먼저 답한 창의 답을 쓴다 | **그 일을 일으킨 창** — 요청의 `x-openguild-client` 가 이벤트 `origin` 에 실리고, 그 창이 `GET /api/plugin-asks`(바뀔 때까지 최대 25초)로 가져가 `POST /api/plugin-asks/{id}` 로 답한다. 원격 CLI 는 명령 동안 뒤에서 가져와 터미널에서 묻는다 |
| 시간마다 도는 줄 | 안 돈다 | 30초마다 확인 | 30초마다 확인 |
| 동의 받는 곳 | `plugin allow` | 관리 → 플러그인 | 받지 않는다(그 기계의 CLI) |
| 길드를 안 열었을 때 | — | 적재 자체를 막는다 — 임시 자리(Welcome)가 신뢰 목록에 들어가지 않게 | — |

## 확인 창 — `ask()` (DEV-479)

스크립트가 함수 **도중에** 사람의 답을 받는 유일한 길이다(`query()` 와 같은 자리). 권한 `ask` 를 밝힌 플러그인만.

- **물을 곳이 없으면 아니요** — 터미널이 아닌 CLI(에이전트 · 스크립트), 서버에서 사람이 일으키지 않은 일(시간 실행 — 앱에서는 앱 창에 묻는다), 이름을
  안 붙인 클라이언트, 40초 넘게 질문을 가지러 오지 않은 창(닫힌 것으로 본다), 10분 안에 답이 없을 때. 못 본 질문에
  "예" 로 넘어가지 않는다.
- **기다린 시간은 줄의 시한에 세지 않는다**(`Script::time_asking`) — 늦게 "예" 했다고 막히면 안 된다.
- 창은 붙은 곳(로컬 ↔ 원격)이 바뀌면 기다리던 요청을 버리고 새 곳에서 바로 다시 가져온다 — 안 그러면 새 서버가
  그 창을 닫힌 것으로 보고 아니요로 답했다.
- 원격 CLI 는 명령이 끝나면 더 답할 수 없다 — 막을지 묻는 일은 `pre` 줄에 쓴다.
- 시험 파일은 묻지 않고 `set_answer(true)` 로 정한 답(기본 아니요)을 받는다.

## 알려진 빈틈

| | |
|---|---|
| 시험 파일도 지문에 든다 | REQ-029 |

## 파일 지도

**`core/src/events/`**

| 파일 | 무엇 |
|---|---|
| `mod.rs` | `Event` · `Phase` · `EventSink` · `Events`(출구 한 개, 없으면 아무것도 안 함) |
| `names.rs` | 공개 이벤트 이름 |
| `payload.rs` | 공개 모양 |
| `catalog.rs` | 내부 변경 ↔ 공개 이벤트 대조표, 누락 검사 |
| `origin.rs` | 체인 — 되돌이 막기 |
| `fire.rs` | 바뀐 일 없이 내는 이벤트 — `guild.entered` · `custom.이름` (DEV-489) |
| `tests.rs` | 이벤트가 **실제 변경에서** 나오는지 |

**`core/src/plugins/`**

| 파일 | 무엇 |
|---|---|
| `mod.rs` | 정의(`PluginDef`) · 읽기 · 검증 · `load_for(scope)` · 데이터 폴더 |
| `sources.rs` | 소스 등록과 "이 길드에서 쓴다" |
| `consent.rs` | 동의 · 지문 · 자동 허용 |
| `values.rs` | 설정값 저장과 풀기 |
| `runtime.rs` | `PluginRuntime` — `EventSink` 구현, 줄 고르기, 전용 스레드, drain |
| `order.rs` | 줄 순서 — `run_after` · `run_before`, 플러그인끼리의 순서 (DEV-414 · DEV-469) |
| `groups.rs` | 줄 묶음 `[[groups]]` — 같은 조건 · 데이터 · 순서를 한 번만 (DEV-415) |
| `schedule.rs` | 시간마다 도는 줄 — `every`, `Ticker`, 기계마다 한 번 (DEV-458) |
| `when.rs` | 줄의 조건 |
| `related.rs` | 줄의 `with` — 대상과 연결된 데이터 읽기 |
| `script.rs` | rhai 샌드박스 · 명령 기록 |
| `info.rs` | 스크립트용 읽기 함수(상태 이름 · 링크 …) |
| `delivery.rs` | `post` · `run` 실제 전달 |
| `guild.rs` | `notify` · `backup` — 스크립트가 시킨 길드 일, 함수 도중의 `query()` 읽기 |
| `summary.rs` | 무엇에 동의하는지 사람 말로 |
| `view.rs` | 컴포넌트가 보여 줄 상태(`PluginStatus`) — 앱과 서버가 같은 모양 |
| `check.rs` · `schema.rs` · `testing.rs` | `plugin check` · `plugin schema` · `plugin test` |
| `tests.rs` | 적재 · scope · 동의 · 비밀값 거부 |

**입구 쪽** — `cli/src/main.rs` 의 `install_plugins_for_cli` · drain, `gui/src/lib.rs` 의
`install_plugins_for_gui` · `AppNotifier`, `gui/src/commands.rs` 의 `plugin_*` 명령,
`server/src/main.rs` 의 적재와 `routes/meta.rs` 의 `reload_plugins`, `routes/events.rs`(들어감 · `event fire`)와
`routes/plugin_asks.rs`(질문 · 창으로 가는 알림), CLI 의 `handle_event`(`event list` · `event fire`).
