# openguild 사용 가이드

> 처음 설치한 사용자를 위한 빠른 시작 + 핵심 기능 안내.

---

## 1. 첫 실행

설치 후 시작 메뉴 또는 바탕화면에서 **openguild** 를 실행하면 Welcome 화면이
열립니다. 길드를 새로 만들거나, 기존 길드 폴더를 열 수 있습니다.

### 플랫폼별 설치본

| 플랫폼 | 첨부 파일 | 비고 |
|--------|----------|------|
| Windows x64 | `openguild_{version}_x64-setup.exe` | GUI / CLI / 서버 선택 설치 + PATH 등록 옵션 |
| Linux x64 | `.deb` / `.rpm` / `.AppImage` | GUI 만 포함 |
| macOS (Apple Silicon) | `openguild_{version}_aarch64.dmg` | GUI 만 포함. Intel 맥은 대상 외 |
| macOS CLI / Server | `openguild_{version}_macos_arm64_cli-server.tar.gz` | 사전 빌드된 실행 파일. Rust/Cargo 불필요 |

**macOS 첫 실행 — Gatekeeper.** 코드 서명을 하지 않은 빌드라 그냥 더블클릭하면
"개발자를 확인할 수 없기 때문에 열 수 없습니다" 로 막힙니다. 둘 중 하나로 한 번만
통과시키면 그 뒤로는 평범하게 열립니다.

1. Applications 에서 openguild 를 **우클릭(또는 Control-클릭) → 열기 → 열기**
2. 또는 터미널에서 격리 속성 제거:

```bash
xattr -dr com.apple.quarantine /Applications/openguild.app
```

macOS 에서 CLI(`openguild`)·서버(`openguild-server`)는 dmg 에 들어 있지 않습니다.
같은 Release의 tar.gz를 내려받아 설치합니다.

```bash
tar -xzf openguild_*_macos_arm64_cli-server.tar.gz
cd openguild_*_macos_arm64_cli-server
sudo install -d /usr/local/bin
sudo install -m 755 openguild openguild-server /usr/local/bin/
openguild --version
openguild-server --version
```

### 길드 만들기

길드 = 한 프로젝트 단위. (예: "내 개인 프로젝트", "팀 X 의 사이드 프로젝트")

1. Welcome 화면에서 **"새 길드 만들기"** 클릭.
2. 빈 폴더 선택 (예: `C:\Users\me\Projects\my-app`).
3. 길드 이름 입력 (예: `my-app`).
4. 자동으로 `my-app.guild` 마커 파일 + `.guild/` 디렉토리 (캐시 / 백업) 생성.

### 기존 길드 열기

- Welcome 의 **"폴더 열기"** → 길드 폴더 선택.
- 또는 탐색기에서 `*.guild` 파일을 더블클릭 (파일 연결 등록됨).
- 최근에 열었던 길드는 자동 목록에 표시.

### 지우기

**길드(`.guild` 가 든 폴더)는 어떤 방법으로 지워도 그대로 남습니다** — 사용자 문서입니다.

| 플랫폼 | 방법 |
|--------|------|
| Windows | 설정 → 앱 → openguild → 제거(또는 설치 폴더의 `uninstall.exe`). 앱 · CLI · 서버 · 바로가기 · PATH 등록을 지웁니다. **"앱 데이터 삭제"** 를 고르면 이 기계의 설정도 지웁니다(아래). |
| macOS 앱 | `/Applications/openguild.app` 을 휴지통으로. |
| macOS CLI / Server | tar.gz 안의 `./uninstall.sh` — 기본은 CLI · 서버만, `--app` 이면 앱도, `--settings` 면 설정과 앱 데이터도. 지울 것을 보여 주고 묻습니다(`--yes` 면 안 묻는다). |
| Linux | 패키지 관리자로(`sudo apt remove openguild` / `sudo dnf remove openguild`), AppImage 는 파일을 지운다. |

이 기계의 설정은 `~/.openguild/`(Windows `%USERPROFILE%\.openguild\`)에 있습니다 — 최근 길드 · 언어 ·
테마 · 플러그인 허용 · 플러그인 설정값(토큰 같은 비밀값) · 서버 설정. 앱만 지우고 다시 깔 생각이면 남겨 두면
됩니다. `~/.openguild/plugin-data/` 는 플러그인이 남긴 기록(삭제 감사 로그 · 받은 편지함 등)이라 제거 프로그램도
지우지 않습니다 — 필요 없으면 직접 지우세요.

---

## 2. 핵심 개념

| 용어 | 의미 |
|------|------|
| **Guild** | 한 프로젝트 단위. 폴더에 `{name}.guild` 마커 파일로 표시. |
| **Quest** | 개별 이슈 (작업 / 버그 / 요청). 타입 + 번호로 식별 (`DEV-001`, `BUG-045` 등). |
| **Sub-quest** | quest 의 하위 작업. parent quest 가 자동으로 sub 목록 갖춤. |
| **Prerequisite** | 선행 quest. A 의 prereq B → A 시작 전 B 가 필요. |
| **Campaign** | 마일스톤 / 다음 업데이트 묶음. quest 들을 선택적으로 링크. |
| **Status** | quest 의 진행 상태 (open / in_progress / testing / done / on_hold / cancelled / returned). 사용자 정의 가능. |
| **Urgency** | 1=Critical / 2=High / 3=Medium / 4=Low. |

---

## 3. 데이터는 어디에?

`.guild/` 폴더 안:

```
my-app/
├── my-app.guild              ← 길드 마커 (TOML)
└── .guild/
    ├── quests/
    │   ├── DEV-001.md        ← quest 본문 (frontmatter + markdown)
    │   ├── DEV-001.comments.md  ← 공개 댓글 (git 공유)
    │   └── DEV-001.memo.md      ← 비공개 메모 (gitignored)
    ├── campaigns/            ← 캠페인
    ├── types/                ← quest 타입 정의 (DEV / BUG / REQ ...)
    ├── statuses/             ← 상태 정의
    ├── rules/                ← 길드 규칙 문서
    ├── index.db              ← 쿼리 캐시 (자동 재구축 가능)
    └── backups/              ← 자동 백업 (journal + snapshot)
        ├── journal.db
        └── snapshots/
```

### 텍스트 에디터로 직접 열어보세요

각 quest 는 평범한 Markdown 파일. VS Code, Obsidian, GitHub web 등 어디서든
편집·검색 가능합니다. 깊이 들어간 도구 없이도 데이터를 직접 확인하세요.

### git 친화

`.guild/quests/*.md`, `.guild/campaigns/`, `.guild/library/`, `.guild/rules/*.md`, `.guild/types/`,
`.guild/statuses/` 모두 git tracked 권장. 캠페인 · 도서관 폴더의 `.counter.toml` 은 번호를 다시 쓰지 않게
막는 파일이라 함께 넣는다(퀘스트 번호는 `types/` 에 있다). diff / blame / branch / PR 자연스럽게
활용 가능.

`.guild/index.db` / `.guild/backups/` / `.guild/positions.json` 은 자동으로
`.gitignore` 처리. 손실되어도 파일에서 재구축 가능.

### 둘이 같은 본문을 고치면

앱에서 본문을 고치는 사이 다른 사람(또는 에이전트)이 같은 본문을 고쳐 먼저 저장했다면,
나중에 저장하는 쪽이 **먼저 저장한 글을 조용히 덮지 않습니다**(퀘스트 · 도서관 · 규칙 본문,
댓글 수정).

- 서로 **다른 줄**을 고쳤으면 그냥 합쳐서 저장합니다 — 아무 화면도 안 뜹니다.
- **같은 줄**을 다르게 고쳤을 때만 고르는 화면이 뜹니다. 부딪힌 곳마다 "지금 저장된 것 / 내가 쓴 것 /
  둘 다" 를 고르면 합친 글이 편집기에 들어가고, 확인한 뒤 저장합니다. 닫아도 내 글은 편집기에 남습니다.
- 편집하는 사이 퀘스트의 타입이 바뀌었거나(번호가 바뀜) 지워졌으면 저장을 막고 알려 줍니다.
- 제목 · 긴급도 · 기한 · 상태처럼 값 하나짜리는 합칠 수 없어 나중에 저장한 값이 남습니다.
- 파일에 `<<<<<<<` 같은 충돌 표시를 넣지 않습니다.

CLI 는 `quest show <번호> --field version` 으로 번호를 읽고 `quest update … --base-version <번호>`
로 보내면, 그사이 바뀌었을 때 저장하지 않고 지금 내용을 보여 줍니다(종료 코드 1). `library update`,
`rule set` 도 같습니다 — 번호는 `library show` 의 `version:` 줄, `rule show --json` 의 `version` 에 있습니다.
안 보내면 예전처럼 덮어씁니다.

### git 안 써도 안전

`backups/journal.db` (모든 변경 의도 기록) + `backups/snapshots/*.db` (시점별
사본) 으로 시점 복원 가능. 관리 → 백업 에서 합니다.

---

## 4. CLI 도구

Windows installer에서는 GUI와 함께 `openguild`(CLI)와
`openguild-server`(HTTP 서버)를 선택 설치할 수 있습니다. "Add to PATH"를
체크하면 명령 프롬프트에서 바로 실행됩니다. macOS는 위 tar.gz를 별도로
설치하며, Linux GUI 패키지에는 CLI와 Server가 포함되지 않습니다.

### 자주 쓰는 명령

```bash
# 현재 폴더의 길드를 자동 탐색해서 실행. 없으면 init 안내.
openguild quest list

# 새 quest
openguild quest new --type DEV --title "API 추가"

# 상태 변경
openguild quest move DEV-001 in_progress

# 타입 변경 — 새 타입의 다음 번호를 받는다(옛 → 새 번호를 출력). 댓글 · 메모 · 첨부가 따라간다
openguild quest retype DEV-001 BUG

# 댓글 추가 (stdin 으로 본문)
echo "디자인 확정함." | openguild quest comment add DEV-001 --author alice

# 댓글 삭제 — 답글은 그대로 남는다. --with-replies 면 그 밑의 답글까지 모두
# (앱의 삭제 확인 창에서는 '답글 n개까지 모두 삭제' 체크박스)
openguild quest comment remove DEV-001 3 --force --with-replies

# 기본 접힘 — 앱에서 처음부터 접혀 보인다(모두에게 같은 시작값). --replies 는 밑의 답글, --off 는 풀기
openguild quest comment fold DEV-001 3

# 메모 (비공개)
echo "TODO: foo 확인" | openguild quest memo set DEV-001

# 형광펜 — 읽기 화면에서 칠한 곳. campaign · rule · library 도 같은 모양
openguild quest highlight list DEV-001
# 칠할 글은 화면에 보이는 글자 그대로(`**` 같은 기호 없이), 한 문단 안에서. 여러 번 나오면 --nth
# 이미 칠한 곳과 겹치거나 맞닿으면 하나로 합친다
openguild quest highlight add DEV-001 "칠할 글" [--part body|memo|comment:3] [--nth 2]
openguild quest highlight remove DEV-001 <형광펜 id>

# 이 문서를 참고하는 문서 — 본문 · 댓글에 [[DEV-001]] 을 적은 문서. campaign · rule · library 도 같은 모양
openguild quest backlinks DEV-001

# 길드 규칙 (top-level 은 `rule` 단수형만, 복수형 alias 없음)
openguild rule list
echo "내용" | openguild rule new branch-policy

# 캠페인
openguild campaign new --title "베타 1.0"
openguild campaign link C-001 DEV-001

# 도서관 폴더 — 옮기면 하위 폴더·문서 경로가 함께 바뀜 (옮겨 갈 부모 폴더는 미리 있어야 함)
openguild library folder new 아키텍처/결정
openguild library folder new 보관
openguild library folder move 아키텍처/결정 보관/결정

# 도서관을 파일 시스템으로 — 폴더 구조 그대로 펼칩니다(제목이 파일 이름).
# 도서관의 폴더는 진짜 디렉터리가 아니라 문서가 적어 둔 값이라, 밖으로 가져갈 때 만들어집니다.
openguild library export ~/내보낸도서관
openguild library export ~/내보낸도서관 --folder 아키텍처
openguild library export ~/내보낸도서관 --id <문서-번호>

# 태그 색·설명 (한글 이름 가능)
openguild tag add 리팩터링 --color "#e94f4f" --description "동작은 그대로"

# 태그로 거르기 — 여러 개면 모두 가진 것만(화면의 태그 줄과 같은 규칙)
openguild quest list --tag backend
openguild quest list --tag backend,api
openguild library list --tag 설계

# 쿼리로 거르기 — 띄어 쓰면 그리고(& · AND), | 나 OR = 또는, 앞의 - 나 NOT = 아닌 것(값이 없는 문서도 든다), ( ) 로 묶기, 키 없는 낱말 = 검색
#   여러 값 = any(a, b) 하나라도 · all(a, b) 모두 · only(a, b) 정확히 이것들만, 범위 a..b(끝 제외) · a..=b(끝 포함) · a.. · ..=b, * = 아무 글(tag:ui-*),
#   /정규식/ = 대소문자 무시(낱말 · id · status · tag · type · folder · author · title · body). 키 있는 값은 완전일치(대소문자 무시), title · body 는
#   부분일치(=값 은 완전일치, 부분일치 · 검색은 띄어쓰기를 무시 — 알림함 으로 '알림 함' 도 찾는다). 결과의 제목에서 낱말 · title · body · 정규식에 걸린 글자가 칠해진다
#   화면(퀘스트 목록 · 보드 설정 · 캠페인 · 도서관)은 검색칸 앞의 [검색 | 쿼리] 에서 '쿼리' 를 고른다
#   없는 상태 · 타입(status:opn), 뜻 없는 비교 · 범위(tag:<=a, urgency:3..1), 값을 잇다 만 tag:a|b 는 오류로 알려 준다
#   키: id(DEV-001 · DEV-001.. · DEV-* · /정규식/) · status · type · tag(none = 태그 없음, "none" = 그 이름의 태그) · campaign(번호 · none) · urgency(2 · 1..=3 · <=2)
#       · due(overdue · none · <=날짜 · 날짜..날짜) · required_due · desired_due · campaign_end(값은 due 와 같음)
#       · parent · child · prereq · successor(번호 · none — child:DEV-001 = DEV-001 을 자식으로 둔 퀘스트)
#       · discussion(unresolved · resolved · none) · created · updated(날짜 — 이 기계 시간대, 시각은 비교 · 범위로
#         >=2026-11-01T10:00) · title · body
#       · commented(마지막 댓글 — created 와 같은 값 · none). updated_at 은 제목 · 본문 · 긴급도 · 상태 · 부모 · 기한(캠페인은 체크리스트도)을
#         고칠 때 바뀌고, 댓글 · 태그 · 선행 · 캠페인 연결로는 안 바뀐다 — "이후 바뀐 것" 은
#         --updated-after 와 commented:>=날짜 를 둘 다 본다
#   due 는 필수 기한과 연결된 진행 중 캠페인의 끝 날 중 이른 것 — 따로 보려면 required_due · campaign_end.
#   희망 기한은 desired_due 로만 본다. 띄어 쓴 값은 "따옴표"로. 서버는 ?q= 로 받는다.
#   서버는 조건을 받는 경로에서 모르는 조건(?nope=1)을 무시하지 않고 400 으로 거절한다.
openguild quest list -q 'status:any(open, in_progress) -tag:wip urgency:1..=2'
openguild quest list -q '(tag:urgent | due:overdue) -status:done'
openguild quest list -q 'title:/^로그인/ due:2026-11-01..2026-12-01'
openguild quest list -q 'campaign:C-001 due:overdue'
openguild quest list -q 'parent:DEV-001 "로그인 화면"'
openguild quest list -q 'commented:>=2026-10-20'      # 그날 이후 댓글이 달린 퀘스트
openguild quest list -q 'required_due:overdue'        # 필수 기한이 지난 것만(캠페인 끝 날은 안 본다)
openguild quest list -q 'prereq:none child:none discussion:none'  # 선행 · 자식 · 토론이 없는 것

# 캠페인 · 도서관도 같은 문법 — 키만 다르다(다른 키를 쓰면 쓸 수 있는 키를 알려 준다)
#   캠페인: status(active · done) · start · end(날짜 · <=날짜 · >=날짜 · none; end:overdue = 끝 날이 지났는데 진행 중)
#           · quest(그 퀘스트가 연결된 캠페인, none = 연결된 퀘스트 없음) · checklist(open · done · none) · created · updated. 낱말은 제목 · 설명 · 번호
#   도서관: tag(none = 태그 없음) · folder(하위 폴더까지, 대소문자 무시, none = 최상위만) · created · updated. 낱말은 제목 · 본문 · 번호
#   셋 다 id · title · body 를 쓸 수 있다
#   댓글: id(문서 안의 번호) · quest · campaign(달린 문서 — 번호 · 범위 · * · none) · author · parent(답글을 받은 번호, none = 답글이 아닌 것)
#         · discussion(unresolved · resolved · none) · created · updated · body. 서버는 /api/comments?q=
openguild campaign list -q 'end:overdue'
openguild campaign list -q 'quest:DEV-001'
openguild library list -q 'tag:any(설계, 결정) -folder:보관 updated:2026-10-01..'
openguild comments -q 'author:claude discussion:unresolved'   # 길드 전체 댓글(기본 오래된 순 20개, --limit)
openguild comments -q 'quest:DEV-001 created:>=2026-11-01 -parent:none'
openguild quest list --commented-after 2026-10-20     # 같은 것을 옵션으로 (--commented-before 도 있다)

# 관계로 거르기 — 쿼리의 parent · child · prereq · successor 를 옵션으로도
openguild quest list --parent DEV-001                 # DEV-001 의 직계 자식(--child-of 와 같다). --no-parent = 최상위
openguild quest list --has-child                      # --no-child · --has-prereq · --no-prereq 도 있다
```

전체 명령은 `openguild --help` / `openguild <명령> --help` 참조.

> **제목은 `--title`, 이름은 위치 인자** — 만들 때 번호가 자동으로 붙는 것
> (`quest new`, `campaign new`, `library new`)은 번호가 식별자이고 제목은 필드
> 하나일 뿐이라 `--title "..."` 로 받습니다. 입력한 이름이 곧 식별자인 것
> (`rule new <slug>`, `template new <이름>`, `library folder new <경로>`,
> `type add <PREFIX>`, `status add <name_en>`, `tag add <slug>`)만 위치 인자입니다.

> **Windows PowerShell 주의**: 위처럼 `echo "한글" | openguild ...` 로
> 파이프하면 콘솔 인코딩 설정에 따라 한글이 깨질 수 있습니다. 깨지면
> UTF-8 파일에 내용을 적어두고 `--file <PATH>` 로 넘기세요 (댓글/메모/
> 규칙/quest 본문 명령 전부 지원).

### 플러그인 (0.6.0)

퀘스트가 생기거나 댓글이 달렸을 때 **내가 만든 프로그램**을 부를 수 있습니다.
설정은 길드 안에 두고 git 으로 공유되지만, **돌릴지 말지는 각자의 기계에서**
정합니다 — 동료가 만든 설정이 `git pull` 만으로 내 컴퓨터에서 실행되면 안
되니까요.

```
.guild/plugins/{이름}/plugin.toml    ← 정의 (git 공유)
.guild/plugins/{이름}/*.rhai         ← 판단·가공 스크립트 (선택)
.guild/plugins/{이름}/*.test.rhai    ← 그 스크립트의 시험 (선택)
~/.openguild/plugin-consent.json     ← 허용 여부 (이 기계에만, git 아님)
```

필드 · 스크립트 함수 · 이벤트를 모두 담은 설명서는 설치본에 들어 있습니다 —
`openguild docs show plugins --full`, 만드는 순서와 시험은
`openguild docs show plugin-guide --full`. 에이전트에게 플러그인을 맡길 때도
이 두 명령을 알려 주면 소스를 찾지 않아도 됩니다.

정의는 **언제 무엇을 할지**를 줄로 적습니다. 한 플러그인이 여러 줄을 가질 수 있습니다.

```toml
#:schema ../plugin.schema.json

name        = "ai-notify"
description = "새 퀘스트와 토론 댓글을 내 서비스로 보냅니다."
scope       = ["cli", "gui"]
scripts     = ["main.rhai"]

# 어디로 나가는지는 **여기에만** 있습니다. 스크립트는 이름만 압니다.
[actions.out.post]
    url     = "https://내-서비스.example/hook"
    headers = { Authorization = "Bearer ${MY_API_KEY}" }

# 줄 1 — 조건만으로 바로 보냅니다(스크립트 없이).
[[handlers]]
    post   = ["quest.created"]
    action = "out"
    [handlers.when]
        "quest.urgency" = [1, 2]

# 줄 2 — 스크립트 함수가 판단하고, 필요하면 `send("out", 본문)` 을 적습니다.
[[handlers]]
    post = ["comment.added"]
    with = ["subject"]          # fn on_comment(e, subject)
    call = "on_comment"
```

줄 하나에 적는 것:

| 칸 | 뜻 |
| --- | --- |
| `post` / `pre` | 언제 볼지. `pre` 는 **바뀌기 전** — 막거나 값을 바꿀 수 있고, 언제나 기다립니다. |
| `call` / `action` | 무엇을 할지. 스크립트 함수를 부르거나, 동작을 바로 실행합니다. |
| `when` | 이 줄이 불릴 조건(전부 만족). `"change.to" = ["done", "closed"]` |
| `with` | 함수가 이벤트 뒤에 받을 연결 데이터 — `subject`, `parent`, `children`, `prereqs`, `campaigns`, `quests`. 스크립트 없이 바로 보내는 줄은 본문의 `with` 칸에 실어 보냅니다(`with.subject.title` 등) — 댓글 이벤트에서 "그 퀘스트" 를 알 수 있습니다. |
| `wait` | 이 줄이 끝날 때까지 기다립니다(기본은 안 기다림). |
| `id` | 줄 이름 — 화면과 오류 메시지가 이 줄을 가리킬 때 씁니다. |
| `run_after` / `run_before` | 같은 플러그인 안의 다른 줄(`id`)과의 순서. 안 적으면 적힌 순서. |
| `command` | 댓글 명령 — `comment.added` 만 보는 줄에서 댓글 본문이 정확히 이 글일 때만 돕니다(`"/deploy"`, `"${COMMAND}"`). |
| `every` | 이벤트 대신 **시간마다** — `every = "1d"`. 함수는 받는 것 없이 불립니다. 아래 참고. |
| `timeout_ms`, `on_timeout`, `on_error` | 시한과, 넘거나 던졌을 때 할 일(`continue` / `block`). |

스크립트는 **밖으로 못 나갑니다.** 파일도 네트워크도 없고, 할 일을 *적기만* 합니다 — 적힌
것은 함수가 끝난 뒤 코어가 실행합니다.

```rhai
fn on_comment(e, subject) {
    if !e.comment.discussion { return; }
    send("out", #{ text: `[${subject.id}] ${e.comment.body}` });   // 동작 이름만 압니다
    notify(`${e.subject.id} 에 토론 댓글`);                         // 권한이 있어야 합니다
}
```

스크립트가 쓸 수 있는 것:

- `send(이름, 본문)` / `run(이름, 입력)` — `[actions]` 의 동작을 부릅니다.
- `notify(글)` / `backup()` — 길드에 시키는 일. **`permissions = ["notify", "backup"]`** 으로
  밝혀야 합니다(허용 화면에 그대로 보입니다).
- `notify(글, #{ seconds: 10, open: "DEV-001", comment: 3 })` — 앱 알림의 표시 시간과 누르면 갈 곳을 정합니다.
  `seconds` 는 초(0 = 닫을 때까지, 최대 3600, 없으면 기본 시간), `open` 은 퀘스트 · 캠페인 · 도서관 문서 번호,
  `comment` 는 그 문서의 댓글 번호입니다(`open` 과 함께, 도서관 제외). `icon: "created"` 는 무엇이 새로 생긴 알림(새 퀘스트 등) —
  카드 앞 아이콘이 종 대신 ⊕ 가 됩니다. 틀린 값은 스크립트 오류입니다. CLI 는 글만 찍습니다. 서버는 그 일을
  일으킨 창(원격으로 붙은 앱 · 웹 · CLI)에 보냅니다 — 앱 · 웹은 알림 카드로, 원격 `event fire` 는 출력으로 받습니다.
- 앱 · CLI · 서버 어디서 보낸 알림이든, 플러그인이 돌다 실패한 것도 **알림함**에 남습니다 — 앱 상단바의 종, `openguild notice list`. 아래 "알림함" 참고.
- `query(대상, 쿼리)` — 길드를 읽어 목록을 받습니다. **`permissions = ["query"]`** 로 밝혀야 합니다. 아래 참고.
- `ask(글)` / `ask(글, #{ yes: "지우기", no: "그대로", danger: true })` — 확인 창을 띄우고 **답을 기다려** 예면 `true`,
  아니면 `false` 를 돌려줍니다. **`permissions = ["ask"]`** 로 밝혀야 합니다. `yes` · `no` 는 단추 이름(40자까지),
  `danger` 는 빨간 단추(포커스가 "아니요" 에서 시작). 어디에 묻는지는 플러그인이 도는 곳이 정합니다.
  - **앱**(`scope` 에 `gui`): 앱 창에 뜹니다. 창이 여럿이면 먼저 답한 창의 답을 씁니다.
  - **CLI**(`cli`): 터미널에서 `(y/N)` 으로 묻습니다. 터미널이 아니면(에이전트 · 스크립트 · 파이프) 아니요.
  - **서버**(`server`): **그 일을 일으킨 창** — 원격으로 붙은 앱 · 웹 · 터미널의 CLI — 에 뜹니다. 시간마다 도는 줄처럼
    사람이 일으키지 않은 일, 그 창이 이미 닫혔을 때(40초 넘게 연락이 없을 때)는 아니요입니다. 원격 CLI 는 명령이
    끝나면 더 답할 수 없어서, 바뀐 뒤(`post`) 줄의 질문은 대개 아니요가 됩니다 — 막을지 물을 때는 `pre` 줄에 씁니다.
  - 10분 안에 답이 없으면 아니요. 답을 기다린 시간은 스크립트 시간 상한에 세지 않습니다.
  - 시험 파일에서는 묻지 않고 `set_answer(true)` 로 정한 답을 받습니다(정하지 않으면 아니요).
- `config("키")` — 사용자가 설정 화면에 넣은 값. 넣은 적이 없고 기본값도 없으면 `()` 입니다.
- `guild_name()`, `status_name("in_progress")`, `type_name("DEV")`, `link("quest", "DEV-001")`,
  `now()`, `ago(시각)`, `truncate(글, 수)`, `plain_text(마크다운)`.
  - 언어는 골라 쓸 수 있습니다 — `status_name("done", "en")`. 안 주면 이 기계의 언어 설정을
    따릅니다. 두 언어를 다 받으려면 `status_info("done")` → `#{ slug, ko, en, color, done,
    order }`. `done` 은 "완료로 세어지는 상태인가" 라, 슬러그를 외워 박지 않아도 됩니다.
    타입은 파일에 설명 한 줄뿐이라 언어 선택이 없습니다(`type_info("DEV")` 는 색까지 줍니다).
- `runtime()` — 지금 어디서 도는지: `"cli"` · `"gui"`(앱) · `"server"`. 정의의 `scope` 이름과 같습니다. 같은 플러그인이
  CLI 에서는 조용히, 앱에서는 알리게 할 때 씁니다. 시험 파일에서는 `set_runtime("gui")` 로 정합니다(정하지 않으면 `""`).
- `import "경로" as 이름` — 여러 플러그인이 공통 함수를 나눠 씁니다(폴더 밖도 됩니다).

`pre` 줄의 함수는 **돌려주는 값**으로 말합니다 — 글자면 막을 이유, 표면 바꿀 칸, `false` 면 그냥
막습니다. `comment.added` 에서는 `#{ folded: true }`(본문) · `#{ replies_folded: true }`(밑의 답글)로
그 댓글을 **처음부터 접어 둘** 수 있습니다 — 봇의 긴 로그 같은 것. 이미 달린 댓글은 `run` 으로
`openguild quest comment fold DEV-001 3`(답글은 `--replies`, 풀기는 `--off`, 캠페인은
`campaign comment fold`)을 부릅니다. 접힘은 모두에게 같은 시작값이고, 사람이 화면에서 펼치면 그
사람 화면에서는 펼친 채로 남습니다. 이벤트는 나지 않습니다(보기 상태라). `#{ instead: "문장" }` 은 **대신 처리함** — 저장하지 않지만 실패가 아니라, 앱은 오류 대신 그
문장을 안내로 띄우고 입력을 비웁니다(CLI 는 그 문장을 찍고 정상 종료). 댓글 명령에 씁니다:

```toml
[[handlers]]
    pre     = ["comment.added"]
    command = "/session"        # 본문이 이 글일 때만
    call    = "open_session"    # 일을 맡기고 #{ instead: "세션을 엽니다" } 를 돌려준다
```

**플러그인끼리의 순서.** 한 이벤트에 여러 플러그인이 걸리면 읽은 순서(길드 폴더 이름순, 그 뒤 소스)로
돕니다. 바뀌기 전(`pre`) 단계에서는 앞 플러그인이 막거나 대신 처리하면 **거기서 끝나고** 뒤 플러그인은
그 이벤트를 못 봅니다. 순서는 정의 맨 위에 다른 플러그인 이름으로 바꿉니다 — `run_after = ["claude-session"]`,
`run_before = [...]`. 같은 댓글 명령(`command`)을 둘 이상이 잡으면 관리 → 플러그인 과
`openguild plugin check` 가 경고합니다.

**시간마다 도는 줄.** `pre` / `post` 대신 `every` 를 적으면 이벤트가 아니라 시간이 부릅니다:

```toml
permissions = ["notify", "query"]

[[handlers]]
    id    = "기한 지남"
    every = "1d"       # s · m · h(경과 시간) · d(날짜), 최소 1m
    call  = "digest"   # fn digest() — 받는 것 없이 불립니다
```

```rhai
fn digest() {
    let late = query("quest", "status:any(open, in_progress) due:overdue");
    if late.is_empty() { return; }
    notify(`기한 지남 ${late.len()}건`);
}
```

- 일어난 일이 없으니 줄에는 `call` 만 적습니다(`action` · `when` · `with` · `wait` 는 못 씁니다). 밖으로 보낼 때는 함수에서 `send()` · `run()` 을 부릅니다.
- 앱 · 서버에서만 돕니다(CLI 는 명령이 끝나면 꺼집니다). 같은 기계에서 둘 다 열어도 한 번만 돕니다.
- 처음 허용하면 곧 한 번, 그 뒤로 `every` 마다. 꺼져 있던 동안 놓친 것은 켤 때 한 번만 돕니다.
- `1d` 는 **날짜**가 바뀌면 돕니다 — 그날 처음 켤 때 한 번(켜 둔 채면 자정에). 24시간마다는 `24h` 로 씁니다.
- 시험에서는 `set_query("quest", "쿼리", [목록])` 로 결과를 정하고 `tick("기한 지남")` 으로 그 줄을 돌립니다.

**길드에 들어갈 때 · 원할 때.** 바뀐 일이 아니어도 플러그인을 부를 수 있습니다:

- **`guild.entered`** — 앱 · 웹이 길드에 들어갈 때마다(앱을 켜 길드를 열 때, 다른 길드로 바꿀 때, 원격 서버에 붙을
  때, 웹 화면을 열 때). 같은 길드 안에서 화면을 옮기는 것과 새로고침은 들어간 것이 아니고, 홈에 나갔다 다시 들어가면
  다시 납니다. `e.via` 는 `app` / `web`. 로컬 길드면 앱의 플러그인(`scope: gui`), 원격 서버면 서버의 플러그인
  (`scope: server`)이 받고, 그 알림은 들어간 그 창에 뜹니다. CLI 는 명령마다 길드를 여닫으니 내지 않습니다.
- **커스텀 이벤트 `custom.이름`** — 길드가 저절로 내지 않고 `openguild event fire custom.이름` 으로만 납니다.
  `--data '{"k": 1}'` 로 보낸 값은 `e.data`. 받은 줄이 끝날 때까지 기다린 뒤 플러그인의 `notify` 글을 **표준 출력**으로
  찍습니다(에이전트가 읽게). 실패한 줄이 있으면 종료 코드 1. `--remote` 면 서버의 플러그인을 일으키고 그 알림을 받아 찍습니다.
  이름은 `custom.` 뒤에 영문 소문자 · 숫자 · `_` · `-`. 내장 이벤트(바뀐 일 · `guild.entered`)는 직접 일으킬 수 없습니다.
- 둘 다 바뀐 일이 아니라 `*` · `*.동사` 에 걸리지 않습니다 — 이름(`guild.entered` · `guild.*` · `custom.todo` · `custom.*`)으로
  구독합니다. 바뀌기 전(`pre`) 단계는 없습니다.

```toml
# 앱으로 들어갈 때마다, 그리고 에이전트가 부를 때 할 일을 알린다.
scope       = ["gui", "cli"]
permissions = ["notify", "query"]

[[handlers]]
    post = ["guild.entered", "custom.todo"]
    call = "todo"
```

```bash
openguild event fire custom.todo     # → todo: 할 일 3건
```

**`query(대상, 쿼리)`.** 대상은 `quest` · `campaign` · `library` · `comment`, 쿼리는 목록 화면 · `quest list -q` 와 같은 문법입니다. 시간마다 도는 줄뿐 아니라 이벤트 줄의 함수에서도 쓸 수 있습니다.

```rhai
let list = query("quest", "tag:test");     // 'test' 태그가 달린 것
list[0].status == "open"                   // 글자 · 숫자 비교
"ui" in list[0].tags                       // 태그 포함 여부
list[0].required_due < "2027-01-01"        // 날짜는 글자로 비교
list[0].desired_due == ()                  // 값 없음

// 'test' 만 달린 것 · 정확히 'test' 와 'ui' 만 달린 것
let only = query("quest", "tag:only(test)");
let both = query("quest", "tag:only(test, ui)");
```

- 없으면 빈 배열입니다. 쿼리가 틀리면 오류이고, `try` 로 받지 않으면 그 함수의 일을 버리고 멈춥니다.
- 한 건의 모양은 그 문서가 이벤트로 올 때(`e.quest` · `e.campaign` · `e.book` · `e.comment`)와 같습니다. 퀘스트는 기한과 `comment_count` 가, 댓글은 `target`(`{ kind, id }`, 이벤트에서는 `e.target`)이 더 있습니다. 댓글에는 본문과 반응(`reactions`: `{ emoji, authors }` 목록)이 들어 있습니다. 쿼리 키(`start:` · `folder:` · `discussion:unresolved`)는 이것과 별개입니다.
- 함수의 첫 `query()` 때 밖에서 바뀐 파일을 먼저 맞춥니다. `pre` 줄은 바뀌기 전, `post` · `wait` 줄은 바뀐 뒤의 길드를 봅니다. 기다리지 않는 `post` 줄은 차례를 기다리는 동안 그 뒤의 변경까지 볼 수 있으니, 그 시점의 값은 `e` 로 봅니다.

- `description` 은 선택입니다. 적어 두면 데스크톱 관리 → 플러그인 과
  `openguild plugin list` 에 그대로 보입니다 — 나머지 필드는 전부 기계가 읽는
  값이라, 없으면 남이 이 플러그인을 허용할지 정할 때 "무슨 일을 하는가" 를
  알려주는 것이 하나도 없습니다. 500자까지.
- `inputs` 로 **사용자에게 받을 값**을 선언하면 데스크톱 관리 → 플러그인 에
  입력란(텍스트·체크박스·선택상자·숫자)이 뜹니다. 넣은 값은 이 컴퓨터의
  `~/.openguild/plugin-values.json` 에 길드별로 저장되고 git 에는 안 올라갑니다.
  정의에서는 `${KEY}`, 스크립트에서는 `config("KEY")` 로 씁니다.
- `scope` 는 **필수**입니다. `cli` / `gui` / `server` 중에서 고릅니다.
  `server` 를 넣으면 그 서버를 쓰는 **모두**에게 적용됩니다.
- 동작은 `post`(HTTP 로 보내기)와 `run`(프로그램 실행, 이벤트는 stdin) 둘뿐입니다.
- `run` 은 운영체제마다 다른 명령을 적을 수 있습니다 — `windows = { command =
  "powershell", args = [...] }` (`macos`, `linux` 도). 셸 스크립트는 Windows 에서 못 돌므로
  예제 `backup-archive`·`desktop-notify` 는 Windows 용 PowerShell 스크립트를 함께 둡니다.
- `run` 은 **길드 폴더**(`.guild` 파일이 있는 곳)에서 돕니다 — AI 를 부르는 훅이 길드를
  볼 수 있게. 훅이 **파일을 쓰는 자리**는 따로 있습니다: 데이터 폴더
  `~/.openguild/plugin-data/{길드}/{플러그인}/`, 훅에는 `$OPENGUILD_PLUGIN_DATA_DIR` 로
  알려 줍니다. 상대 경로로 쓰면 길드 안에 떨어져 git 에 뜨니 **절대경로로** 씁니다.
  `.guild` 안은 직접 고치지 말고 `openguild` 명령으로 고칩니다(캐시가 어긋납니다).
  플러그인 폴더에도 쓰지 않습니다 — 그 폴더는 동의 지문의 대상이라 무언가를 쓰면 동의가
  풀려 스스로 꺼집니다. 플러그인과 함께 배포한 파일을 부르려면 `${OPENGUILD_PLUGIN_DIR}`,
  길드 경로는 `$OPENGUILD_GUILD_DIR`, 어디서 불렸는지는 `$OPENGUILD_RUNTIME`(`cli` · `gui` · `server`)입니다.
  슬랙·디스코드 연동 같은 건 그 둘 중 하나로 여러분의 프로그램이 합니다.
- **API 키를 직접 적으면 거부됩니다.** `plugin.toml` 은 git 에 올라가니까요.
  `${MY_API_KEY}` 처럼 환경변수 참조만 쓸 수 있고, 값은 보낼 때 이 기계의
  환경에서 읽습니다.

만들면서 확인하는 것:

```bash
openguild event list                           # 볼 수 있는 이벤트와 `with` 목록
openguild event fire custom.이름                # 커스텀 이벤트를 일으켜 받은 줄의 알림을 본다
openguild plugin check .guild/plugins/내것      # 돌리기 전 검사 (오류가 있으면 종료 코드 1)
openguild plugin test .guild/plugins/내것       # *.test.rhai 의 test_ 함수들
openguild plugin schema --out plugin.schema.json  # 편집기 자동 완성용
```

시험은 나가는 것 없이, 실제와 같은 실행 규칙으로 돕니다.

```rhai
// main.test.rhai
fn test_done_goes_out() {
    set_config("ON_STATUS", true);                       // 이 시험에만 먹습니다
    let r = fire("quest.status_changed",
                 #{ ok: true, quest: #{ id: "DEV-001" }, change: #{ to: "done" } });
    assert_eq(r.commands.len(), 1);
    assert_eq(r.commands[0].action, "out");
}
```

허용은 이렇게 합니다:

```bash
openguild plugin list                    # 무엇이 돌고 무엇이 대기 중인지
openguild plugin allow ai-notify         # 무엇에 동의하는지 내용만 보여줌
openguild plugin allow ai-notify --yes   # 실제로 허용
openguild plugin revoke ai-notify        # 철회 — 다시 허용할 때까지 안 돎
openguild plugin allow --all --yes       # 지금 있는 것 전부 허용
openguild plugin revoke --all            # 지금 있는 것 전부 철회
openguild plugin trust --yes             # 자동 허용 켜기 — 새로 오거나 바뀐 것도 묻지 않음
openguild plugin untrust                 # 자동 허용 끄기 — 돌던 것은 그대로
```

`allow <이름>` 은 그 플러그인이 **무엇을 하는지**를 줄마다 풀어 보여 줍니다 — 언제 무엇을
하는지, 막을 수 있는지, 길드에 무엇을 시키는지, 어디로 나가는지, 어떤 환경변수를 쓰는지
(값은 안 보여 줍니다), 그리고 정의 원문과 스크립트 전체.

전체 허용·전체 해제는 **지금 있는 것들의 상태를 한 번에 바꿀 뿐**이라, 그 뒤에도
하나씩 허용·철회할 수 있습니다. 앞으로 추가되거나 git 으로 바뀌어 오는 플러그인까지
묻지 않으려면 **자동 허용**을 켭니다 — 켜 둔 동안에도 직접 철회한 것은 안 돕니다.

예제는 `examples/plugins/` 에 있습니다 — 텔레그램 알림, 데스크톱 알림,
삭제 감사, **백업 쌓아 두기**(`backup-archive` — 길드 안의 백업은 7개만 남지만 정해 둔
폴더에는 제한 없이 모입니다), **댓글 `/session` 으로 claude 세션 열기**(`claude-session` — 댓글 명령 ·
대신 처리. 새 세션은 그 퀘스트의 본문 · 댓글부터 읽으라는 첫 메시지로 시작), **기한 지난 퀘스트를 하루에 한 번 알림**(`overdue-digest` — 시간마다 도는 줄).

**길드 밖 폴더의 플러그인도 쓸 수 있습니다.** 플러그인 여럿을 담은 폴더를 **소스**로 등록하고,
그중 이 길드에서 쓸 것을 고릅니다. 복사하지 않고 그 자리에서 읽으므로 원본을 고치면 그대로
반영되고(동의는 다시 묻습니다 — 도는 앱·서버에는 아래 **다시 읽기** 뒤에), 여러 길드가 같은
플러그인을 나눠 씁니다.

```bash
openguild plugin source add ~/dev/my-plugins   # 소스 등록 (이 기계)
openguild plugin available                     # 소스들이 내놓는 것
openguild plugin add backup-archive            # 이 길드에서 쓴다 (돌리려면 allow 가 따로 필요)
openguild plugin add ~/dev/one-plugin          # 폴더 하나면 등록 + 사용까지 한 번에
openguild plugin remove backup-archive         # 안 쓴다 — 파일은 안 지움
openguild plugin source list / remove <이름>
```

`.guild/plugins/` 는 그대로 늘 읽힙니다 — 길드에 딸린 것이고 git 으로 공유됩니다. 소스와
"이 길드에서 쓴다"는 기록은 이 기계(`~/.openguild/`)에만 남습니다. 길드 것과 소스 것의 이름이
겹치면 적재에서 거부하고, 소스 폴더가 사라지면 이유와 함께 목록에 남습니다.

데스크톱 앱에서는 **관리 → 플러그인** 에서 같은 일을 합니다.

- **+ 플러그인 추가** — 폴더를 고릅니다. 플러그인이 하나면 바로 이 길드에서 쓰고, 그 항목으로
  데려가 스크립트를 펼쳐 둡니다 — 무엇에 동의하는지 읽고 그 자리에서 **허용**합니다. 여럿 든
  폴더는 소스로만 등록되고, 아래 **소스 (이 기계)** 목록에서 쓸 것을 고릅니다.
- 목록의 각 플러그인에 **출처**(이 길드 / 소스 이름과 경로)가 보이고, 소스에서 온 것에는
  **이 길드에서 빼기** 가 있습니다(파일은 그대로).
- **소스 해제** 는 그 소스에서 쓰던 것을 이 기계의 모든 길드에서 뺍니다. 폴더는 지우지 않습니다.

**다시 읽기.** 앱과 서버는 길드를 열 때 플러그인을 한 번 읽고 들고 있습니다. `git pull` 이나
직접 편집으로 정의가 바뀌어도 **다시 읽기 전까지는 옛 정의가 돕니다** — 손보는 중인 정의가
저장되는 순간 돌기 시작하지 않도록 일부러 자동으로 읽지 않습니다. 바뀐 정의는 다시 읽을 때
동의가 풀려 멈추고, 다시 허용해야 돕니다.

- 데스크톱: 관리 → 플러그인 → **다시 읽기**. (허용·철회·추가·빼기는 누르는 즉시 다시 읽습니다.)
- 서버: 서버가 있는 기계에서 `openguild plugin reload --remote http://<서버 주소>`.
  **같은 기계에서 온 요청만** 받습니다(루프백, 또는 서버가 묶인 주소 그대로). 서버를 역방향
  프록시 뒤에 같은 기계로 두면 모든 요청이 같은 기계로 보이니, 프록시에서
  `/api/plugins/reload` 를 막으세요.
- CLI: 실행할 때마다 새로 읽으므로 따로 할 일이 없습니다.

**목록은 웹에서도 보입니다** — 브라우저로 서버에 접속해 관리 → 플러그인 을 열면
어떤 훅이 걸려 있고 무엇이 돌고 있는지 볼 수 있습니다. 다만 **허용·철회는 안
됩니다.** 동의는 기계마다 따로 남는 것이고, 팀이 함께 쓰는 주소로 동의를 받으면
"누구의 동의인가" 가 흐려지기 때문입니다. 서버 쪽 허용은 서버가 있는 기계에서
위 CLI 로 하세요.

**플러그인이 자기 자신을 다시 부르지 않습니다.** 훅이 `openguild` 명령으로 길드를 바꾸면 그 변경도
이벤트가 되는데, 그 이벤트는 **그 변경을 일으킨 플러그인에게는 다시 가지 않습니다** — 끝없이 도는
일이 없습니다. 다른 플러그인은 받습니다(예: 훅이 만든 백업을 `backup-archive` 가 복사). 이벤트의
`origin` 에 누가 일으켰는지가 실립니다 — 사람이면 `{"by": "user", "chain": []}`, 플러그인이면
`{"by": "plugin", "chain": ["거쳐 온 플러그인", …]}`. `run` 훅이 부른 `openguild` 는 환경변수
`OPENGUILD_PLUGIN_CHAIN` 으로 이 목록을 이어 받고, `--remote` 로 서버를 부르면 요청 헤더
`X-OpenGuild-Plugin-Chain` 으로 넘깁니다. `post` 훅도 이 헤더를 붙여 보내므로, 받는 쪽이 다시
openguild 서버를 부르는 중계라면 그 헤더를 그대로 전달하세요.

환경변수라서 **파이프 건너 손자까지** 따라갑니다 — `claude -p | openguild quest comment add …`
의 `openguild` 도 물려받습니다. 반대로 **체인이 끊기면 막을 것도 없습니다.** `env -i` 나
`env -u OPENGUILD_PLUGIN_CHAIN` 으로 환경을 비우고 부르거나, `nohup … &` 로 떼어 던져 놓고
한참 뒤에 다른 경로로 길드를 바꾸면 그 변경은 "사람이 한 것" 으로 보입니다.

**이벤트는 쓰기를 한 그 프로세스가 만듭니다.** 파일을 지켜보다가 나오는 것이 아닙니다. 훅이
부른 CLI 가 댓글을 달면 `comment.added` 도 그 CLI 안에서 만들어지고 거기 꽂힌 플러그인이
받습니다 — 같은 길드를 열어 둔 앱은 그 댓글에 대해 이벤트를 내지 않습니다(화면에는 곧바로
보입니다 — 앱 · 서버가 댓글 파일을 보고 열린 화면에 알립니다).

**늦게 온 알림은 `version` 으로 거릅니다.** 바뀐 뒤 이벤트에는 그 파일을 openguild 가 몇 번
고쳤는지가 `version` 으로 실립니다. 앱과 CLI 처럼 프로세스가 다르면 알림이 도착하는 순서가
뒤바뀔 수 있으니, 같은 대상에 대해 **더 큰 번호를 이미 받았으면 작은 번호는 버리면** 됩니다.
본문 파일과 댓글 파일은 따로 셉니다 — `comment.*` 의 번호는 그 대상의 댓글 파일 번호라서
`quest.*` 의 번호와 비교하지 않습니다. 첨부 · 메모 · 일지 · 백업 · 정의(타입 · 상태 · 태그) 이벤트와
바뀌기 전(`pre`) 이벤트에는 번호가 없습니다. 번호는 순서만 알려 줍니다 — 파일을 직접 고치거나
git 으로 합치면 건너뛰거나 겹칠 수 있으니 "바뀌었나" 를 판단하는 데는 쓰지 마세요.

훅이 나가는 동안 명령이 멈추지는 않습니다. 느린 훅 하나가 `openguild quest comment
add` 를 붙잡지 않도록 따로 보내고, 명령이 끝나기 직전에 잠깐만 기다립니다.
플러그인 하나가 실패해도 길드 동작과 다른 플러그인은 멀쩡합니다.

**바로 쓸 수 있는 예제**가 저장소의 `examples/plugins/` 에 있습니다:

- `telegram-quest-status` — 퀘스트에 `notify` 태그를 붙이면 그 퀘스트의 상태가
  바뀔 때 텔레그램 메시지가 옵니다.
- `desktop-notify` — 이 컴퓨터의 앱이나 CLI(AI 포함)에서 퀘스트·댓글이 생기면 데스크톱 알림 (스크립트 없이 `run` 만).
- `deleted-audit` — 퀘스트가 지워지기 **전에** 무엇이 지워질지 기록.

```bash
cp -R examples/plugins/telegram-quest-status /내-길드/.guild/plugins/   # 길드에 넣어 공유하거나
openguild plugin add examples/plugins/telegram-quest-status          # 이 기계에서만 제자리로 쓰거나
openguild plugin allow telegram-quest-status --yes
```

자세한 내용(이벤트 이름 목록, rhai 스크립트, 시한 설정)은
`openguild event list` 와 `openguild plugin --help` 를 보세요. (`openguild plugin events` 는 `event list` 의 옛 이름 — 0.7.0 에서 없어집니다.)

### 원격 모드

서버 모드로 띄운 다른 곳의 길드를 조작하려면:

```bash
openguild --remote https://my-team.example quest list
# 또는 환경변수
$env:OPENGUILD_REMOTE = "https://my-team.example"
openguild quest list
```

**서버가 실패를 돌려줄 때.** 서버에는 인증이 없어서 응답에 원인 · 경로를 싣지 않습니다. 대신 **오류 번호**를
붙입니다 — 예: `DEV-001 파일을 저장하지 못했습니다. … 서버 운영자에게 오류 번호 e86b94ac 를 알려 주세요`,
그 밖의 내부 오류는 `internal server error (error ID e86b94ac)`. 원인은 서버를 띄운 쪽의 로그에 같은 번호로
남습니다(`error_id=e86b94ac`) — 서버 운영자는 그 번호로 로그를 찾으면 됩니다. 앱 · CLI 는 자기 컴퓨터에서 도니
번호 대신 짧은 원인을 보입니다(읽기 전용 · 다른 프로그램이 쓰는 중 · 디스크 가득 참). 파일을 **읽지** 못할 때도
같은 방식입니다(`DEV-001 파일을 읽지 못했습니다 — …`) — 어느 쪽이든 경로는 보이지 않습니다. 이때 다시 색인(`reindex`)은
그 문서를 빼고 만들지 않고 멈추며, 색인은 그대로 남습니다. 저장에 실패하면 고친 내용은
편집기에 남고 길드도 바뀌지 않으니, 원인을 없앤 뒤 다시 저장하면 됩니다.

---

## 5. 데스크탑 앱 주요 화면

| 화면 | 용도 |
|------|------|
| **Home** | 진행 중 캠페인 carousel / 마감 임박 / 최근 quest. |
| **Quests** | 오른쪽 위 [보드 \| 목록] 으로 보기를 고른다 — 보드는 상태별 레인의 노드 그래프(선행 / 서브 관계), 목록은 트리 / 평면 목록 + 필터. 메뉴는 마지막에 본 쪽으로 간다. |
| **Quest Detail** | 본문 편집 / 댓글 / 메모 / 상태 변경 / 캠페인 링크. 부모 · 서브 · 선행 · 후속 칸마다 "+ 신규"(새 퀘스트를 만들어 그 관계로 연결) · "+ 기존 지정"(있는 퀘스트를 고름)이 있고, 빈 관계는 "+ 연관 추가" 로 고릅니다. 부모 칸에서 고르면 부모가 바뀝니다. 다른 창 · CLI · 에이전트가 단 댓글은 새로고침 없이 바로 나타납니다(OS 파일 알림이 오지 않는 네트워크 드라이브 · Docker 마운트에서는 30초 안에). 댓글을 지울 때 답글이 있으면 "답글 n개까지 모두 삭제" 를 고를 수 있습니다. |
| **Campaigns** | 캠페인 목록 + 체크리스트 + 링크된 quest. 새 캠페인은 모달, 퀘스트 연결에서 바로 새 퀘스트를 만들어 붙일 수 있습니다. |
| **Rules** | 길드 규칙 다중 파일 편집. |
| **문서 검색** (`/search`) | 퀘스트 · 캠페인 · 도서관 · 규칙의 제목 · 본문 · 댓글 · 첨부 이름을 한 번에 찾고 종류 탭으로 나눠 봅니다(제목에서 맞은 것 먼저, 맞은 곳과 발췌, 줄 모양은 팔레트와 같은 종류 · 번호 칩). 한 종류를 고르면 그 목록의 쿼리도 씁니다. 팔레트처럼 검색 글 앞에 `library:` · `quest:` · `campaign:` · `rule:`(줄여 `lib:` · `q:` · `c:` · `r:`)을 쓰면 그 종류 탭으로 옮겨 찾습니다. 댓글 탭의 쿼리는 맞는 댓글을 한 줄씩 보여 주고, 누르면 그 댓글로 갑니다. 검색 팔레트(위쪽 길드 이름)에서 글을 치고 맨 아래 "모든 결과 보기" 로 오거나, 상단바에 올려 둡니다. `/정규식/` 도 됩니다. 띄어쓰기는 가리지 않습니다 — "알림함" 으로 "알림 함" 도 찾습니다(목록 검색 · 페이지 안 찾기 Ctrl/Cmd+F 도 같습니다). 페이지 안 찾기에 `#12` 처럼 댓글 번호만 치면 "댓글 #12로 가기" 가 떠, Enter 로 그 댓글까지 갑니다(접혀 있으면 펼칩니다). |
| **Library** | 문서 + 폴더 트리. 보기는 트리 · 목록(폴더 없이 모든 문서를 번호 · 제목 한 줄씩) · 아이콘 셋입니다. 폴더를 끌어 다른 폴더로 옮기거나 이름을 바꾸면 하위 문서 경로가 함께 바뀝니다. 검색 · 쿼리 결과는 지금 폴더와 하위 폴더의 문서를 한 목록으로 보여 줍니다. |
| **작업 기록** (`/worklog`) | 날짜 · 주 · 월 · 구간별 활동 타임라인과 날짜별 노트. 문서 종류(퀘스트 · 캠페인 · 규칙 · 도서관)와 활동 종류(상태 변경 · 댓글 · 생성 · 토론 · 문서 변경)를 각각 여러 개 골라 거르고, 아래 합계도 걸러진 것으로 셉니다. 고른 것은 다시 열면 풀립니다. 문서는 검색 팔레트와 같은 종류 · 번호 칩과 제목으로 보이고, 상태 변경은 흐름(`open → done`)으로 보입니다. 문서별로 묶으면 그날 처음 → 마지막 상태 하나로 줄이고, 캠페인의 "퀘스트 다 끝남" · "체크리스트 다 끝남"은 무엇이 끝났는지 앞에 붙입니다. 규칙 · 도서관은 한 일(수정 · 생성 · 삭제 · 이름 바꿈)로 보입니다. 홈의 작업 기록 카드나 왼쪽 위 메뉴에서 엽니다. |
| **Tags** | 쓰이는 태그 목록. 여기서 태그마다 색·설명을 정합니다(한글 이름도 됨). |
| **관리 (Admin)** | 길드 관리 — 탭 넷: 퀘스트 구성(타입·상태) / 플러그인 / 백업 / 진단(drift·reindex). |
| **Settings** | 이 기계의 개인 설정만 — 정보·업데이트 확인 / 표시 / 편집기. |

**알림함(상단바의 종).** 오른쪽 아래에 잠깐 떴다 사라진 알림을 다시 봅니다. 안 읽은 것이 있으면 개수가,
그 가운데 오류가 있으면 빨갛게 붙습니다. 종을 누르면 오른쪽 아래 알림 자리가 그대로 알림함이 됩니다 — 지금 떠 있는
알림은 제자리에 두고, 그 사이 사라졌던 알림이 온 순서대로 끼어 들어옵니다. 다시 누르거나 밖을 누르면 그것들만 빠지고,
그때 모두 읽은 것으로 칩니다. 맨 위의 "모두 지우기" 로 비웁니다(닫을 때처럼 카드가 모두 함께 빠집니다).

알림 카드는 뜰 때와 알림함에서 같은 모양입니다 — 종류(플러그인 · 실패 · 앱)와 보낸 곳, 시각, 제목, 본문(길면 한 줄로
접히고 ▾ 로 펼침), 갈 곳(→ 번호와 제목). 누르면 갈 곳으로 갑니다. 마우스를 올리면 오른쪽 위 모서리에 × 가 나오고, 누르면
그 알림을 지웁니다(뜬 알림이면 알림함에서도). 안 읽은 알림은 왼쪽 위 모서리에 점이 붙습니다.

- **플러그인 알림 · 실패** — 앱에서 플러그인이 돌다 실패하면 빨간 실패 카드가 떴다가 사라집니다. `.guild/notices/` 에 남아 앱을 껐다 켜도, 같은 기계의 서버 · CLI 에서 난 것도 보입니다.
  최근 200개 · 30일만 남깁니다. 폴더 안 `.gitignore` 로 git 에 안 올라가고 백업에도 안 담깁니다.
  원격 서버에 붙어 있으면 그 서버의 알림함을 봅니다.
- **앱 알림**(저장 실패 같은 오류 등) — 앱이 켜진 동안만 남습니다. "저장됨" 같은 성공 알림은 남기지 않습니다.
  새 창으로 연 문서 창에는 종이 없어서, 그 창에서 난 알림은 메인 창의 알림함에 모입니다.
- **새 버전 알림** — 초록 종으로 뜨고, 닫을 때까지 남고 알림함에도 남습니다. 카드 안에 릴리스 노트와 "지금 업데이트"
  단추, 받는 중 진행률이 있어, 알림을 닫았어도 알림함에서 설치할 수 있습니다. 아래 "자동 업데이트" 참고.
- **길드 DB 가 앱보다 새로울 때** — 더 새 버전의 앱 · CLI 가 고친 길드를 열면 주황 경고("경고 · 앱")가 닫을 때까지
  남습니다. 카드 안의 "최신 버전 받기" 는 릴리스 페이지를 엽니다. 닫으면 같은 버전 사이에서는 다시 안 뜹니다.

```bash
openguild notice list            # 최근 것부터, 안 읽은 것에 *
openguild notice list --unread   # 안 읽은 것만
openguild notice read            # 모두 읽음 — 앱의 종 표시도 꺼짐
openguild notice remove 1 3      # 지우기 — 번호는 notice list 의 앞 번호(1 이 가장 최근)
openguild notice clear           # 모두 지우기
```

상단바 가운데 검색창은 길드 이름을 보이고, 문서(퀘스트 · 캠페인 · 규칙 · 도서관) 페이지에서는 그 뒤에 지금 문서 번호가
붙습니다. 창이 좁으면 이름만 남습니다.

상단바의 페이지(기본: 홈 · 퀘스트 · 규칙 · 도서관)는 **설정 → 표시 → 상단바 메뉴** 에서 고르고 순서를 바꿉니다. 홈은 빠질
수 없고, 상단바에 없는 페이지는 왼쪽 위 메뉴 버튼 안에 있습니다. 이 기계에만 남는 설정입니다.

---

## 6. 백업 / 복구

- **자동 snapshot**: 변경 50 회 또는 24 시간 마다 자동 (`.guild/backups/snapshots/`).
- **수동 snapshot**: 관리 → 백업 → "+ 새 백업", 또는 `openguild backup new`.
- **복구**: 관리 → 백업 → snapshot 선택 → 복원 (`openguild restore`). 기존
  `index.db` 는 `.pre-restore.db` 로 안전 보관.
- **보관 개수**: 길드 안에는 최근 **7개**만 남고 오래된 것은 지워집니다. 더
  오래 두려면 예제 플러그인 `backup-archive` 를 켜서 길드 밖 폴더에 쌓으세요
  (백업이 생길 때마다 `backup.created` 이벤트로 복사 — 지우지 않습니다).
- **길드 밖 백업 파일로 복구**: 그렇게 쌓아 둔 파일(`시각.db`)로도 되돌릴 수 있습니다.
  데스크톱 앱의 관리 → 백업 → "파일에서 복원…" 에서 파일을 고르면 언제 만든 백업인지,
  파일이 몇 개인지 보여 주고 확인 뒤 복원합니다. CLI 는 `openguild restore --file <파일>`.
  다른 길드의 백업으로 보이면 경고하고, 앱은 "그래도 복원" 을, CLI 는 `--force` 를 요구합니다.
  웹(서버) 화면에서는 아직 안 됩니다.

설치된 사본 위치 기본값:
`%LOCALAPPDATA%\openguild\` (Windows) — 설치할 때 바꿀 수 있습니다.
macOS 는 `/Applications/openguild.app`.

---

## 7. 자동 업데이트

설치된 binary 는 시작 시 GitHub release 의 `latest.json` 을 조회해서 새 버전
감지. Settings → "업데이트 확인" 으로 수동 확인도 가능. 새 버전이 있으면 다른 알림과 같은
알림 카드로 뜨고 알림함에도 남습니다 — 카드 안의 "지금 업데이트" 를 누르면 다운로드 → 서명 검증
→ 재시작이 자동으로 이어집니다. "최신 버전입니다" 도 새 버전 알림처럼 초록으로 뜨고, 확인 실패는 오류 알림으로
뜹니다(실패는 알림함에 남음).

CLI · 서버만 쓴다면 `openguild update --check` 로 새 버전이 나왔는지 봅니다(앱과 같은
`latest.json`). 알려 주기만 하고 설치는 하지 않습니다 — 설치 프로그램이나 릴리스 페이지의
파일로 바꿉니다. CLI 와 서버는 늘 같은 버전이라 이 명령 하나로 둘 다 봅니다. `--json` 이면
`update_available` 로 스크립트에서 쓸 수 있습니다.

---

## 8. 도움말 / 문제 해결

| 상황 | 해결 |
|------|------|
| 파일을 직접 편집했는데 GUI 가 옛 상태 | 앱과 서버는 열 때와 상세 화면에 들어갈 때 파일을 다시 읽습니다. 켜 둔 채 목록이 옛 상태면 상단 reindex 버튼. CLI 는 명령마다 바뀐 파일을 읽습니다. 타입 · 상태 · 태그 정의도 같습니다. 어느 쪽이든 문서를 고치기 전에 그 문서를 파일에서 다시 읽으므로 밖에서 고친 내용을 덮지 않습니다. |
| 다른 PC 에서 git pull 후 quest 안 보임 | 위와 동일. 새 번호도 파일을 보고 정하므로, 받아 온 문서의 번호와 겹치지 않습니다. |
| 캐시 손상 의심 | 관리 → 진단 → Drift 검사, 필요하면 Reindex. |
| `database disk image is malformed` | `index.db`(캐시)가 망가진 것. 열 때 알아서 `backups/index.db.corrupt` 로 옮기고 파일에서 새로 만듭니다. `journal.db` 가 망가졌다고 나오면 그 파일을 다른 이름으로 옮기고 다시 여세요(변경 기록만 잃고 길드 파일은 그대로). |
| 데이터 손실 의심 | 관리 → 백업 → 최근 snapshot 복원. |
| CLI 가 인식 안 됨 | 설치 시 "Add to PATH" 체크 안 했을 가능성. 재설치 또는 수동 PATH 등록. |

문의 / 버그 보고: https://github.com/Jirung-E/openguild
