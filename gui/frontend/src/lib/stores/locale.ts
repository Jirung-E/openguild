// DEV-015 (MVP): 영/한 언어 토글. theme.ts 와 동일 패턴.
//
// 범위: 이 store + t() 사전 + 토글 UI(SettingsQuickMenu) 까지가 1차 — 앱 전역
// 문자열(다른 컴포넌트/CLI/core/server 메시지) 스윕은 후속(DEV-205)에서 점진
// 확장. 영속: localStorage `openguild.locale`. 기본은 'ko' (현재 앱 기본과 동일
// — 기존 사용자 경험 변화 없음).

import { writable } from 'svelte/store';

export type Locale = 'ko' | 'en';

const KEY = 'openguild.locale';

function loadInitial(): Locale {
	if (typeof localStorage === 'undefined') return 'ko';
	try {
		const raw = localStorage.getItem(KEY);
		if (raw === 'ko' || raw === 'en') return raw;
		return 'ko';
	} catch {
		return 'ko';
	}
}

export const locale = writable<Locale>(loadInitial());

locale.subscribe((l) => {
	syncToRust(l);
	if (typeof localStorage === 'undefined') return;
	try {
		localStorage.setItem(KEY, l);
	} catch {
		/* 무시 */
	}
});

/**
 * BUG-274: 데스크톱 앱이면 Rust 쪽 언어(`~/.openguild/locale.json`, CLI · 서버와 같은 파일)도 맞춘다 — 안 하면 Rust 가
 * 만든 문장(오류 · 플러그인 문제)이 영어 화면에 한국어로 낀다. 처음 구독될 때(앱 시동)도 한 번 돈다 — 저장된 값과
 * 어긋나 있었을 수 있다. 웹(서버)은 서버 자신의 설정을 따르므로 하지 않는다. 실패해도 화면 언어는 그대로 바뀐다.
 */
function syncToRust(l: Locale) {
	if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return;
	void import('@tauri-apps/api/core')
		.then(({ invoke }) => invoke('set_locale', { locale: l }))
		.catch(() => {
			/* 화면 언어는 이미 바뀌었다 — Rust 쪽은 다음 변경 때 다시 맞춘다. */
		});
}

export function setLocale(l: Locale) {
	locale.set(l);
}

/**
 * DEV-015 (MVP): 번역 사전. 키는 의미 단위 — 컴포넌트가 늘어날 때마다 점진
 * 추가(DEV-205). 누락 키는 ko 텍스트를 그대로 반환(항상 안전한 fallback).
 */
const DICT: Record<string, { ko: string; en: string }> = {
	// DEV-335: 첨부 이미지 HDR 표시 제한.
	'settings.hdrLimit': { ko: '첨부 이미지 HDR', en: 'Attachment image HDR' },
	'settings.hdrLimitOn': { ko: '사용', en: 'On' },
	'settings.hdrLimitConstrained': { ko: '제한', en: 'Constrained' },
	'settings.hdrLimitOff': { ko: '끄기', en: 'Off' },
	'settings.hdrLimitHint': {
		ko: '끄면(제한/끄기) HDR 화면에서도 이미지가 과도하게 밝게 보이지 않습니다. 지원하는 브라우저에서만 표시됩니다.',
		en: 'Constrained/off keeps images from looking overly bright on HDR displays. Only shown when the browser supports it.'
	},
	'settings.theme': { ko: '테마', en: 'Theme' },
	'settings.theme.system': { ko: '시스템', en: 'System' },
	'settings.theme.light': { ko: '라이트', en: 'Light' },
	'settings.theme.dark': { ko: '다크', en: 'Dark' },
	'settings.uiScale': { ko: 'UI 크기', en: 'UI Scale' },
	'settings.contentWidth': { ko: '컨텐츠 폭', en: 'Content Width' },
	'settings.language': { ko: '언어', en: 'Language' },
	// DEV-456: 상단바 메뉴(사용자 설정).
	'settings.navPages': { ko: '상단바 메뉴', en: 'Top bar menu' },
	'settings.navPagesHint': {
		ko: '체크한 페이지가 이 순서로 상단바에 나옵니다. 나머지는 왼쪽 위 메뉴 버튼 안에 있습니다. 홈은 빠질 수 없습니다.',
		en: 'Checked pages appear in the top bar in this order. The rest are in the menu button at the top left. Home is always shown.'
	},
	'settings.navPageRequired': { ko: '홈은 빠질 수 없습니다', en: 'Home is always shown' },
	'settings.navPageUp': { ko: '앞으로', en: 'Move earlier' },
	'settings.navPageDown': { ko: '뒤로', en: 'Move later' },
	'settings.all': { ko: '전체 설정', en: 'All settings' },

	// DEV-205 / REQ-001: 퀘스트·캠페인 상세 공통 액션 + 섹션 라벨. 두 화면이
	// 영/한 혼재(예: Quest 'Edit'/'Sub-Quests' vs Campaign '편집'/'연결된 퀘스트')
	// 였던 것을 같은 사전 키로 통일 — 언어 토글에도 함께 전환.
	'detail.edit': { ko: '편집', en: 'Edit' },
	'detail.delete': { ko: '삭제', en: 'Delete' },
	'detail.back': { ko: '뒤로', en: 'Back' },
	'quest.section.parent': { ko: '부모 퀘스트', en: 'Parent Quest' },
	'quest.section.subQuests': { ko: '서브퀘스트', en: 'Sub-Quests' },
	'quest.section.prerequisites': { ko: '선행 퀘스트', en: 'Prerequisites' },
	'quest.section.campaigns': { ko: '캠페인', en: 'Campaigns' },
	'quest.section.successors': { ko: '후속 퀘스트', en: 'Successors' },
	'quest.section.successorsHint': {
		ko: '이 퀘스트를 선행으로 가진 퀘스트',
		en: 'Quests that list this quest as a prerequisite'
	},
	'quest.section.tags': { ko: '태그', en: 'Tags' },

	// DEV-205(모듈4 선반영): 퀘스트 상세 태그 섹션 + 삭제 모달. 사용자 보고
	// (삭제 다이얼로그 라벨 미전환/버튼 순서 불일치, 태그 섹션 위치/색).
	'quest.tags.add': { ko: '+ 추가', en: '+ Add' },
	'quest.tags.remove': { ko: '태그 제거', en: 'Remove tag' },
	'quest.tags.none': { ko: '태그 없음.', en: 'No tags.' },
	'quest.tags.placeholder': {
		ko: '새 태그 (공백 구분으로 여러 개)',
		en: 'New tag (space-separated for multiple)'
	},
	'quest.tags.newAria': { ko: '새 태그', en: 'New tag' },
	'quest.tags.addSubmit': { ko: '추가', en: 'Add' },
	'quest.delete.msg': {
		ko: '이 퀘스트를 삭제합니다. 되돌릴 수 없습니다.',
		en: 'This quest will be deleted. This cannot be undone.'
	},
	'quest.delete.subTitle': { ko: '서브퀘스트 처리:', en: 'Sub-quest handling:' },
	'quest.delete.selectAll': { ko: '전체 선택', en: 'Select all' },
	'quest.delete.subHelp': {
		ko: '체크한 항목은 함께 삭제됩니다. 체크하지 않은 항목은 부모에서 분리됩니다.',
		en: 'Checked items are deleted too; unchecked items are detached from the parent.'
	},
	'quest.delete.prereqNote': {
		ko: '선행 퀘스트들은 별도의 퀘스트이므로 영향받지 않습니다.',
		en: 'Prerequisite quests are separate and are not affected.'
	},
	'quest.delete.deleting': { ko: '삭제 중…', en: 'Deleting…' },

	// DEV-205(모듈2 선반영): 캠페인 삭제 확인 다이얼로그.
	'campaign.deleteTitle': { ko: '캠페인 삭제', en: 'Delete campaign' },
	'campaign.deleteMsg1': { ko: '캠페인 "', en: 'Delete campaign "' },
	'campaign.deleteMsg2': {
		ko: '" 을(를) 삭제할까요?\n(soft delete — 복원 가능)',
		en: '"?\n(soft delete — restorable)'
	},
	'campaign.checklistDeleteTitle': { ko: '체크리스트 항목 삭제', en: 'Delete checklist item' },
	'campaign.checklistDeleteMsg': {
		ko: '이 체크리스트 항목을 삭제할까요?',
		en: 'Delete this checklist item?'
	},
	// DEV-205 모듈2: 캠페인 상세 나머지.
	'campaign.statusToggle': { ko: '클릭하여 상태 토글', en: 'Click to toggle status' },
	'campaign.banner': { ko: '배너', en: 'Banner' },
	'campaign.bannerRemove': { ko: '배너 제거', en: 'Remove banner' },
	'campaign.notFound': { ko: '캠페인 없음', en: 'Campaign not found' },
	'campaign.start': { ko: '시작', en: 'Start' },
	'campaign.end': { ko: '종료', en: 'End' },
	'campaign.bodyLabel': {
		ko: '본문 (Markdown) — 첨부는 드래그&드랍 / Ctrl+V 또는 아래 첨부 섹션',
		en: 'Body (Markdown) — attach via drag & drop / Ctrl+V or the attachments section below'
	},
	'campaign.noBody': { ko: '본문 없음.', en: 'No body.' },
	'campaign.addBody': { ko: '본문 추가', en: 'Add body' },
	'campaign.checklist': { ko: '체크리스트', en: 'Checklist' },
	'campaign.noItems': { ko: '항목 없음.', en: 'No items.' },
	'campaign.newChecklistItem': { ko: '새 체크리스트 항목...', en: 'New checklist item...' },
	'campaign.linkedQuests': { ko: '연결된 퀘스트', en: 'Linked quests' },
	'campaign.noLinkedQuests': { ko: '연결된 퀘스트 없음.', en: 'No linked quests.' },
	'campaign.unlinkQuest': { ko: '연결 해제', en: 'Unlink' },
	// DEV-396: 캠페인에서 바로 새 퀘스트를 만들어 연결.
	'campaign.newQuest': { ko: '+ 새 퀘스트', en: '+ New quest' },
	'campaign.linkAfterCreateFailed': {
		ko: '은(는) 만들어졌지만 이 캠페인에 연결하지 못했습니다 —',
		en: 'was created but could not be linked to this campaign —'
	},
	'campaign.linkQuest': { ko: '+ 퀘스트 연결', en: '+ Link quest' },
	'campaign.linkQuestTitle': { ko: '퀘스트 연결', en: 'Link quest' },
	'campaign.searchPlaceholder': { ko: 'ID 또는 제목으로 검색', en: 'Search by ID or title' },
	'campaign.attachFailed': { ko: '첨부 실패', en: 'Attachment failed' },
	'campaign.attachUploadFailed': { ko: '첨부 업로드 실패', en: 'Attachment upload failed' },
	'campaign.imageFilter': { ko: '이미지', en: 'Images' },
	'campaign.bannerSetFailed': { ko: '배너 설정 실패', en: 'Failed to set banner' },
	'campaign.bannerRemoveFailed': { ko: '배너 제거 실패', en: 'Failed to remove banner' },

	// DEV-205 모듈1: Nav 탭 + 액션.
	'nav.home': { ko: '홈', en: 'Home' },
	// DEV-453: 보드 · 목록은 한 메뉴 — 페이지 안에서 고른다.
	'nav.quests': { ko: '퀘스트', en: 'Quests' },
	'nav.viewBoard': { ko: '보드', en: 'Board' },
	'nav.viewList': { ko: '목록', en: 'List' },
	'nav.questViewAria': { ko: '퀘스트 보기', en: 'Quest view' },
	'nav.admin': { ko: '관리', en: 'Admin' },
	'nav.rules': { ko: '규칙', en: 'Rules' },
	'nav.library': { ko: '도서관', en: 'Library' },
	// REQ-040: 전체 문서 검색 페이지.
	'nav.search': { ko: '검색', en: 'Search' },
	'nav.settings': { ko: '설정', en: 'Settings' },
	'nav.more': { ko: '더 보기', en: 'More' },
	// DEV-478: 알림함.
	'inbox.title': { ko: '알림', en: 'Notifications' },
	'inbox.clearAll': { ko: '모두 지우기', en: 'Clear all' },
	'inbox.empty': { ko: '알림이 없습니다', en: 'No notifications' },
	'inbox.dismiss': { ko: '이 알림 지우기', en: 'Remove this notification' },
	// DEV-478: 알림 카드의 종류 줄 · 제목.
	'notice.kind.plugin': { ko: '플러그인', en: 'Plugin' },
	'notice.kind.problem': { ko: '실패', en: 'Failed' },
	'notice.kind.app': { ko: '앱', en: 'App' },
	'notice.kind.error': { ko: '오류 · 앱', en: 'Error · App' },
	'notice.kind.warning': { ko: '경고 · 앱', en: 'Warning · App' },
	'notice.lineFailed': { ko: "플러그인 '{line}' 실행 실패", en: "Plugin line '{line}' failed" },
	'notice.expand': { ko: '펼치기', en: 'Expand' },
	'notice.collapse': { ko: '접기', en: 'Collapse' },
	// DEV-266: 알림 스택 상한 초과 축약 칩 — {n} 은 렌더 시 치환.
	'notif.more': { ko: '+{n}개 더 보기', en: '+{n} more' },
	'notif.open': { ko: '열기', en: 'Open' },
	'nav.settingsQuickMenu': { ko: '설정 퀵메뉴', en: 'Settings quick menu' },

	// DEV-205 모듈5: 설정 페이지.
	'settings.title': { ko: '설정', en: 'Settings' },
	'settings.tabInfo': { ko: '정보', en: 'Info' },
	'settings.tabDisplay': { ko: '표시', en: 'Display' },
	'settings.tabEditor': { ko: '편집기', en: 'Editor' },
	// DEV-379: 플러그인 — 이 기계에서 남의 코드를 돌릴지 정하는 화면.
	'plugins.heading': { ko: '플러그인', en: 'Plugins' },
	'plugins.intro': {
		ko: '이 길드의 플러그인은 .guild/plugins/ 에 있고 git 으로 공유됩니다. 길드 밖 폴더의 플러그인도 더할 수 있습니다(이 기계에만). 동의는 이 기계에만 남습니다 — 허용하기 전에는 돌지 않습니다.',
		en: "This guild's plugins live in .guild/plugins/ and are shared via git. You can also add plugins from folders outside the guild (this machine only). Consent stays on this machine — nothing runs until you allow it."
	},
	// BUG-324 후속: 정의 파일은 `plugin.toml` 이다. `plugin.json` 은 적재가 거부한다 —
	// 화면 문구에도 옛 이름이 남아 있었다.
	'plugins.none': {
		ko: '플러그인이 없습니다. .guild/plugins/{이름}/plugin.toml 로 정의하거나, 데스크톱 앱에서 길드 밖 폴더를 더합니다.',
		en: 'No plugins. Define one at .guild/plugins/{name}/plugin.toml, or add a folder from outside the guild in the desktop app.'
	},
	// REQ-032: 설치본에는 예제가 없다 — 처음 켜는 사람이 보는 자리에 어디 있는지를 둔다.
	'plugins.examplesHint': {
		ko: '예제는 저장소에 있습니다 — 복사해서 고쳐 쓰세요.',
		en: 'Examples live in the repository — copy one and edit.'
	},
	'plugins.examplesLink': { ko: '예제 보기', en: 'Browse the examples' },
	// BUG-325: 소스는 기계에 등록된다 — 이 길드에서 안 쓰는 것은 접어 둔다.
	'plugins.sourceCount': { ko: '플러그인 {n}개', en: '{n} plugins' },
	'plugins.sourceNoneUsed': { ko: '이 길드에서 쓰는 것 없음', en: 'none used in this guild' },
	'plugins.readOnly': {
		ko: '조회만 가능합니다. 허용·철회는 그 길드가 있는 기계의 데스크톱 앱이나 `openguild plugin allow` 로 합니다 — 동의는 기계마다 따로 남습니다.',
		en: 'Read-only here. Allow/revoke from the desktop app on the machine that holds this guild, or with `openguild plugin allow` — consent is per-machine.'
	},
	'plugins.allow': { ko: '허용', en: 'Allow' },
	'plugins.revoke': { ko: '철회', en: 'Revoke' },
	// BUG-288: 전체 허용·전체 해제는 지금 있는 것들의 개별 상태를 한 번에 바꾼다.
	// 앞으로 올 것을 묻지 않는 것은 자동 허용이 따로 맡는다.
	'plugins.allowAll': { ko: '전체 허용', en: 'Allow all' },
	'plugins.revokeAll': { ko: '전체 해제', en: 'Revoke all' },
	'plugins.allowAllConfirm': {
		ko: '지금 목록에 있는 플러그인을 전부 이 기계에서 돌리게 됩니다. 계속할까요?',
		en: 'Every plugin currently listed will run on this machine. Continue?'
	},
	'plugins.autoAllow': { ko: '자동 허용', en: 'Auto-allow' },
	'plugins.autoAllowOn': { ko: '자동 허용 켜기', en: 'Turn on auto-allow' },
	'plugins.autoAllowHint': {
		ko: '새로 추가되거나 바뀐 플러그인도 묻지 않고 돕니다 (직접 철회한 것은 제외)',
		en: 'New or changed plugins run without asking (except ones you revoked)'
	},
	'plugins.autoAllowConfirm': {
		ko: '앞으로 이 길드에 추가되거나 git 으로 바뀌어 오는 플러그인까지, 묻지 않고 돌게 됩니다. 직접 철회한 것은 계속 안 돕니다. 계속할까요?',
		en: 'Plugins added to this guild later, or changed via git, will run without asking. Ones you revoked stay off. Continue?'
	},
	'plugins.pending': { ko: '동의 대기 — 안 돕니다', en: 'Awaiting consent — not running' },
	// DEV-403: 줄 목록
	'plugins.lines': { ko: '언제 무엇을 하는지', en: 'What runs when' },
	'plugins.stagePre': { ko: '바뀌기 전', en: 'Before' },
	'plugins.stagePost': { ko: '바뀐 뒤', en: 'After' },
	'plugins.dests': { ko: '내보내는 곳', en: 'Where it goes' },
	'plugins.reads': { ko: '읽음', en: 'reads' },
	'plugins.permissions': { ko: '길드에 시키는 일', en: 'Can ask the guild to' },
	'plugins.waits': { ko: '기다림', en: 'waits' },
	// DEV-410: `pre` 줄은 막거나 값을 바꿀 수 있다 — 허용 전에 알아야 하는 가장 센 것.
	'plugins.canBlock': { ko: '막거나 값을 바꿀 수 있음', en: 'may block it or change values' },
	// DEV-414: 순서를 적은 줄 — 적힌 순서와 다르게 돌 수 있다.
	'plugins.runAfter': { ko: '{ids} 다음', en: 'after {ids}' },
	'plugins.runBefore': { ko: '{ids} 앞', en: 'before {ids}' },
	// DEV-469: 댓글 본문이 이 글일 때만 도는 줄.
	'plugins.command': { ko: '명령', en: 'command' },
	// DEV-415: 든 묶음 — 묶음의 조건 · 읽는 것은 이미 이 줄에 합쳐져 보인다.
	'plugins.group': { ko: '묶음', en: 'group' },
	// DEV-458: 시간마다 도는 줄 — "1h 마다 퀘스트 `status:open`".
	'plugins.stageEvery': { ko: '{every} 마다', en: 'Every {every}' },
	'plugins.env': { ko: '쓰는 환경변수', en: 'Environment variables' },
	'plugins.envNote': {
		ko: '이름만 — 값은 이 화면에 오지 않습니다',
		en: 'names only — values never reach this screen'
	},
	'plugins.imports': { ko: '불러오는 파일', en: 'Also loads' },
	'plugins.importsNote': {
		ko: '이 파일들은 바뀌어도 다시 묻지 않습니다',
		en: 'changes to these do not ask again'
	},
	'plugins.running': { ko: '돌고 있음', en: 'Running' },
	'plugins.otherScope': {
		ko: '허용됨 (이 앱의 scope 아님 — 여기서는 안 돕니다)',
		en: "Allowed (not in this app's scope — it does not run here)"
	},
	'plugins.showScript': { ko: '스크립트 보기', en: 'Show script' },
	'plugins.hideScript': { ko: '접기', en: 'Hide' },
	'plugins.broken': { ko: '읽지 못한 정의', en: 'Definitions that failed to load' },
	'plugins.problems': { ko: '최근 전달 실패', en: 'Recent delivery failures' },
	// DEV-469: 같은 댓글 명령을 둘 이상이 잡는 것 · 돌고 도는 플러그인 순서.
	'plugins.warnings': { ko: '플러그인끼리 겹침', en: 'Plugins that overlap' },
	// DEV-383: 예전엔 Rust 가 만든 한국어 문장이 그대로 렌더돼 영어 UI 에 끼었다.
	'plugins.noGuild': {
		ko: '아직 길드를 열지 않았습니다 — 플러그인은 이 기계에서 연 길드에만 적용됩니다.',
		en: 'No guild is open yet — plugins apply only to a guild opened on this machine.'
	},
	'plugins.scope': { ko: '적용 범위', en: 'scope' },
	// BUG-279: run 훅의 작업 디렉터리. 플러그인 폴더가 아니다 — 거기 쓰면
	// 동의 지문이 바뀌어 스스로 꺼진다.
	// BUG-329: CLI 허용 화면 · 플러그인 설명 · README 가 전부 "작업 폴더" 라고 부른다. 앱만 다른 이름이라
	// 설명대로 찾으면 앱에 없었다(admin: "작업 폴더가 어디 나와 있다는 건지 모르겠다").
	// DEV-425: 훅은 길드 폴더에서 돈다 — 이 경로는 출력 자리라 '데이터 폴더'. CLI · README 와 같이 바꿨다.
	'plugins.dataDir': { ko: '데이터 폴더', en: 'data folder' },
	// REQ-021: 플러그인 설정값.
	'plugins.valueSave': { ko: '저장', en: 'Save' },
	'plugins.valueClear': { ko: '지우기', en: 'Clear' },
	'plugins.valueSaved': { ko: '저장했습니다', en: 'Saved' },
	'plugins.valueSet': { ko: '설정됨 — 바꾸려면 새로 입력', en: 'Set — type to replace' },
	'plugins.valueMissing': {
		ko: '값이 없어 이 플러그인은 돌지 않습니다.',
		en: 'Unset — this plugin will not run.'
	},
	// DEV-464: 스크립트만 읽는 값 — 비워 두면 플러그인이 정한 대로(설명 참고).
	'plugins.valueEmptyOk': {
		ko: '비어 있습니다 — 비워 두면 플러그인이 정한 대로 합니다.',
		en: 'Empty — the plugin decides what to do without it.'
	},
	'plugins.valueFromEnv': {
		ko: '지금은 환경변수 값을 씁니다.',
		en: 'Currently using the value from your environment.'
	},
	'plugins.valueFromDefault': {
		ko: '지금은 기본값을 씁니다.',
		en: 'Currently using the default.'
	},
	'plugins.valuesPlaintext': {
		ko: '값은 이 컴퓨터의 ~/.openguild/plugin-values.json 에 평문으로 저장됩니다. git 에는 올라가지 않습니다.',
		en: 'Values are stored in plain text at ~/.openguild/plugin-values.json on this machine. They are never committed to git.'
	},
	// DEV-384: 자동 허용 중에는 "허용 전에는 안 돕니다" 가 사실이 아니다.
	'plugins.introAuto': {
		ko: '이 길드의 플러그인은 .guild/plugins/ 에 있고 git 으로 공유됩니다. 길드 밖 폴더의 플러그인도 더할 수 있습니다(이 기계에만). 동의는 이 기계에만 남습니다.',
		en: "This guild's plugins live in .guild/plugins/ and are shared via git. You can also add plugins from folders outside the guild (this machine only). Consent stays on this machine."
	},
	'plugins.retry': { ko: '다시 시도', en: 'Retry' },
	'plugins.allowed': { ko: '허용했습니다', en: 'Allowed' },
	'plugins.revoked': { ko: '철회했습니다', en: 'Revoked' },
	// DEV-400: 길드 밖 플러그인(소스)
	'plugins.add': { ko: '+ 플러그인 추가', en: '+ Add plugin' },
	'plugins.addPick': { ko: '플러그인 폴더 고르기', en: 'Choose a plugin folder' },
	'plugins.addedUsed': {
		ko: '{name} 을(를) 더했습니다 — 스크립트를 확인하고 허용하면 돕니다',
		en: 'Added {name} — review the script and allow it to run'
	},
	'plugins.addedRegistered': {
		ko: '소스 {source} 를 등록했습니다(플러그인 {n}개) — 아래 소스 목록에서 쓸 것을 고르세요',
		en: 'Registered source {source} ({n} plugins) — pick the ones to use in the source list below'
	},
	'plugins.fromGuild': {
		ko: '출처: 이 길드 (.guild/plugins)',
		en: 'From: this guild (.guild/plugins)'
	},
	'plugins.fromSource': { ko: '출처: 소스 {source} —', en: 'From: source {source} —' },
	'plugins.stopUsing': { ko: '이 길드에서 빼기', en: 'Remove from this guild' },
	'plugins.stopped': {
		ko: '이 길드에서 뺐습니다 (파일은 그대로)',
		en: 'Removed from this guild (files untouched)'
	},
	'plugins.use': { ko: '이 길드에서 쓰기', en: 'Use in this guild' },
	'plugins.inUse': { ko: '쓰는 중', en: 'In use' },
	'plugins.sources': { ko: '소스 (이 기계)', en: 'Sources (this machine)' },
	'plugins.sourcesHint': {
		ko: '플러그인을 가져다 쓰는 길드 밖 폴더입니다. 복사하지 않고 그 자리에서 읽으므로, 원본을 고치면 다시 읽을 때 반영됩니다(바뀐 것은 다시 허용을 받습니다).',
		en: 'Folders outside the guild that plugins are taken from. They are read in place, not copied — edits to the originals apply on reload (changed plugins need consent again).'
	},
	'plugins.sourcesNone': {
		ko: '등록된 소스가 없습니다 — "+ 플러그인 추가" 로 폴더를 고르세요.',
		en: 'No sources yet — choose a folder with "+ Add plugin".'
	},
	'plugins.removeSource': { ko: '소스 해제', en: 'Remove source' },
	'plugins.removeSourceConfirm': {
		ko: '소스 "{source}" 를 해제합니다. 이 소스에서 쓰던 플러그인은 이 기계의 모든 길드에서 빠집니다. 폴더와 파일은 지우지 않습니다.',
		en: 'Remove source "{source}". Plugins used from it leave every guild on this machine. The folder and its files are not deleted.'
	},
	// DEV-394: 다시 읽기
	'plugins.reload': { ko: '다시 읽기', en: 'Reload' },
	'plugins.reloadHint': {
		ko: '정의를 고쳤으면 다시 읽어야 반영됩니다 — 자동으로는 읽지 않습니다.',
		en: 'After editing a definition, reload to apply it — changes are not picked up automatically.'
	},
	'plugins.reloaded': { ko: '플러그인을 다시 읽었습니다', en: 'Plugins reloaded' },

	'settings.editorHeading': { ko: '편집기', en: 'Editor' },
	'settings.tabBehavior': { ko: 'Tab 동작', en: 'Tab behavior' },
	'settings.tabChar': { ko: '탭 문자', en: 'Tab character' },
	'settings.tabSpace': { ko: '공백', en: 'Space' },
	'settings.indentSize': { ko: '들여쓰기 칸수', en: 'Indent size' },
	// DEV-336: 목록 이어쓰기 / Enter 자동 들여쓰기 / 재들여쓰기 통합 토글.
	'settings.autoFormat': { ko: '자동 서식', en: 'Auto-formatting' },
	'settings.autoFormatHint': {
		ko: '끄면 목록·인용 이어쓰기, Enter 시 자동 들여쓰기, 타이핑 중 재들여쓰기가 모두 꺼집니다.',
		en: 'When off, list/quote continuation, auto-indent on Enter, and re-indent while typing are all disabled.'
	},
	'settings.infoHeading': { ko: '정보', en: 'Info' },
	'settings.appName': { ko: '앱 이름', en: 'App name' },
	'settings.version': { ko: '버전', en: 'Version' },
	'settings.checking': { ko: '확인 중…', en: 'Checking…' },
	'settings.checkUpdate': { ko: '업데이트 확인', en: 'Check for updates' },
	// DEV-305: 업데이트 자동 확인 on/off.
	'settings.autoUpdateCheck': { ko: '업데이트 자동 확인', en: 'Automatic update check' },
	'settings.autoUpdateCheckHint': {
		ko: '끄면 시작할 때와 주기적으로 확인하지 않습니다. 위 「업데이트 확인」은 계속 쓸 수 있습니다.',
		en: 'When off, no check on startup or periodically. The button above still works.'
	},
	'settings.on': { ko: '켜기', en: 'On' },
	'settings.off': { ko: '끄기', en: 'Off' },
	'settings.remoteServer': { ko: '원격 서버', en: 'Remote server' },
	'settings.guildPath': { ko: '길드 경로', en: 'Guild path' },
	'settings.storage': { ko: '저장소', en: 'Storage' },
	'settings.devBrowser': { ko: '개발 (브라우저)', en: 'Dev (browser)' },
	'settings.unknown': { ko: '알 수 없음', en: 'Unknown' },
	'settings.displayHeading': { ko: '표시', en: 'Display' },
	'settings.uiScalePercentAria': { ko: 'UI 크기 (퍼센트)', en: 'UI scale (percent)' },
	// DEV-272: 글꼴 설정.
	// REQ-018: 페이지 내 검색.
	'find.placeholder': { ko: '이 페이지에서 찾기', en: 'Find in page' },
	'find.none': { ko: '없음', en: 'None' },
	'find.jumpComment': { ko: '댓글 #{n}로 가기', en: 'Go to comment #{n}' },
	'find.jumpHint': { ko: 'Enter — 접혀 있으면 펼칩니다', en: 'Enter — unfolds it if collapsed' },
	'find.prev': { ko: '이전 (Shift+Enter)', en: 'Previous (Shift+Enter)' },
	'find.next': { ko: '다음 (Enter)', en: 'Next (Enter)' },
	'find.close': { ko: '닫기 (Esc)', en: 'Close (Esc)' },
	'settings.uiFont': { ko: 'UI 글꼴', en: 'UI font' },
	'settings.codeFont': { ko: '코드 글꼴', en: 'Code font' },
	'settings.fontSystemDefault': { ko: '시스템 기본', en: 'System default' },
	'settings.fontCustom': { ko: '직접 입력', en: 'Custom…' },
	'settings.fontCustomPlaceholder': {
		ko: '글꼴 이름 (예: Pretendard)',
		en: 'Font name (e.g. Inter)'
	},
	'settings.fontPreview': { ko: '미리보기', en: 'Preview' },
	'settings.fontHint': {
		ko: '설치되지 않은 글꼴을 골라도 안전합니다 — 기존 글꼴로 대체됩니다. 미리보기로 실제 적용 여부를 확인하세요.',
		en: 'Picking a font you do not have is safe — it falls back to the current one. Check the preview to see whether it applied.'
	},
	'settings.resetTo100': { ko: '100% 로 초기화', en: 'Reset to 100%' },
	'settings.reset': { ko: '초기화', en: 'Reset' },
	'settings.contentWidthPxAria': { ko: '컨텐츠 폭 (픽셀)', en: 'Content width (pixels)' },
	'settings.resetToDefaultPx': { ko: '으로 초기화', en: ' as default' },
	'settings.themeDark': { ko: '다크', en: 'Dark' },
	'settings.themeLight': { ko: '라이트', en: 'Light' },
	'settings.themeSystem': { ko: '시스템', en: 'System' },
	'settings.customBasedOn': { ko: '커스텀 (', en: 'Custom (' },
	'settings.basedSuffix': { ko: ' 기반)', en: ' based)' },
	'settings.scaleHintTokens': {
		ko: 'CSS 토큰 기반 — 시스템 모드는 OS 설정 따라 자동 전환.',
		en: 'CSS-token based — system mode follows OS setting automatically.'
	},
	'settings.customTheme': { ko: '커스텀 테마', en: 'Custom theme' },
	'settings.newPreset': { ko: '+ 새 프리셋', en: '+ New preset' },
	'settings.exportJson': { ko: '내보내기 (JSON 복사)', en: 'Export (copy JSON)' },
	'settings.import': { ko: '가져오기', en: 'Import' },
	'settings.presetNamePlaceholder': { ko: '프리셋 이름', en: 'Preset name' },
	'settings.basedOnTheme': { ko: '기반 테마', en: 'Base theme' },
	'settings.darkBased': { ko: '다크 기반', en: 'Dark-based' },
	'settings.lightBased': { ko: '라이트 기반', en: 'Light-based' },
	'settings.createBtn': { ko: '생성', en: 'Create' },
	'settings.importJsonPlaceholder': {
		ko: '내보내기로 복사한 프리셋 JSON 을 붙여넣으세요',
		en: 'Paste the preset JSON copied from Export'
	},
	'settings.resetToDefaultToken': { ko: '기본값으로 되돌리기', en: 'Reset to default' },
	'settings.showAdvancedTokens': {
		ko: '고급 토큰 표시 (보드 강조색 등)',
		en: 'Show advanced tokens (board accent colors, etc.)'
	},
	'settings.tokenHint': {
		ko: '색을 바꾸면 즉시 적용되고 프리셋에 저장됩니다. 색점 왼쪽 표시는 기본값에서 변경된 토큰. 퀘스트 보드 색은 보드 재진입 시 반영됩니다.',
		en: 'Color changes apply immediately and are saved to the preset. The dot marks tokens changed from default. Quest Board colors apply on re-entering the board.'
	},
	'settings.presetHint': {
		ko: '프리셋을 만들거나 선택하면 토큰별 색 편집기가 나타납니다. 프리셋은 이 PC 에만 저장되며(개인 취향), 공유는 내보내기/가져오기(JSON)로.',
		en: 'Creating or selecting a preset shows the per-token color editor. Presets are stored on this PC only (personal preference); share via export/import (JSON).'
	},
	'settings.languageHint': {
		ko: '앱 전역에 적용됩니다. 표기가 어색한 화면을 발견하면 알려주세요.',
		en: 'Applies app-wide. Let us know if you find a screen where the wording looks off.'
	},
	'settings.deletePresetTitle': { ko: '프리셋 삭제', en: 'Delete preset' },
	'settings.deletePresetMsgSuffix': {
		ko: ' 프리셋을 삭제할까요? 되돌릴 수 없습니다.',
		en: '"? This cannot be undone.'
	},
	'settings.deletePresetMsgPrefix': { ko: "'", en: 'Delete preset "' },
	'settings.presetNameRequired': {
		ko: '프리셋 이름을 입력하세요.',
		en: 'Please enter a preset name.'
	},
	'settings.presetNameExists': {
		ko: '같은 이름의 프리셋이 이미 있습니다.',
		en: 'A preset with the same name already exists.'
	},

	// DEV-205 모듈5: Admin 페이지.
	'admin.title': { ko: '관리자 (Admin)', en: 'Admin' },
	// DEV-393: 관리 페이지 탭 — 설정 페이지와 같은 세로 탭.
	'admin.tabStructure': { ko: '퀘스트 구성', en: 'Quest setup' },
	'admin.tabPlugins': { ko: '플러그인', en: 'Plugins' },
	'admin.tabBackup': { ko: '백업', en: 'Backups' },
	'admin.tabDiagnostics': { ko: '진단', en: 'Diagnostics' },
	'admin.noAuthWarn': {
		ko: '인증 없음 — MVP 단계. 멀티유저로 확장 시 보호 필요.',
		en: 'No authentication — MVP stage. Protection needed for multi-user use.'
	},
	'admin.backupsHeading': { ko: '백업 (Snapshots)', en: 'Backups (Snapshots)' },
	'admin.newBackup': { ko: '+ 새 백업', en: '+ New backup' },
	'admin.refresh': { ko: '새로고침', en: 'Refresh' },
	'admin.noBackups': {
		ko: '백업 없음. "+ 새 백업" 을 눌러 첫 백업을 생성하세요.',
		en: 'No backups. Press "+ New backup" to create the first one.'
	},
	'admin.colTime': { ko: '시간', en: 'Time' },
	'admin.colSize': { ko: '크기', en: 'Size' },
	'admin.restore': { ko: '복원', en: 'Restore' },
	'admin.deleteThisBackup': { ko: '이 백업 삭제', en: 'Delete this backup' },
	'admin.autoBackupHint': {
		ko: '자동 백업: 매 mutation 후 정책 검사 (ops 50 회 OR 24 시간 도달 시).',
		en: 'Auto-backup: policy check after every mutation (at 50 ops OR 24 hours).'
	},
	// BUG-188: 첨부는 백업 대상이 아니다 — 사용자가 백업만 믿고 있으면 안 되므로
	// 백업 화면에서 직접 밝힌다.
	'admin.backupScopeHint': {
		ko: '백업에 포함: 퀘스트·캠페인·규칙·도서관·이력 등 길드 문서. 포함되지 않음: 첨부파일(.guild/attachments) — 크기 제한이 없어 백업이 커지고 실패할 수 있어 제외합니다. 첨부는 git 또는 별도 보관을 권장합니다.',
		en: 'Included: guild documents — quests, campaigns, rules, library, history. Not included: attachments (.guild/attachments) — they have no size limit and would bloat or break backups. Keep them in git or back them up separately.'
	},
	'admin.driftHeading': { ko: 'Drift 검사', en: 'Drift check' },
	'admin.check': { ko: '검사', en: 'Check' },
	'admin.problemFilesPre': { ko: '비정상 파일 ', en: 'Problem files: ' },
	'admin.problemFilesPost': { ko: '개 — 캐시에서 제외됨', en: ' — excluded from cache' },
	'admin.driftEmpty': {
		ko: '파일 vs index.db 일치성 검사. 외부 편집 / git pull 후 활용.',
		en: 'Checks file vs index.db consistency. Use after external edits / git pull.'
	},
	'admin.driftOk': { ko: 'drift 없음', en: 'No drift' },
	'admin.missingInIndex': {
		ko: '파일은 있는데 index 에 없음 (',
		en: 'File exists but missing from index ('
	},
	'admin.staleInIndex': { ko: 'index 에 있는데 파일이 없음 (', en: 'In index but file missing (' },
	'admin.freshFiles': { ko: '파일이 index 보다 새것 (', en: 'File is newer than index (' },
	'admin.reindexHint': {
		ko: 'Reindex 버튼으로 캐시를 파일 기준으로 재구축할 수 있습니다.',
		en: 'Use the Reindex button to rebuild the cache from files.'
	},
	'admin.maintHeading': { ko: '정비 / 진단', en: 'Maintenance / Diagnostics' },
	'admin.vacuum': { ko: '정리 (VACUUM)', en: 'Clean (VACUUM)' },
	'admin.recentOps': { ko: '최근 작업 (저널)', en: 'Recent ops (journal)' },
	'admin.journalEmpty': {
		ko: '저널 비어 있음 (snapshot 직후 또는 mutation 없음)',
		en: 'Journal empty (right after a snapshot or no mutations)'
	},
	'admin.restoreTitle': { ko: '백업 복원', en: 'Restore backup' },
	'admin.deleteTitle': { ko: '백업 삭제', en: 'Delete backup' },
	'admin.latest': { ko: '최신', en: 'latest' },
	'admin.listLoadFailedPre': { ko: '목록 조회 실패: ', en: 'Failed to load list: ' },
	'admin.backupCreatedPre': { ko: '백업 생성: ', en: 'Backup created: ' },
	'admin.backupCreateFailedPre': { ko: '백업 생성 실패: ', en: 'Failed to create backup: ' },
	'admin.restoreDonePre': { ko: '복원 완료: ', en: 'Restore complete: ' },
	'admin.restoreDonePost': {
		ko: ' — 파일 복구 + 재색인 완료. 새로고침합니다.',
		en: ' — files restored + reindexed. Reloading.'
	},
	'admin.restoreFailedPre': { ko: '복원 실패: ', en: 'Restore failed: ' },
	// DEV-436: 길드 밖 백업 파일로 복원.
	'admin.restoreFromFile': { ko: '파일에서 복원…', en: 'Restore from file…' },
	'admin.restoreFromFilePick': {
		ko: '복원할 백업 파일 고르기',
		en: 'Choose a backup file to restore'
	},
	'admin.restoreFromFileFilter': { ko: 'openguild 백업', en: 'openguild backup' },
	'admin.restoreFromFileTitle': { ko: '파일에서 복원', en: 'Restore from file' },
	'admin.restoreFromFileConfirm': {
		ko: '{file}\n{time} 에 만든 백업(파일 {count}개)으로 되돌립니다.',
		en: '{file}\nRestore the backup made at {time} ({count} files).'
	},
	'admin.restoreFromFileOtherGuild': {
		ko: '이 백업은 다른 길드의 것으로 보입니다(백업 안: {guilds}). 지금 길드의 내용이 그 길드의 것으로 바뀝니다.',
		en: "This looks like another guild's backup (inside: {guilds}). This guild's content will be replaced with it."
	},
	'admin.restoreFromFileAnyway': { ko: '그래도 복원', en: 'Restore anyway' },
	'admin.backupDeletedPre': { ko: '백업 삭제: ', en: 'Backup deleted: ' },
	'admin.backupDeleteFailedPre': { ko: '백업 삭제 실패: ', en: 'Failed to delete backup: ' },
	'admin.driftOkMsg': {
		ko: 'drift 없음 — 파일과 캐시 일치',
		en: 'No drift — files and cache match'
	},
	'admin.driftFoundPost': {
		ko: ' 항목 drift 발견 — 아래 보고서 확인',
		en: ' item(s) of drift found — see report below'
	},
	'admin.driftCheckFailedPre': { ko: 'drift 검사 실패: ', en: 'Drift check failed: ' },
	'admin.reindexConfirm': {
		ko: '파일들로부터 index.db 를 재구축합니다. 계속할까요?',
		en: 'Rebuild index.db from files. Continue?'
	},
	'admin.reindexSkippedPre': { ko: 'reindex — 비정상 파일 ', en: 'reindex — skipped ' },
	'admin.reindexSkippedPost': {
		ko: '개 건너뜀. 새로고침 후 상세 표시.',
		en: ' problem file(s). Details after reload.'
	},
	'admin.reindexDone': {
		ko: 'reindex 완료 — 데이터 새로고침',
		en: 'Reindex complete — reloading data'
	},
	'admin.reindexFailedPre': { ko: 'reindex 실패: ', en: 'Reindex failed: ' },
	'admin.vacuumDonePre': { ko: 'VACUUM 완료 — ', en: 'VACUUM complete — ' },
	'admin.vacuumDoneMid': { ko: ' bytes 회수 (', en: ' bytes reclaimed (' },
	'admin.vacuumDonePost': { ko: '%)', en: '%)' },
	'admin.vacuumNoSpace': {
		ko: 'VACUUM 완료 — 회수 공간 없음 (이미 dense)',
		en: 'VACUUM complete — nothing to reclaim (already dense)'
	},
	'admin.vacuumFailedPre': { ko: 'VACUUM 실패: ', en: 'VACUUM failed: ' },
	'admin.journalEmptyMsg': {
		ko: 'journal.db 비어 있음 (snapshot 직후 또는 mutation 없음)',
		en: 'journal.db empty (right after a snapshot or no mutations)'
	},
	'admin.journalLoadFailedPre': { ko: 'journal 조회 실패: ', en: 'Failed to load journal: ' },
	'admin.problemFilesHint': {
		ko: '아래 파일은 파싱 실패 / 정의되지 않은 status 로 reindex·동기화에서 건너뛰어집니다. 파일을 고치거나 status 를 정의한 뒤 Reindex 하세요.',
		en: 'The files below are skipped during reindex/sync due to parse failure / undefined status. Fix the file or define the status, then Reindex.'
	},
	'admin.maintEmptyHint': {
		ko: 'VACUUM: index.db 의 dead row 공간 회수. 저널: journal.db 의 최근 변경 op (AOF).',
		en: 'VACUUM: reclaims dead-row space in index.db. Journal: recent change ops in journal.db (AOF).'
	},
	'admin.journalTotalPre': { ko: 'journal.db: ', en: 'journal.db: ' },
	'admin.journalTotalMid': { ko: ' op 중 최근 ', en: ' ops — recent ' },
	'admin.journalTotalPost': { ko: ' 개 (오래된 → 최신)', en: ' (oldest → newest)' },
	'admin.restoreConfirmPre': { ko: '정말 "', en: 'Restore backup "' },
	'admin.restoreConfirmMid': { ko: '" 백업으로 복원하시겠습니까?\n\n', en: '"?\n\n' },
	'admin.restoreConfirmPost': {
		ko: '현재 상태가 덮어써집니다 (직전 .pre-restore.db 로 자동 백업됨).',
		en: 'The current state will be overwritten (auto-backed up to .pre-restore.db first).'
	},
	'admin.deleteConfirmPre': { ko: '"', en: 'Delete backup "' },
	'admin.deleteConfirmPost': {
		ko: '" 백업을 삭제할까요?\n\n이 백업 파일이 영구 삭제됩니다 (되돌릴 수 없음).',
		en: '"?\n\nThis backup file will be permanently deleted (cannot be undone).'
	},

	// DEV-205 모듈5: Admin — 타입 관리.
	'adminTypes.newType': { ko: '+ 새 type', en: '+ New type' },
	'adminTypes.empty': { ko: 'type 없음.', en: 'No types.' },
	'adminTypes.colColor': { ko: '색', en: 'Color' },
	'adminTypes.colDesc': { ko: '설명', en: 'Description' },
	'adminTypes.colInUse': { ko: '사용 중', en: 'In use' },
	'adminTypes.prefixTitle': { ko: '대문자/숫자 1~6자', en: 'Uppercase/digits, 1–6 chars' },
	'adminTypes.descPlaceholder': { ko: '(없음)', en: '(none)' },
	'adminTypes.edit': { ko: '수정', en: 'Edit' },
	'adminTypes.renameCascadeHint': {
		ko: 'prefix 자체 rename 은 quest slug cascade 라 지원 안 함.',
		en: 'Renaming prefix itself requires a quest-slug cascade — not supported here.'
	},
	'adminTypes.newTypeTitle': { ko: '새 quest type', en: 'New quest type' },
	'adminTypes.prefixPlaceholder': {
		ko: 'DEV / BUG / REQ 같은 1~6자',
		en: '1–6 chars like DEV / BUG / REQ'
	},
	'adminTypes.descShortPlaceholder': { ko: '(선택) 짧은 설명', en: '(optional) short description' },
	'adminTypes.deleteTypeTitle': { ko: 'Type 삭제', en: 'Delete type' },
	'adminTypes.deleteMsg1': { ko: ' type 을 삭제할까요? ', en: ' type? ' },
	'adminTypes.deleteMsg2': { ko: '디스크의 ', en: 'The file ' },
	'adminTypes.deleteMsg3': { ko: ' 파일도 함께 제거됩니다.', en: ' on disk will also be removed.' },
	'adminTypes.renamePrefixTitle': {
		ko: 'Type prefix 변경 (cascade)',
		en: 'Change type prefix (cascade)'
	},
	'adminTypes.renameConfirmMid': { ko: ' 로 이름 변경.\n\n', en: '.\n\n' },
	'adminTypes.renameConfirmCount1': {
		ko: '이 type 의 모든 quest (',
		en: 'All quests of this type ('
	},
	'adminTypes.renameConfirmCount2': {
		ko: '개) 의 slug 가 cascade 됩니다 (파일명 / frontmatter / DB history).\n\n',
		en: ') will have their slug cascaded (filename / frontmatter / DB history).\n\n'
	},
	'adminTypes.renameConfirmMention1': { ko: "다른 quest 본문 안의 '", en: "Mentions of '" },
	'adminTypes.renameConfirmMention2': {
		ko: "-NNN' mention 은 자동 갱신되지 않습니다 — 직접 검색/수정 필요.\n\n계속할까요?",
		en: "-NNN' in other quest bodies are not updated automatically — search and edit manually.\n\nContinue?"
	},
	'adminTypes.prefixRequired': { ko: 'prefix 를 입력하세요.', en: 'Please enter a prefix.' },
	'adminTypes.updatedCascadePre': { ko: "'", en: "'" },
	'adminTypes.updatedCascadeMid': { ko: "' 갱신 완료 (cascade)", en: "' updated (cascade)" },
	'adminTypes.updatedSimplePost': { ko: "' 갱신됨", en: "' updated" },
	'adminTypes.listLoadFailedPre': { ko: 'type 목록 조회 실패: ', en: 'Failed to load type list: ' },
	'adminTypes.updateFailedPre': { ko: '갱신 실패: ', en: 'Update failed: ' },
	'adminTypes.addedPre': { ko: "'", en: "'" },
	'adminTypes.addedPost': { ko: "' 추가됨", en: "' added" },
	'adminTypes.addFailedPre': { ko: '추가 실패: ', en: 'Failed to add: ' },
	'adminTypes.deletedPre': { ko: "'", en: "'" },
	'adminTypes.deletedPost': { ko: "' 삭제됨", en: "' deleted" },
	'adminTypes.deleteFailedPre': { ko: '삭제 실패: ', en: 'Failed to delete: ' },
	'adminTypes.inUsePre': { ko: '사용 중 quest ', en: 'In use by ' },
	'adminTypes.inUsePost': { ko: '개 — 먼저 이동', en: ' quest(s) — move them first' },

	// DEV-205 모듈5: Admin — 상태 관리.
	'adminStatuses.newStatus': { ko: '+ 새 status', en: '+ New status' },
	'adminStatuses.empty': { ko: 'status 없음.', en: 'No statuses.' },
	'adminStatuses.doneColTitle': {
		ko: "캠페인 진행도 계산 시 '완료' 로 카운트되는 status",
		en: "Status counted as 'Done' for campaign progress"
	},
	'adminStatuses.doneCol': { ko: '완료', en: 'Done' },
	'adminStatuses.slugTitle': {
		ko: "소문자/숫자/'_' 만, 최대 32자",
		en: "Lowercase/digits/'_' only, max 32 chars"
	},
	'adminStatuses.nameEnTitle': {
		ko: "영문자로 시작 + 영문 / 숫자 / 공백 / '-' / '_' 만, 최대 32자",
		en: "Starts with a letter; letters/digits/space/'-'/'_' only, max 32 chars"
	},
	'adminStatuses.countsAsDoneTitle': {
		ko: "캠페인 진행도 계산 시 '완료' 로 카운트",
		en: "Counted as 'Done' for campaign progress"
	},
	'adminStatuses.countsAsDoneMark': {
		ko: '이 status 는 완료로 카운트',
		en: 'This status counts as done'
	},
	'adminStatuses.slugFrozenHint': {
		ko: 'slug 는 frozen — history / 파일 frontmatter 가 참조하므로 rename 안 됨.',
		en: 'slug is frozen — history / file frontmatter reference it, so renaming is not allowed.'
	},
	'adminStatuses.newStatusTitle': { ko: '새 quest status', en: 'New quest status' },
	'adminStatuses.nameEnPlaceholder': {
		ko: 'Blocked / In Review 등',
		en: 'e.g. Blocked / In Review'
	},
	'adminStatuses.nameKoPlaceholder': {
		ko: '(선택) 막힘 / 리뷰 중 등',
		en: '(optional) localized name'
	},
	'adminStatuses.newStatusNote': {
		ko: '새 status 는 목록 맨 뒤에 추가됩니다.',
		en: 'New statuses are added at the end of the list.'
	},
	'adminStatuses.deleteStatusTitle': { ko: 'Status 삭제', en: 'Delete status' },
	'adminStatuses.deleteMsg1': { ko: ' 을 삭제할까요?', en: '?' },
	'adminStatuses.deleteMsg2': { ko: '디스크의 ', en: 'Files under ' },
	'adminStatuses.deleteMsg3': {
		ko: ' 내 파일도 함께 제거됩니다.',
		en: ' on disk will also be removed.'
	},
	'adminStatuses.renameSlugTitle': {
		ko: 'Status slug 변경 (cascade)',
		en: 'Change status slug (cascade)'
	},
	'adminStatuses.renameSlugConfirm1': { ko: ' 로 slug 변경.\n\n', en: '.\n\n' },
	'adminStatuses.renameSlugConfirm2': {
		ko: '개 quest 의 frontmatter status + history 의 old/new value + statuses 파일명 모두 cascade.\n\n계속할까요?',
		en: " quests' frontmatter status + history old/new value + statuses filename all cascade.\n\nContinue?"
	},
	'adminStatuses.listLoadFailedPre': {
		ko: 'status 목록 조회 실패: ',
		en: 'Failed to load status list: '
	},
	'adminStatuses.updateFailedPre': { ko: '갱신 실패: ', en: 'Update failed: ' },
	'adminStatuses.nameEnRequired': { ko: 'name_en 은 필수.', en: 'name_en is required.' },
	'adminStatuses.addFailedPre': { ko: '추가 실패: ', en: 'Failed to add: ' },
	'adminStatuses.deleteFailedPre': { ko: '삭제 실패: ', en: 'Failed to delete: ' },

	// DEV-205 모듈5: Admin — 태그 정의 관리.
	// DEV-392: 태그 페이지 — 사용 현황 + 색·설명 편집(예전엔 관리 페이지에 따로 있었다).
	// 화면에는 "정의" 라는 말을 쓰지 않는다 — 코드 용어(tag def)라 무엇을 하는 버튼인지 안 읽힌다(admin 지적).
	// DEV-455: 페이지 이름에서 '목록' 을 뺀다(퀘스트 목록 페이지가 퀘스트로 합쳐졌다).
	'tags.title': { ko: '태그', en: 'Tags' },
	'tags.count': { ko: '{n}개 태그', en: '{n} tags' },
	'tags.filterPlaceholder': { ko: '태그 검색…', en: 'Search tags…' },
	'tags.newDef': { ko: '+ 새 태그', en: '+ New tag' },
	'tags.intro': {
		ko: '퀘스트·도서관·규칙이 함께 쓰는 태그입니다. 색과 설명은 선택이고, 달지 않아도 태그는 그대로 쓸 수 있습니다.',
		en: 'Tags shared by quests, library and rules. Color and description are optional — tags work without them.'
	},
	'tags.loading': { ko: '불러오는 중…', en: 'Loading…' },
	'tags.empty': { ko: '태그 없음', en: 'No tags' },
	'tags.noUsage': { ko: '아직 붙은 곳 없음', en: 'Not used yet' },
	'tags.kindQuest': { ko: '퀘스트', en: 'Quest' },
	'tags.kindRule': { ko: '규칙', en: 'Rule' },
	'tags.kindBook': { ko: '도서관', en: 'Library' },
	'tags.edit': { ko: '편집', en: 'Edit' },
	'tags.define': { ko: '색 지정', en: 'Set color' },
	'tags.delete': { ko: '색·설명 지우기', en: 'Clear color & description' },
	'tags.slug': { ko: '태그 이름', en: 'Tag name' },
	'tags.slugPlaceholder': { ko: '예: 백엔드, urgent', en: 'e.g. backend, urgent' },
	'tags.slugPattern': {
		ko: '태그 이름에는 공백과 / \\ : * ? " < > | 를 쓸 수 없고, 점으로 시작하거나 끝날 수 없습니다 (64자까지).',
		en: 'Tag names cannot contain spaces or / \\ : * ? " < > |, or start or end with a dot (max 64 chars).'
	},
	'tags.color': { ko: '색', en: 'Color' },
	'tags.description': { ko: '설명', en: 'Description' },
	'tags.descPlaceholder': { ko: '(선택) 이 태그의 용도', en: '(optional) what this tag is for' },
	'tags.saved': { ko: '저장했습니다', en: 'Saved' },
	'tags.saveFailed': { ko: '저장 실패', en: 'Failed to save' },
	'tags.deleted': { ko: '색·설명을 지웠습니다', en: 'Color and description cleared' },
	'tags.deleteFailed': { ko: '지우기 실패', en: 'Failed to clear' },
	'tags.deleteTitle': { ko: '색·설명 지우기', en: 'Clear color & description' },
	'tags.deleteMsg': {
		ko: "'{tag}' 의 색과 설명을 지울까요? 문서에 붙은 태그는 그대로 남습니다. 아무 데도 안 붙은 태그라면 목록에서도 사라집니다.",
		en: "Clear the color and description of '{tag}'? The tag stays on documents. If it isn't used anywhere, it also disappears from this list."
	},

	// DEV-205 모듈5: Rules 페이지.
	'rules.tagSaveFailed': { ko: '태그 저장 실패', en: 'Failed to save tags' },
	'rules.slugRequired': { ko: 'slug 를 입력하세요.', en: 'Please enter a slug.' },
	'rules.createFailed': { ko: '생성 실패', en: 'Failed to create' },
	'rules.deleteFailed': { ko: '삭제 실패', en: 'Failed to delete' },
	'rules.renameFailed': { ko: '이름 변경 실패', en: 'Failed to rename' },
	'rules.listHeading': { ko: '규칙 목록', en: 'Rules' },
	'rules.newRule': { ko: '신규 규칙', en: 'New rule' },
	'rules.newBtn': { ko: '+ 신규', en: '+ New' },
	'rules.tagFilter': { ko: '태그 필터', en: 'Tag filter' },
	'rules.clearTagFilters': { ko: '태그 필터 모두 해제', en: 'Clear all tag filters' },
	'rules.emptyList': {
		ko: '규칙 없음. "+ 신규" 로 만들기.',
		en: 'No rules. Use "+ New" to create one.'
	},
	'rules.emptyFiltered': {
		ko: '태그 필터에 맞는 규칙 없음.',
		en: 'No rules match the tag filter.'
	},
	// REQ-013: 규칙 검색.
	'rules.searchPlaceholder': { ko: 'slug/본문 검색', en: 'Search slug/body' },
	'rules.emptySearch': {
		ko: '검색에 맞는 규칙 없음.',
		en: 'No rules match the search.'
	},
	'rules.matchedInBody': { ko: '본문', en: 'body' },
	'rules.matchedInTag': { ko: '태그', en: 'tag' },
	'rules.slugPlaceholder': { ko: 'slug (예: release-process)', en: 'slug (e.g. release-process)' },
	'rules.create': { ko: '생성', en: 'Create' },
	'rules.writeBtn': { ko: '+ 작성', en: '+ Write' },
	'rules.rename': { ko: '이름 변경', en: 'Rename' },
	'rules.newSlugPlaceholder': { ko: '새 slug', en: 'New slug' },
	'rules.bodyLabel': {
		ko: '본문 (Markdown) — 첨부는 드래그&드랍 / Ctrl+V',
		en: 'Body (Markdown) — attach via drag & drop / Ctrl+V'
	},
	'rules.attachUploadFailed': { ko: '첨부 업로드 실패', en: 'Attachment upload failed' },
	'rules.writeNow': { ko: '지금 작성', en: 'Write now' },
	'rules.deleteTitle': { ko: '규칙 삭제', en: 'Delete rule' },
	'rules.deleteMsgPre': { ko: "'", en: "Delete rule '" },
	'rules.deleteMsgPost': { ko: "' 규칙을 삭제할까요?", en: "'?" },
	'rules.discardEditTitle': { ko: '편집중 이동', en: 'Leave while editing' },
	'rules.discardEditMsg': {
		ko: '편집 중인 변경 사항이 있습니다. 버리고 이동할까요?',
		en: 'You have unsaved edits. Discard and leave?'
	},
	'rules.discardAndLeave': { ko: '버리고 이동', en: 'Discard and leave' },
	'rules.emptyCreateFirst': {
		ko: '"+ 신규" 로 첫 규칙을 만드세요.',
		en: 'Use "+ New" to create your first rule.'
	},
	// BUG-203: 규칙 페이지도 같은 이유(모바일은 목록이 위).
	'rules.emptySelect': { ko: '목록에서 규칙을 선택하세요.', en: 'Select a rule from the list.' },
	'rules.noBodyYet': { ko: '아직 작성된 본문이 없습니다.', en: 'No body written yet.' },
	'settings.jsonError': { ko: 'JSON 형식 오류', en: 'Invalid JSON format' },
	'settings.copiedJson': {
		ko: '프리셋 JSON 을 클립보드에 복사했습니다.',
		en: 'Preset JSON copied to clipboard.'
	},
	'settings.copyFailed': { ko: '클립보드 복사 실패', en: 'Failed to copy to clipboard' },
	'settings.importedPresetsPre': { ko: '프리셋 ', en: 'Imported ' },
	'settings.importedPresetsPost': { ko: '개를 가져왔습니다.', en: ' presets.' },
	'settings.deletePresetBtnSuffix': { ko: "' 삭제", en: '" — Delete' },
	'settings.deletePresetBtnPrefix': { ko: "'", en: 'Delete "' },
	'settings.tabHint': {
		ko: 'Tab 키를 눌렀을 때 탭 문자(\\t)를 넣을지, 공백을 넣을지. 퀘스트 / 캠페인 본문 편집기에 적용.',
		en: 'Whether pressing Tab inserts a tab character (\\t) or spaces. Applies to quest / campaign body editors.'
	},
	'settings.indentUnit': { ko: '칸', en: '' },
	'settings.indentHint': {
		ko: '공백 모드에서 Tab 한 번에 넣을 공백 개수 (탭 문자 모드에선 표시 폭). 2 / 4 중 선택.',
		en: 'Number of spaces inserted per Tab in space mode (display width in tab mode). Choose 2 or 4.'
	},
	'settings.uiScaleHintPre': {
		ko: '전체 UI 의 텍스트 / 여백이 비례 확대·축소됩니다 (',
		en: 'Text/spacing across the whole UI scales proportionally ('
	},
	'settings.uiScaleHintPost': { ko: '%~', en: '%–' },
	'settings.uiScaleHintTail': {
		ko: '%, 1% 단위). 슬라이더 / 숫자 입력 모두 즉시 적용.',
		en: '%, 1% steps). Both slider and number input apply immediately.'
	},
	'settings.contentWidthHintPre': {
		ko: '페이지의 좌우 안전 영역 — 와이드 모니터에서 더 넓게 사용. 범위 ',
		en: 'Safe left/right margin for pages — use wider on wide monitors. Range '
	},
	'settings.contentWidthHintMid': { ko: '~', en: '–' },
	'settings.contentWidthHintTail': { ko: 'px, 5px 단위.', en: 'px, 5px steps.' },
	// DEV-275: 슬라이더 최대값 = 폭 제한 해제(화면 전체).
	'settings.contentWidthFull': { ko: '전체', en: 'Full' },
	'settings.contentWidthFullHint': {
		ko: '맨 오른쪽은 "전체" — 창 폭을 그대로 사용합니다.',
		en: 'The far right is "Full" — uses the entire window width.'
	},
	'nav.currentGuild': { ko: '현재 길드', en: 'Current guild' },
	'nav.remote': { ko: '원격', en: 'Remote' },
	'nav.remoteConnected': { ko: '원격 서버에 연결됨', en: 'Connected to remote server' },
	'nav.reindex.hint': {
		ko: '캐시 정합 — 외부 편집 / git pull 후 한 번 클릭',
		en: 'Sync cache — click once after external edits / git pull'
	},
	'nav.reindex.done': { ko: 'Reindex 완료', en: 'Reindex done' },
	'nav.reindex.failed': { ko: 'Reindex 실패', en: 'Reindex failed' },
	'nav.reindex.error': { ko: 'reindex 실패', en: 'reindex failed' },

	// DEV-205 모듈1: 공통 확인 모달 기본 라벨.
	'common.confirm': { ko: '확인', en: 'Confirm' },
	'common.cancel': { ko: '취소', en: 'Cancel' },
	'common.no': { ko: '아니요', en: 'No' },
	'common.close': { ko: '닫기', en: 'Close' },
	// BUG-409: 쓰던 내용이 있는 창을 막 · Esc · X 로 닫을 때 — 편집 중 이동 경고와 같은 꼴.
	'modal.discardTitle': { ko: '작성 중 닫기', en: 'Close while writing' },
	'modal.discardMsg': {
		ko: '작성 중인 내용이 있습니다.\n버리고 닫을까요?',
		en: 'You have unsaved input.\nDiscard and close?'
	},
	'modal.discard': { ko: '버리고 닫기', en: 'Discard and close' },
	'common.pickDate': { ko: '날짜 선택', en: 'Pick date' },
	'common.today': { ko: '오늘', en: 'Today' },
	'common.copy': { ko: '복사', en: 'Copy' },
	'common.change': { ko: '변경', en: 'Change' },
	'common.clearBtn': { ko: '해제', en: 'Clear' },
	'common.clearFilter': { ko: '필터 모두 해제', en: 'Clear all filters' },
	'common.statusChangeFailed': { ko: '상태 변경 실패', en: 'Failed to change status' },
	'common.save': { ko: '저장', en: 'Save' },
	'common.saving': { ko: '저장…', en: 'Saving…' },
	'common.add': { ko: '추가', en: 'Add' },
	'common.created': { ko: '생성', en: 'Created' },
	'common.updated': { ko: '변경', en: 'Updated' },
	'common.doneMark': { ko: '완료', en: 'Done' },
	'common.countSuffix': { ko: '개', en: '' },
	// 우하단 floating 점프 버튼 (퀘스트/캠페인 상세 공통).
	'common.jumpTop': { ko: '맨 위로', en: 'Back to top' },
	// BUG-318: 휴대폰에서는 브라우저가 주는 크기 손잡이를 못 쓴다 — 직접 둔 손잡이.
	// DEV-460: Shift 를 누르고 끌면 2배.
	'common.resizeBox': {
		ko: '높이 조절 (끌거나 ↑↓ · Shift 로 끌면 2배)',
		en: 'Resize (drag or ↑↓ · Shift-drag for 2×)'
	},
	'common.jumpTopShort': { ko: '위', en: 'Top' },
	'common.jumpComments': { ko: '댓글로 이동', en: 'Jump to comments' },
	'common.jumpCommentsShort': { ko: '댓글', en: 'Comments' },
	'common.jumpMemo': { ko: '메모로 이동', en: 'Jump to memo' },
	'common.jumpMemoShort': { ko: '메모', en: 'Memo' },

	// DEV-205 모듈1: Welcome 페이지.
	'welcome.sub': { ko: '최근 작업한 길드', en: 'Recently opened guilds' },
	'welcome.opening': { ko: '여는 중…', en: 'Opening…' },
	'welcome.pickFolder': { ko: '폴더에서 열기', en: 'Open from folder' },
	'welcome.pickHint': {
		ko: '기존 길드 폴더를 선택하면 바로 열고, 길드가 아닌 폴더면 초기화 안내가 표시됩니다.',
		en: 'Pick an existing guild folder to open it, or a non-guild folder to see init guidance.'
	},
	'welcome.remotePlaceholder': {
		ko: '원격 서버 주소 — http://192.168.1.10:3000',
		en: 'Remote server address — http://192.168.1.10:3000'
	},
	'welcome.remoteAria': { ko: '원격 서버 URL', en: 'Remote server URL' },
	'welcome.checking': { ko: '확인 중…', en: 'Checking…' },
	'welcome.checkConn': { ko: '연결 확인', en: 'Check connection' },
	'welcome.connect': { ko: '연결', en: 'Connect' },
	'welcome.connOk': { ko: '연결 확인됨.', en: 'Connection verified.' },
	'welcome.connFail': { ko: '연결 실패', en: 'Connection failed' },
	'welcome.remoteHint1': {
		ko: 'openguild-server 의 주소. 연결하면 아래 "최근 길드" 목록에 등록되어 다음부터는 클릭만으로 다시 열 수 있습니다. ',
		en: 'The openguild-server address. Once connected it is added to the "recent guilds" list below so you can reopen it with a single click. '
	},
	'welcome.remoteHintStrong': {
		ko: '인증이 없으니 신뢰된 네트워크에서만',
		en: 'No authentication — use only on trusted networks'
	},
	'welcome.remoteHint2': { ko: ' 사용하세요.', en: '.' },
	'welcome.uninitTitle': {
		ko: '이 위치를 길드로 초기화할까요?',
		en: 'Initialize this location as a guild?'
	},
	'welcome.uninitDesc1': {
		ko: '지정한 디렉토리에 openguild 마커 파일(',
		en: 'The selected directory has no openguild marker file ('
	},
	'welcome.uninitDesc2': {
		ko: ')이 없습니다. 초기화하면 마커 + ',
		en: '). Initializing creates the marker + '
	},
	'welcome.uninitDesc3': {
		ko: ' 데이터 폴더가 생성되어 바로 작업할 수 있습니다.',
		en: ' data folder so you can start working right away.'
	},
	'welcome.guildName': { ko: '길드 이름', en: 'Guild name' },
	'welcome.initializing': { ko: '초기화 중…', en: 'Initializing…' },
	'welcome.initAndOpen': { ko: '초기화하고 열기', en: 'Initialize and open' },
	'welcome.loading': { ko: '불러오는 중...', en: 'Loading...' },
	'welcome.browserInfo1': {
		ko: 'Recent guild 목록은 desktop 앱 (Tauri) 에서만 동작합니다.',
		en: 'The recent-guild list works only in the desktop app (Tauri).'
	},
	'welcome.browserInfo2': {
		ko: '브라우저 모드에선 현재 server 가 호스팅한 길드만 표시됩니다.',
		en: 'In browser mode, only the guild hosted by the current server is shown.'
	},
	'welcome.empty1': { ko: '아직 열어본 길드가 없습니다.', en: 'No guilds opened yet.' },
	'welcome.empty2': { ko: ' 으로 새 길드를 만들거나, ', en: ' to create a new guild, ' },
	'welcome.empty3': {
		ko: ' 로 기존 길드를 열거나, 위에서 원격 서버에 연결해 보세요.',
		en: ' to open an existing one, or connect to a remote server above.'
	},
	'welcome.pathMissing': {
		ko: '경로를 찾을 수 없습니다 — 이동 / 삭제됐을 수 있음',
		en: 'Path not found — may have been moved / deleted'
	},
	'welcome.openInWindow': {
		ko: '현재 창에서 이 길드를 엽니다',
		en: 'Opens this guild in the current window'
	},
	'welcome.pathNotFound': { ko: '경로를 찾을 수 없습니다', en: 'Path not found' },
	'welcome.guildOpening': { ko: '길드 여는 중…', en: 'Opening guild…' },
	'welcome.checkingConn': { ko: '연결 확인 중…', en: 'Checking connection…' },
	'welcome.connectRemote': {
		ko: '이 원격 서버에 연결합니다',
		en: 'Connects to this remote server'
	},
	'welcome.serverUnreachable': { ko: '서버에 연결할 수 없습니다', en: 'Cannot reach server' },
	'welcome.serverUnreachableWarn': {
		ko: '서버에 연결할 수 없습니다',
		en: 'Cannot reach server'
	},
	'welcome.removeFromList': { ko: '목록에서 제거', en: 'Remove from list' },
	'welcome.clearAll': { ko: '전체 비우기', en: 'Clear all' },
	'welcome.footerHint': {
		ko: '항목을 클릭하면 현재 창에서 그 길드를 엽니다.',
		en: 'Click an item to open that guild in the current window.'
	},
	'welcome.clearTitle': { ko: '최근 길드 목록 비우기', en: 'Clear recent guilds' },
	'welcome.clearMsg': {
		ko: '최근 길드 목록(로컬 + 원격)을 모두 비울까요? 되돌릴 수 없습니다.',
		en: 'Clear the entire recent-guild list (local + remote)? This cannot be undone.'
	},
	'welcome.clearConfirm': { ko: '비우기', en: 'Clear' },
	'welcome.removeTitle': { ko: '최근 길드에서 제거', en: 'Remove from recent guilds' },
	'welcome.removeSuffix': {
		ko: ' 을(를) 최근 목록에서 제거할까요?',
		en: ' — remove from the recent list?'
	},
	'welcome.removeNoteLocal': {
		ko: '디스크의 길드 파일은 그대로 두고, Recent 목록에서만 빠집니다.',
		en: 'The guild files on disk are kept; only the recent list entry is removed.'
	},
	'welcome.removeNoteRemote': {
		ko: '서버 연결 자체에는 영향 없고, Recent 목록에서만 빠집니다.',
		en: 'The server connection is unaffected; only the recent list entry is removed.'
	},
	'welcome.remove': { ko: '제거', en: 'Remove' },
	'welcome.incompatTitle': { ko: '호환되지 않는 길드', en: 'Incompatible guild' },
	'welcome.updateCheck': { ko: '업데이트 확인', en: 'Check for updates' },
	'welcome.tauriOnly': {
		ko: 'Tauri 데스크톱 앱에서만 동작합니다.',
		en: 'Works only in the Tauri desktop app.'
	},
	'welcome.enterGuildName': { ko: '길드 이름을 입력하세요.', en: 'Please enter a guild name.' },
	'welcome.pickDialogTitle': { ko: '길드 폴더 선택', en: 'Select guild folder' },
	'welcome.badResponse': {
		ko: '서버가 응답했지만 예상한 형식이 아닙니다.',
		en: 'The server responded but not in the expected format.'
	},
	'welcome.notValidDir': {
		ko: '선택된 경로가 유효한 디렉토리가 아닙니다',
		en: 'Selected path is not a valid directory'
	},
	'welcome.markerExample': { ko: '이름.guild', en: 'name.guild' },

	// DEV-205 모듈2: 홈(Home) 대시보드.
	'home.activeCampaigns': { ko: '진행 중 캠페인', en: 'Active campaigns' },
	'home.upcomingCampaigns': { ko: '곧 시작되는 캠페인', en: 'Upcoming campaigns' },
	'home.overdueCampaigns': { ko: '마감 지난 캠페인', en: 'Overdue campaigns' },
	'home.overdueCampaignsEmpty': { ko: '마감 지난 캠페인 없음.', en: 'No overdue campaigns.' },
	'home.campaignList': { ko: '캠페인 목록', en: 'Campaign list' },
	'home.addCampaign': { ko: '+ 캠페인 추가', en: '+ Add campaign' },
	'home.overdueQuests': { ko: '마감 지난 퀘스트', en: 'Overdue quests' },
	'home.discussionComments': { ko: '토론 댓글', en: 'Discussion comments' },
	'home.imminentQuests': { ko: '마감 임박 퀘스트', en: 'Due soon' },
	'home.recentQuests': { ko: '최근 추가/수정된 퀘스트', en: 'Recently added / updated quests' },
	'home.noQuests': { ko: '아직 퀘스트가 없습니다.', en: 'No quests yet.' },

	// DEV-205 모듈2: 캠페인 목록 페이지.
	'campaignList.title': { ko: '캠페인', en: 'Campaigns' },
	// DEV-395: 새 캠페인 모달 — 페이지 시절 한국어로 박혀 있던 문구를 옮기며 i18n 으로.
	'ncm.newCampaign': { ko: '새 캠페인', en: 'New campaign' },
	'ncm.title': { ko: '제목 *', en: 'Title *' },
	'ncm.titlePlaceholder': { ko: '예: v1.0 출시', en: 'e.g. v1.0 release' },
	'ncm.titleRequired': { ko: '제목을 입력하세요.', en: 'Enter a title.' },
	'ncm.start': { ko: '시작일', en: 'Start' },
	'ncm.end': { ko: '종료일', en: 'End' },
	'ncm.body': { ko: '본문 (markdown, 선택)', en: 'Body (markdown, optional)' },
	'ncm.bodyPlaceholder': {
		ko: '기획 내용 / 메모…',
		en: 'Plan, notes…'
	},
	'ncm.create': { ko: '생성', en: 'Create' },
	'ncm.creating': { ko: '저장 중…', en: 'Saving…' },
	'ncm.createFailed': { ko: '캠페인을 만들지 못했습니다', en: 'Failed to create the campaign' },
	'campaignList.new': { ko: '+ 새 캠페인', en: '+ New campaign' },
	'campaignList.statusLabel': { ko: '상태', en: 'Status' },
	'campaignList.statusAll': { ko: '전체', en: 'All' },
	'campaignList.statusActive': { ko: '진행 중', en: 'Active' },
	'campaignList.statusDone': { ko: '완료', en: 'Done' },
	'campaignList.sortLabel': { ko: '정렬', en: 'Sort' },
	'campaignList.sortRecent': { ko: '최근 추가 순', en: 'Recently added' },
	'campaignList.sortRemaining': { ko: '남은 날짜 순', en: 'Time remaining' },
	'campaignList.sortManual': { ko: '수동 (display_order)', en: 'Manual (display_order)' },
	'campaignList.empty': { ko: '캠페인 없음.', en: 'No campaigns.' },
	// 목록 진행도 라벨 — 체크리스트/퀘스트를 따로 보여준다(admin 결정).
	'campaignList.progressChecklist': { ko: '체크', en: 'Check' },
	'campaignList.progressQuests': { ko: '퀘스트', en: 'Quests' },
	'campaignList.periodUndefined': { ko: '기간 미정', en: 'No period set' },
	'campaignList.orderChangeFailed': { ko: 'order 변경 실패', en: 'Failed to change order' },

	// DEV-205 모듈2: 홈 카드/컨베이어 자식 컴포넌트.
	'common.done': { ko: '완료', en: 'Done' },
	'card.noChecklist': { ko: '체크리스트 없음', en: 'No checklist' },
	'card.noLinkedQuests': { ko: '링크된 퀘스트 없음', en: 'No linked quests' },
	'card.checkProgress': { ko: '체크리스트 진행률', en: 'Checklist progress' },
	'card.questProgress': { ko: '링크된 퀘스트의 완료 비율', en: 'Completion of linked quests' },
	'card.check': { ko: '체크', en: 'Check' },
	'card.quest': { ko: '퀘스트', en: 'Quests' },
	'card.justPassed': { ko: '방금 지남', en: 'just now' },
	'card.hoursPassed': { ko: '시간 지남', en: 'h ago' },
	'card.daysPassed': { ko: '일 지남', en: 'd ago' },
	'carousel.activeEmpty': { ko: '진행 중인 캠페인이 없습니다.', en: 'No active campaigns.' },
	'carousel.active': { ko: '진행 중 캠페인', en: 'Active campaigns' },
	'carousel.prev': { ko: '이전', en: 'Previous' },
	'carousel.next': { ko: '다음', en: 'Next' },
	'carousel.play': { ko: '재생', en: 'Play' },
	'carousel.pause': { ko: '정지', en: 'Pause' },
	'carousel.autoPlay': { ko: '자동 회전 재생', en: 'Resume auto-rotate' },
	'carousel.autoPause': { ko: '자동 회전 정지', en: 'Pause auto-rotate' },
	'conveyor.upcomingEmpty': {
		ko: '곧 시작 예정인 캠페인이 없습니다.',
		en: 'No upcoming campaigns.'
	},
	'conveyor.overdueCampaigns': { ko: '마감 지난 캠페인', en: 'Overdue campaigns' },
	'conveyor.upcomingCampaigns': { ko: '곧 시작 캠페인', en: 'Upcoming campaigns' },
	'conveyor.overdueQuests': { ko: '마감 지남 퀘스트', en: 'Overdue quests' },
	'conveyor.imminentQuests': { ko: '마감 임박 퀘스트', en: 'Due-soon quests' },

	// DEV-205 모듈2: 작업 기록 요약 카드(홈). worklog 상세는 모듈5/후속.
	'worklogCard.detailTitle': { ko: '작업 기록 상세', en: 'Worklog detail' },
	'worklogCard.title': { ko: '작업 기록', en: 'Worklog' },
	'worklogCard.rangePre': { ko: '최근 ', en: 'Last ' },
	'worklogCard.rangeWeeks': { ko: '주 · 총 ', en: ' weeks · ' },
	'worklogCard.rangeActivities': { ko: ' 활동', en: ' activities' },
	'worklogCard.heatmapAria': { ko: '최근 활동 히트맵', en: 'Recent activity heatmap' },
	'worklogCard.today': { ko: '오늘', en: 'Today' },
	'worklogCard.statusChanges': { ko: '상태변경', en: 'status changes' },
	'worklogCard.comments': { ko: '댓글', en: 'comments' },
	'worklogCard.created': { ko: '생성', en: 'created' },
	'worklogCard.lastActivity': { ko: '마지막 활동 ', en: 'Last activity ' },
	'worklogCard.activityUnit': { ko: '활동 ', en: '' },
	'worklogCard.activityCount': { ko: '건', en: '' },

	// DEV-205: 상세 공통 섹션(첨부/이력/메모) — 퀘스트·캠페인 공유 컴포넌트.
	'attach.title': { ko: '첨부파일', en: 'Attachments' },
	'attach.add': { ko: '+ 첨부', en: '+ Attach' },
	'attach.processing': { ko: '처리 중…', en: 'Processing…' },
	'attach.downloadAll': { ko: '모든 첨부 다운로드', en: 'Download all attachments' },
	'attach.downloadAllBtn': { ko: '전체 다운로드', en: 'Download all' },
	'attach.empty': {
		ko: "첨부 없음. '+ 첨부' 로 이미지·동영상·파일을 추가하세요.",
		en: "No attachments. Use '+ Attach' to add images, videos, or files."
	},
	'attach.openPreview': { ko: '열기 / 미리보기', en: 'Open / preview' },
	'attach.remove': { ko: '목록에서 제거', en: 'Remove from list' },
	'attach.removeAria': { ko: '제거', en: 'Remove' },
	'attach.download': { ko: '다운로드', en: 'Download' },
	'attach.saveDir': { ko: '첨부 저장 폴더', en: 'Attachment save folder' },
	'attach.openFailed': { ko: '열기 실패', en: 'Failed to open' },
	'attach.downloadFailed': { ko: '다운로드 실패', en: 'Download failed' },
	'attach.downloadAllFailed': { ko: '전체 다운로드 실패', en: 'Download all failed' },
	// BUG-168: 한도 초과 안내 — axum 원문(413) 노출 대신 크기를 밝힌다.
	'attach.tooLarge': { ko: '첨부 파일이 너무 큽니다', en: 'Attachment file is too large' },
	'attach.pickFile': { ko: '첨부할 파일 선택', en: 'Choose files to attach' },
	// DEV-298: 편집기 인라인 placeholder — 업로드가 끝나면 마크다운으로 치환된다.
	'attach.uploading': { ko: '업로드 중…', en: 'Uploading…' },
	// DEV-321: 브라우저 경로는 전송 전에 파일을 base64 로 바꾸는 구간이 있다 —
	// 그동안은 진행률을 알 수 없어 0% 로 멈춘 것처럼 보이므로 단계를 밝힌다.
	'attach.preparing': { ko: '준비 중…', en: 'Preparing…' },
	// DEV-322: 대기열에서 아직 시작 안 한 항목.
	'attach.queued': { ko: '대기', en: 'Queued' },
	// DEV-323: 업로드 취소.
	'attach.cancelAll': { ko: '취소', en: 'Cancel' },
	'attach.cancelled': { ko: '취소됨', en: 'Cancelled' },
	// DEV-338: 항목별 취소.
	'attach.cancelOne': { ko: '이 항목 취소', en: 'Cancel this item' },

	'history.title': { ko: '변경 이력', en: 'Change history' },
	'history.loading': { ko: '로드 중…', en: 'Loading…' },
	'history.empty': { ko: '변경 이력 없음.', en: 'No change history.' },
	'history.loadFailed': { ko: '이력 로드 실패', en: 'Failed to load history' },
	'history.none': { ko: '(없음)', en: '(none)' },
	// DEV-463: 캠페인 이력 — 체크리스트와 '모두 완료' 순간.
	'history.checklistAdd': { ko: '체크리스트 추가', en: 'Checklist item added' },
	'history.checklistCheck': { ko: '체크', en: 'Checked' },
	'history.checklistUncheck': { ko: '체크 해제', en: 'Unchecked' },
	'history.checklistRemove': { ko: '체크리스트 삭제', en: 'Checklist item removed' },
	'history.checklistAllDone': { ko: '체크리스트 모두 완료', en: 'Checklist complete' },
	'history.questsAllDone': { ko: '연결 퀘스트 모두 완료', en: 'All linked quests done' },
	// REQ-007: 변경 이력 섹션 접기 토글. 기본은 접힘 — 항상 필요한 정보가
	// 아닌데 상세 페이지 하단을 길게 차지한다.
	// REQ-008: backlink 섹션 — 이 문서를 참조하는 문서.
	'backlinks.title': { ko: '이 문서를 참조하는 문서', en: 'Referenced by' },
	'backlinks.expand': { ko: '참조 목록 펼치기', en: 'Expand references' },
	'backlinks.collapse': { ko: '참조 목록 접기', en: 'Collapse references' },
	'backlinks.empty': {
		ko: '이 문서를 참조하는 문서가 없습니다.',
		en: 'No documents reference this one.'
	},
	'backlinks.loadFailed': { ko: '참조 목록 로드 실패', en: 'Failed to load references' },
	'history.expand': { ko: '변경 이력 펼치기', en: 'Expand change history' },
	'history.collapse': { ko: '변경 이력 접기', en: 'Collapse change history' },
	// DEV-355: 데스크톱 히스토리 이동 중 해당 길드 자동 복원.
	'history.switchingGuild': { ko: '길드 전환 중…', en: 'Switching guild…' },
	'history.switchFailed': {
		ko: '히스토리의 길드를 열지 못했습니다',
		en: 'Could not open the guild from history'
	},
	'history.guildUnreachable': {
		ko: '원격 서버에 연결할 수 없습니다',
		en: 'Cannot reach the remote server'
	},

	'note.heading': { ko: '메모 (Memo)', en: 'Memo' },
	'note.emptyAction': { ko: '메모 작성', en: 'Write memo' },
	'note.emptyHint': {
		ko: '개인 메모. gitignored (팀 공유 X).',
		en: 'Private memo. Gitignored (not shared with the team).'
	},
	'note.help': {
		ko: '본인만 보는 비공개 메모 (`.guild/quests/{slug}.memo.md`, gitignored).',
		en: 'A private memo only you can see (`.guild/quests/{slug}.memo.md`, gitignored).'
	},
	'note.expand': { ko: '메모 펼치기', en: 'Expand memo' },
	'note.collapse': { ko: '메모 접기', en: 'Collapse memo' },
	'note.heightExpand': { ko: '메모를 전체 높이로 펼치기 (확장)', en: 'Expand memo to full height' },
	'note.heightFixed': { ko: '메모를 고정 높이 + 스크롤로 (고정)', en: 'Fixed height with scroll' },
	'note.expandBtn': { ko: '확장', en: 'Expand' },
	'note.fixBtn': { ko: '고정', en: 'Fixed' },
	'note.helpAttach': {
		ko: '(이미지·동영상은 드래그&드랍 또는 Ctrl+V 로 첨부)',
		en: '(attach images/videos via drag & drop or Ctrl+V)'
	},

	// DEV-205(모듈4): 댓글 섹션 (QuestCommentsSection) — 퀘스트·캠페인 공유.
	'comment.title': { ko: '댓글 (Comments)', en: 'Comments' },
	'comment.empty': { ko: '아직 댓글 없음.', en: 'No comments yet.' },
	'comment.authorOpt': { ko: '작성자 (옵션)', en: 'Author (optional)' },
	'comment.noName': { ko: '(이름 없음)', en: '(no name)' },
	'comment.anonymous': { ko: '(익명)', en: '(anonymous)' },
	'comment.discussion': { ko: '토론', en: 'Discussion' },
	'comment.bodyRequired': { ko: '본문을 입력하세요.', en: 'Please enter a body.' },
	// DEV-465: 플러그인이 댓글 대신 다른 일을 했다(댓글 명령) — 뒤에 플러그인의 문장이 붙는다.
	'comment.pluginInstead': {
		ko: '플러그인이 대신 처리했습니다 — ',
		en: 'A plugin handled it instead — '
	},
	'comment.bodyMarkdown': { ko: '본문 (markdown)', en: 'Body (markdown)' },
	'comment.writePlaceholder': {
		ko: '댓글 작성 (markdown 사용 가능)',
		en: 'Write a comment (markdown supported)'
	},
	// DEV-416: 입력창이 화면 아래에 붙었을 때.
	'compose.docked': { ko: '작성 중', en: 'Writing' },
	'compose.undock': { ko: '원래 자리로 (글은 남습니다)', en: 'Back in place (your text is kept)' },
	'compose.compact': { ko: '좁게 보기', en: 'Compact' },
	'compose.expand': { ko: '넓게 보기', en: 'Expand' },
	'compose.send': { ko: '보내기', en: 'Send' },
	// DEV-424: 보내기 · 저장 단추의 툴팁 — 뒤에 `Ctrl+Enter`(맥은 `⌘Enter`)가 붙는다.
	'compose.shortcut': { ko: '단축키', en: 'Shortcut' },
	// BUG-316(admin): 팝업에서 **원래 자리로 화면을 옮긴다** — 닫기(원래 자리로 되돌리기)와
	// 다르다. 이건 글을 계속 쓰면서 그 자리를 눈으로 보고 싶을 때 쓴다.
	'compose.locate': { ko: '현재 위치로', en: 'Scroll to its place' },
	// DEV-442: 팝업 켜기/끄기 — 버튼 제목은 **지금 상태**와 누르면 어떻게 되는지.
	'compose.dockOn': {
		ko: '입력창 팝업 켜짐 — 누르면 끕니다',
		en: 'Pop-up input on — click to turn off'
	},
	'compose.dockOff': {
		ko: '입력창 팝업 꺼짐 — 누르면 켭니다',
		en: 'Pop-up input off — click to turn on'
	},
	// DEV-444: 시동 인자로 받은 문서번호.
	'launch.docNotFound': {
		ko: '{id} 문서를 찾지 못했습니다',
		en: 'Could not find the document {id}'
	},
	// DEV-443: 개인 형광펜.
	'hl.add': { ko: '형광펜', en: 'Highlight' },
	// DEV-500: 칠하는 방식.
	'settings.hlMode': { ko: '형광펜 칠하기', en: 'Highlighting' },
	'settings.hlMode.popup': { ko: '고르면 옆에 팝업', en: 'Select → popup beside it' },
	'settings.hlMode.fixed': { ko: '고르면 오른쪽 위에 팝업', en: 'Select → popup at top right' },
	'settings.hlMode.context': {
		ko: '고른 뒤 우클릭하면 팝업',
		en: 'Select, then right-click → popup'
	},
	'settings.hlMode.rdrag': { ko: '우클릭으로 끌면 바로 칠하기', en: 'Right-drag to highlight' },
	'settings.hlModeHint': {
		ko: '터치 화면: "고른 뒤 우클릭" 은 고른 곳을 누르면 되고, "우클릭으로 끌기" 는 쓸 수 없습니다. 우클릭으로 끌 때 다 칠한 곳을 끌면 그만큼 지웁니다.',
		en: 'On touch screens, "right-click" means tapping the selection, and right-drag is not available. Right-dragging over highlighted text removes that part.'
	},
	'hl.remove': { ko: '형광펜 지우기', en: 'Remove highlight' },
	'hl.failed': { ko: '형광펜을 저장하지 못했습니다', en: 'Could not save the highlight' },
	'hl.missingPre': { ko: '형광펜 ', en: '' },
	'hl.missingPost': {
		ko: '개를 찾지 못했습니다 — 칠한 글이 바뀌었거나 지워졌습니다.',
		en: ' highlight(s) not found — the text was changed or removed.'
	},
	'hl.clearMissing': { ko: '지우기', en: 'Remove' },
	'comment.toggleEditor': {
		ko: '입력 방식 전환 (일반 ↔ 마크다운 편집기)',
		en: 'Toggle input (plain ↔ markdown editor)'
	},
	'comment.addComment': { ko: '+ 댓글 추가', en: '+ Add comment' },
	'comment.adding': { ko: '추가…', en: 'Adding…' },
	'comment.addReply': { ko: '답글 추가', en: 'Add reply' },
	'comment.replyToSuffix': { ko: ' 에 답글…', en: ' — reply…' },
	'comment.writeReply': { ko: '답글 쓰기', en: 'Reply' },
	'comment.replies': { ko: '답글', en: 'Replies' },
	'comment.expandReplies': { ko: '답글 펼치기', en: 'Expand replies' },
	'comment.collapseReplies': { ko: '답글 접기', en: 'Collapse replies' },
	'comment.expandBody': { ko: '내용 펼치기', en: 'Expand' },
	'comment.collapseBody': { ko: '내용 접기', en: 'Collapse' },
	'comment.expandContent': { ko: '내용 펼치기', en: 'Expand content' },
	'comment.jumpToComment': { ko: '댓글로 이동', en: 'Jump to comment' },
	'comment.previewMissing': { ko: '(없는 댓글입니다)', en: '(No such comment)' },
	'comment.edited': { ko: '(편집됨)', en: '(edited)' },
	'comment.editedTitle': { ko: '편집됨 — ', en: 'Edited — ' },
	'comment.unknownTime': { ko: '(시각 미상)', en: '(unknown time)' },
	'comment.resolved': { ko: '해결됨', en: 'Resolved' },
	'comment.unresolved': { ko: '미해결 토론', en: 'Unresolved discussion' },
	'comment.resolvedTitle': {
		ko: '해결됨 — 클릭하면 다시 미해결로',
		en: 'Resolved — click to reopen'
	},
	'comment.unresolvedTitle': {
		ko: '미해결 토론 — 클릭하면 해결 처리 (완료 차단 해제)',
		en: 'Unresolved discussion — click to resolve (unblocks completion)'
	},
	'comment.markDiscussion': {
		ko: '토론으로 표시 — resolve 전까지 완료 차단',
		en: 'Mark as discussion — blocks completion until resolved'
	},
	'comment.unmarkDiscussion': { ko: '토론 표시 해제', en: 'Unmark discussion' },
	'comment.collapsedHasUnresolved': {
		ko: '접힌 답글에 미해결 토론 있음',
		en: 'Collapsed replies contain unresolved discussion'
	},
	'comment.collapsedAllResolved': {
		ko: '접힌 답글의 토론은 전부 해결됨',
		en: 'All discussions in collapsed replies are resolved'
	},
	'comment.addReaction': { ko: '반응 추가', en: 'Add reaction' },
	'comment.removeCustomReaction': {
		ko: '커스텀 반응 목록에서 삭제',
		en: 'Remove from custom reactions'
	},
	'comment.oneEmoji': { ko: '이모지 1개', en: 'One emoji' },
	'comment.emojiOne': { ko: '이모지 1개만 입력하세요.', en: 'Please enter exactly one emoji.' },
	'comment.clickToggle': { ko: '클릭하면 토글', en: 'Click to toggle' },
	'comment.pin': { ko: '상단 고정', en: 'Pin to top' },
	'comment.unpin': { ko: '고정 해제', en: 'Unpin' },
	'comment.expandComments': { ko: '댓글 펼치기', en: 'Expand comments' },
	'comment.collapseComments': { ko: '댓글 접기', en: 'Collapse comments' },
	'comment.unresolvedPre': { ko: '미해결 토론 ', en: 'Unresolved: ' },
	'comment.unresolvedPost': { ko: '개 — 완료 차단 중', en: ' — blocking completion' },
	'comment.discussionOnly': { ko: '토론만', en: 'Discussions' },
	'comment.unresolvedWord': { ko: '미해결', en: 'unresolved' },
	'comment.showAll': { ko: '전체 댓글 보기', en: 'Show all comments' },
	'comment.showDiscussionOnly': {
		ko: '토론 댓글이 있는 스레드만 보기 (비토론 댓글은 흐리게)',
		en: 'Show only threads with discussion (others dimmed)'
	},
	// REQ-017: 댓글 필터 3단계 — 버튼 라벨이 **현재 상태**를 그대로 말한다.
	// 다음 단계는 title 로만 알린다(라벨까지 미래형이면 지금이 뭔지 헷갈린다).
	'comment.filterAll': { ko: '전체', en: 'All' },
	'comment.filterDiscussion': { ko: '토론만', en: 'Discussions' },
	'comment.filterUnresolved': { ko: '미해결 토론만', en: 'Unresolved only' },
	'comment.filterNextPre': { ko: '지금: ', en: 'Now: ' },
	'comment.filterNextMid': { ko: ' · 누르면 ', en: ' · click for ' },
	'comment.expandAll': { ko: '전체 펼치기', en: 'Expand all' },
	'comment.collapseAll': { ko: '전체 접기', en: 'Collapse all' },
	'comment.expandAllTitle': {
		ko: '모든 댓글의 답글·본문 펼치기',
		en: 'Expand all replies and bodies'
	},
	'comment.collapseAllTitle': {
		ko: '모든 댓글의 답글·본문 접기',
		en: 'Collapse all replies and bodies'
	},
	'comment.replyToDeleted': { ko: '삭제된 댓글에 대한 답글', en: 'Reply to a deleted comment' },
	'comment.deleteTitle': { ko: '댓글 삭제', en: 'Delete comment' },
	'comment.deleteMsgNoReplies': { ko: '이 댓글을 삭제할까요?', en: 'Delete this comment?' },
	// DEV-497: 답글이 있으면 체크박스가 함께 나온다.
	'comment.deleteMsgReplies': {
		ko: '이 댓글을 삭제할까요? 체크하지 않으면 답글은 그대로 남고 안내가 표시됩니다.',
		en: 'Delete this comment? Unless checked, its replies are kept with a notice.'
	},
	'comment.deleteWithReplies': {
		ko: '답글 {n}개까지 모두 삭제',
		en: 'Also delete all {n} replies'
	},
	'comment.ruleLinkPrefix': { ko: '규칙 · ', en: 'Rule · ' },
	'comment.bookLinkPrefix': { ko: '도서관 · ', en: 'Library · ' },
	'comment.newLink': { ko: '새 링크 (미존재)', en: 'New link (does not exist)' },

	// DEV-205 모듈3: Quest List 툴바.
	'questList.newQuest': { ko: '새 퀘스트', en: 'New quest' },
	'questList.viewMode': { ko: '뷰 모드', en: 'View mode' },
	'questList.treeTitle': {
		ko: '트리 — 부모 아래로 자식 들여쓰기',
		en: 'Tree — children indented under parents'
	},
	'questList.listTitle': { ko: '리스트 — 모든 퀘스트 평면', en: 'List — all quests flat' },
	'questList.sort': { ko: '정렬', en: 'Sort' },
	'questList.sortBy': { ko: '정렬 기준', en: 'Sort by' },
	'questList.sortDir': { ko: '정렬 방향', en: 'Sort direction' },
	'questList.sortDesc': {
		ko: '내림차순 — 클릭 시 오름차순',
		en: 'Descending — click for ascending'
	},
	'questList.sortAsc': {
		ko: '오름차순 — 클릭 시 내림차순',
		en: 'Ascending — click for descending'
	},
	// REQ-019: 태그 필터 줄(공통 컴포넌트). 화면마다 갈려 있던 키를 한 벌로
	// 모았다 — 한국어는 원래 같았고 영어만 미세하게 달랐다.
	'tagFilter.label': { ko: '태그', en: 'Tags' },
	'tagFilter.expand': { ko: '태그 필터 펼치기', en: 'Expand tag filters' },
	'tagFilter.collapse': { ko: '태그 필터 접기', en: 'Collapse tag filters' },
	'tagFilter.clearTitle': { ko: '태그 필터 전체 해제', en: 'Clear all tag filters' },
	'questList.tagFilter': { ko: '태그 필터', en: 'Tag filter' },
	'questList.filterRemoveSuffix': { ko: ' 필터 해제', en: ' — remove filter' },
	'questList.filterAddSuffix': { ko: ' 필터 추가', en: ' — add filter' },
	'questList.clearTagFilters': { ko: '태그 필터 모두 해제', en: 'Clear all tag filters' },
	'questList.clearAllBtn': { ko: '전체 해제', en: 'Clear all' },
	'questList.sortId': { ko: 'ID (생성 순)', en: 'ID (creation order)' },
	'questList.sortUrgency': { ko: '긴급도', en: 'Urgency' },
	'questList.sortStatus': { ko: '상태', en: 'Status' },
	'questList.sortUpdated': { ko: '갱신 시각', en: 'Updated' },
	'questList.sortCreated': { ko: '생성 시각', en: 'Created' },

	// DEV-205 모듈3: Quest List 필터.
	'filter.triAny': { ko: '전체', en: 'All' },
	'filter.triHas': { ko: '있음', en: 'Has' },
	'filter.triNone': { ko: '없음', en: 'None' },
	'filter.search': { ko: '검색', en: 'Search' },
	'filter.searchPlaceholder': { ko: '검색 (제목 / 본문)', en: 'Search (title / body)' },
	'filter.clearSearch': { ko: '검색어 지우기', en: 'Clear search' },
	'filter.titleOnly': { ko: '제목만', en: 'Title only' },
	// REQ-010: 검색 영역을 넓히는 옵션 — titleOnly 와 방향이 반대다(그쪽은 좁힘).
	'filter.searchComments': { ko: '댓글 포함', en: 'Include comments' },
	'filter.searchAttachments': { ko: '첨부 이름 포함', en: 'Include attachment names' },
	// DEV-447 (REQ-039): 쿼리 문법 입력칸.
	'filter.queryLabel': { ko: '쿼리', en: 'Query' },
	// DEV-452: 검색칸 하나에서 [검색 | 쿼리] 를 고른다.
	'filter.searchModeAria': { ko: '검색 방식', en: 'Search mode' },
	'filter.modeSearch': { ko: '검색', en: 'Search' },
	'filter.modeQuery': { ko: '쿼리', en: 'Query' },
	'filter.modeQueryHint': {
		ko: '키:값 으로 거르기 — 예: status:open -tag:wip',
		en: 'Filter with key:value — e.g. status:open -tag:wip'
	},
	'campaignList.searchPlaceholder': {
		ko: '검색 (제목 / 설명 / 번호)',
		en: 'Search (title / description / id)'
	},
	'filter.queryPlaceholder': {
		ko: '예: status:any(open, in_progress) (tag:ui | due:overdue) -tag:wip',
		en: 'e.g. status:any(open, in_progress) (tag:ui | due:overdue) -tag:wip'
	},
	'filter.clearQuery': { ko: '쿼리 지우기', en: 'Clear query' },
	'filter.queryHelpToggle': { ko: '쿼리 쓰는 법', en: 'How to write a query' },
	'filter.queryHelpRules': {
		ko: '띄어 쓰면 그리고(& · AND) · | 나 OR = 또는 · 앞의 - = 아닌 것 · ( ) 로 묶기 · 여러 값 = any(a, b) 하나라도 · all(a, b) 모두 · only(a, b) 정확히 이것들만 · 범위 a..b(끝 제외) · a..=b(끝 포함) · * = 아무 글 · /정규식/(대소문자 무시) · 키 없는 낱말 = 검색 · 띄어 쓴 값은 "따옴표"로. 위의 버튼 · 검색과는 그리고로 겹칩니다.',
		en: 'Separate terms = AND (& · AND) · | or OR = OR · leading - = NOT · group with ( ) · several values = any(a, b) one of them · all(a, b) all of them · only(a, b) exactly these · range a..b (end excluded) · a..=b (end included) · * = any text · /regex/ (case-insensitive) · bare words = search · quote values with spaces. Combined (AND) with the buttons and search above.'
	},
	'filter.queryHelpStatus': {
		ko: '상태 — slug · 영어 · 한국어 이름, * · /정규식/',
		en: 'status — slug, English or Korean name; * and /regex/'
	},
	'filter.queryHelpType': { ko: '타입 접두어', en: 'type prefix' },
	'filter.queryHelpTag': { ko: '태그', en: 'tag' },
	'filter.queryHelpCampaign': {
		ko: '캠페인 번호 · none(어디에도 없음)',
		en: 'campaign id · none (in no campaign)'
	},
	'filter.queryHelpUrgency': {
		ko: '긴급도 1~4 · 범위 · 비교',
		en: 'urgency 1–4 · range · comparison'
	},
	// REQ-040: 칸을 정해 찾기 — 기본은 부분일치, `=` 를 붙이면 완전일치. 세 목록이 같이 쓴다.
	'query.helpId': {
		ko: '번호 — DEV-1 · 범위 · * · /정규식/',
		en: 'id — DEV-1 · range · * · /regex/'
	},
	'query.helpCreated': {
		ko: '만든 때 — 날짜 · 시각(>=2026-11-01T10:00) 비교',
		en: 'when it was created — date or time (>=2026-11-01T10:00) comparison'
	},
	'query.helpUpdated': {
		ko: '고친 때 — 날짜 · 시각(>=2026-11-01T10:00) 비교',
		en: 'when it was edited — date or time (>=2026-11-01T10:00) comparison'
	},
	'query.helpTitle': {
		ko: '제목만 — 부분일치(띄어쓰기 무시), =값 은 완전일치, * · /정규식/',
		en: 'title only — contains (spaces ignored); =value matches exactly; * and /regex/'
	},
	'query.helpBody': {
		ko: '본문만 — 부분일치(띄어쓰기 무시), =값 은 완전일치, * · /정규식/',
		en: 'body only — contains (spaces ignored); =value matches exactly; * and /regex/'
	},
	'filter.queryHelpDue': {
		ko: '유효 기한(필수 기한 · 진행 중 캠페인의 끝 날 중 이른 것) — overdue · none · 날짜 비교',
		en: 'effective due date (earlier of the required due date and an active campaign’s end) — overdue · none · date comparison'
	},
	'filter.queryHelpRequiredDue': {
		ko: '필수 기한만 — overdue · none · 날짜 비교',
		en: 'required due date only — overdue · none · date comparison'
	},
	'filter.queryHelpDesiredDue': {
		ko: '희망 기한만 — overdue · none · 날짜 비교',
		en: 'desired due date only — overdue · none · date comparison'
	},
	'filter.queryHelpCampaignEnd': {
		ko: '연결된 진행 중 캠페인의 끝 날만 — overdue · none · 날짜 비교',
		en: 'end date of a linked active campaign only — overdue · none · date comparison'
	},
	'filter.queryHelpParent': { ko: '부모 번호 · none(최상위)', en: 'parent id · none (top level)' },
	'filter.queryHelpChild': {
		ko: '이 번호를 자식으로 둔 퀘스트 · none(자식 없음)',
		en: 'quests with that child · none (no children)'
	},
	'filter.queryHelpPrereq': {
		ko: '이 번호를 선행으로 둔 퀘스트 · none(선행 없음)',
		en: 'quests with that prerequisite · none (no prerequisites)'
	},
	'filter.queryHelpSuccessor': {
		ko: '이 번호를 후행으로 둔 퀘스트 · none(후행 없음)',
		en: 'quests with that successor · none (no successors)'
	},
	'filter.queryHelpDiscussion': {
		ko: '토론 — unresolved(미해결 있음) · resolved(모두 해결) · none(없음)',
		en: 'discussions — unresolved (some open) · resolved (all resolved) · none'
	},
	'filter.queryHelpUpdated': {
		ko: '고친 때 — 날짜 · 시각 비교. 댓글만 달리면 안 바뀝니다(commented 를 보세요)',
		en: 'when it was edited — date or time comparison. Comments do not change it (see commented)'
	},
	// DEV-448: 댓글은 갱신 시점을 안 바꾼다 — '갱신' 범위로는 댓글만 달린 퀘스트를 못 찾는다.
	'filter.queryHelpCommented': {
		ko: '마지막 댓글 — 날짜 · 시각 비교 · none(댓글 없음) — 댓글은 갱신 시점을 안 바꿉니다',
		en: 'the last comment — date or time comparison · none (no comments) — comments do not change the updated time'
	},
	// DEV-452 (REQ-039): 캠페인 · 도서관의 쿼리 — 문법은 같고 키만 다르다(코어 DEV-451).
	'campaignList.queryPlaceholder': {
		ko: '예: end:overdue -status:done 출시',
		en: 'e.g. end:overdue -status:done launch'
	},
	'campaignList.queryHelpRules': {
		ko: '띄어 쓰면 그리고(& · AND) · | 나 OR = 또는 · 앞의 - = 아닌 것 · ( ) 로 묶기 · 여러 값 = any(a, b) 하나라도 · all(a, b) 모두 · only(a, b) 정확히 이것들만 · 범위 a..b(끝 제외) · a..=b(끝 포함) · * = 아무 글 · /정규식/(대소문자 무시) · 키 없는 낱말 = 제목 · 설명 · 번호 검색 · 띄어 쓴 값은 "따옴표"로. 위의 상태 선택과는 그리고로 겹칩니다.',
		en: 'Separate terms = AND (& · AND) · | or OR = OR · leading - = NOT · group with ( ) · several values = any(a, b) one of them · all(a, b) all of them · only(a, b) exactly these · range a..b (end excluded) · a..=b (end included) · * = any text · /regex/ (case-insensitive) · bare words = search title, description and id · quote values with spaces. Combined (AND) with the status selector above.'
	},
	'campaignList.queryHelpStatus': { ko: '상태 — active · done', en: 'status — active or done' },
	'campaignList.queryHelpStart': {
		ko: '시작 날 — 날짜 비교 · none',
		en: 'start date — date comparison · none'
	},
	'campaignList.queryHelpEnd': {
		ko: '끝 날 — 날짜 비교 · none · overdue(지났는데 진행 중)',
		en: 'end date — date comparison · none · overdue (past it and still active)'
	},
	'campaignList.queryHelpChecklist': {
		ko: '체크리스트 — open(남은 것 있음) · done(모두 체크) · none(항목 없음)',
		en: 'checklist — open (items left) · done (all checked) · none (no items)'
	},
	'campaignList.queryHelpQuest': {
		ko: '그 퀘스트가 연결된 캠페인',
		en: 'campaigns that quest is linked to'
	},
	'library.queryPlaceholder': {
		ko: '예: tag:설계 -folder:보관 updated:>=2026-10-01',
		en: 'e.g. tag:design -folder:archive updated:>=2026-10-01'
	},
	'comments.queryHelpRules': {
		ko: '띄어 쓰면 그리고(& · AND) · | 나 OR = 또는 · 앞의 - = 아닌 것 · ( ) 로 묶기 · 여러 값 중 하나 = any(a, b) · 범위 a..b(끝 제외) · a..=b(끝 포함) · * = 아무 글 · /정규식/(대소문자 무시) · 키 없는 낱말 = 본문 · 문서 번호 검색 · 띄어 쓴 값은 "따옴표"로.',
		en: 'Separate terms = AND (& · AND) · | or OR = OR · leading - = NOT · group with ( ) · one of several = any(a, b) · range a..b (end excluded) · a..=b (end included) · * = any text · /regex/ (case-insensitive) · bare words = search body and document id · quote values with spaces.'
	},
	'comments.queryHelpId': {
		ko: '문서 안의 댓글 번호 — 3 · 1..=3 · >=3',
		en: 'Comment number in its document — 3, 1..=3, >=3'
	},
	'comments.queryHelpQuest': {
		ko: '이 퀘스트에 달린 댓글 — 번호 · 범위 · * · none(캠페인 댓글)',
		en: 'Comments on this quest — id, range, *, none (campaign comments)'
	},
	'comments.queryHelpCampaign': {
		ko: '이 캠페인에 달린 댓글 — 번호 · 범위 · * · none(퀘스트 댓글)',
		en: 'Comments on this campaign — id, range, *, none (quest comments)'
	},
	'comments.queryHelpAuthor': { ko: '쓴 사람', en: 'Who wrote it' },
	'comments.queryHelpParent': {
		ko: '답글을 받은 댓글의 번호, none = 답글이 아닌 것',
		en: 'Number of the comment replied to; none = not a reply'
	},
	'comments.queryHelpDiscussion': {
		ko: 'unresolved(미해결) · resolved(해결됨) · none(토론이 아닌 것)',
		en: 'unresolved, resolved or none (not a discussion)'
	},
	'library.queryHelpRules': {
		ko: '띄어 쓰면 그리고(& · AND) · | 나 OR = 또는 · 앞의 - = 아닌 것 · ( ) 로 묶기 · 여러 값 = any(a, b) 하나라도 · all(a, b) 모두 · only(a, b) 정확히 이것들만 · 범위 a..b(끝 제외) · a..=b(끝 포함) · * = 아무 글 · /정규식/(대소문자 무시) · 키 없는 낱말 = 제목 · 본문 · 번호 검색 · 띄어 쓴 값은 "따옴표"로. 검색 · 태그 줄과는 그리고로 겹칩니다.',
		en: 'Separate terms = AND (& · AND) · | or OR = OR · leading - = NOT · group with ( ) · several values = any(a, b) one of them · all(a, b) all of them · only(a, b) exactly these · range a..b (end excluded) · a..=b (end included) · * = any text · /regex/ (case-insensitive) · bare words = search title, body and id · quote values with spaces. Combined (AND) with the search and the tag row.'
	},
	'library.queryHelpTag': { ko: '태그', en: 'tag' },
	'library.queryHelpFolder': {
		ko: '폴더 — 하위 폴더까지 · none(최상위만)',
		en: 'folder — including subfolders · none (top level only)'
	},
	'library.queryHelpUpdated': {
		ko: '고친 때 — 날짜 · 시각(>=2026-11-01T10:00) 비교',
		en: 'when it was edited — date or time (>=2026-11-01T10:00) comparison'
	},
	// DEV-454: 날짜 고르기의 이전 · 다음(예전엔 화면 읽기 도구가 '◀' 를 읽었다).
	'datefield.prev': { ko: '이전', en: 'Previous' },
	'datefield.next': { ko: '다음', en: 'Next' },
	'filter.advanced': { ko: '고급', en: 'Advanced' },
	// BUG-194: 좁은 화면에서 타입/상태 칩 줄을 접는 토글 라벨.
	'filter.chips': { ko: '필터', en: 'Filters' },
	'filter.urgency': { ko: '긴급도', en: 'Urgency' },
	'filter.prereqLabel': { ko: '선행', en: 'Prereq' },
	'filter.subLabel': { ko: '서브', en: 'Sub' },
	'filter.prereqTitle': {
		ko: '선행 quest 보유 여부 (전체 → 있음 → 없음)',
		en: 'Has prerequisites (all → has → none)'
	},
	'filter.subTitle': {
		ko: '서브 quest 보유 여부 (전체 → 있음 → 없음)',
		en: 'Has sub-quests (all → has → none)'
	},
	'filter.created': { ko: '생성', en: 'Created' },
	'filter.updated': { ko: '갱신', en: 'Updated' },
	// DEV-448: 마지막 댓글 날짜 범위. 댓글은 '갱신' 을 안 바꾼다 — 댓글만 달린 퀘스트는 '갱신' 으로 못 찾는다.
	'filter.commented': { ko: '댓글', en: 'Commented' },
	'filter.commentedTitle': {
		ko: '마지막 댓글이 이 범위에 있는 퀘스트 — 댓글은 갱신 날짜를 바꾸지 않습니다',
		en: 'Quests whose last comment falls in this range — comments do not change the updated date'
	},
	'filter.clearAdvanced': { ko: '고급 필터 모두 해제', en: 'Clear all advanced filters' },
	'filter.clearBtn': { ko: '해제', en: 'Clear' },

	// DEV-205 모듈3: Quest Board.
	'board.dragToMove': { ko: '드래그하여 이동', en: 'Drag to move' },
	'board.closeEsc': { ko: '닫기 (Esc)', en: 'Close (Esc)' },
	'board.highlightRelated': { ko: '연관 퀘스트 하이라이트', en: 'Highlight related quests' },
	'board.multiSelect': { ko: '(다중 선택 가능)', en: '(multi-select)' },
	'board.gotoDetail': { ko: '퀘스트 상세 페이지로 이동', en: 'Go to quest detail page' },
	'board.selectBtn': { ko: '선택', en: 'Select' },
	'board.arrangeBtn': { ko: '정렬', en: 'Arrange' },
	'board.cardNote': {
		ko: "하이라이트는 선택(파란색)과 별개 — '선택' 버튼을 누르면 드래그·상태변경 대상이 됨",
		en: "Highlight is separate from selection (blue) — press 'Select' to make them drag / status-change targets"
	},
	'board.allRelated': { ko: '연관 전체', en: 'All related' },
	'board.hlPre': { ko: '선행 퀘스트', en: 'Prerequisites' },
	'board.hlSub': { ko: '서브 퀘스트', en: 'Sub-quests' },
	'board.hlNext': { ko: '후속 퀘스트', en: 'Successors' },
	'board.hlParent': { ko: '부모 퀘스트', en: 'Parent' },
	'board.selectHighlighted': {
		ko: '하이라이트된 노드들을 모두 선택 (드래그·상태변경 대상으로)',
		en: 'Select all highlighted nodes (for drag / status change)'
	},
	'board.arrangeHighlighted': {
		ko: '하이라이트된 노드들을 그룹으로 정렬',
		en: 'Arrange highlighted nodes as a group'
	},
	'board.clearHighlightTitle': { ko: '하이라이트 해제', en: 'Clear highlight' },
	'board.filterActivePre': { ko: '필터 적용 중 — ', en: 'Filter active — ' },
	'board.filterActivePost': { ko: ' 매치', en: ' matched' },
	'board.newQuest': { ko: '새 퀘스트', en: 'New quest' },
	'board.columns': { ko: '세로 열', en: 'Columns' },
	'board.rows': { ko: '가로 행', en: 'Rows' },
	'board.orientationSwitchRows': {
		ko: '상태 레인을 가로 행으로 전환',
		en: 'Switch status lanes to horizontal rows'
	},
	'board.orientationSwitchColumns': {
		ko: '상태 레인을 세로 열로 전환',
		en: 'Switch status lanes to vertical columns'
	},
	'board.gridSnap': {
		ko: '그리드 스냅 — 드래그 종료 시 격자에 정렬 (G)',
		en: 'Grid snap — align to grid on drag end (G)'
	},
	'board.gridCols': {
		ko: '레인 그리드 열 수 (그리드만 갱신)',
		en: 'Lane grid columns (grid only)'
	},
	'board.gridRows': {
		ko: '레인 그리드 행 수 (그리드만 갱신)',
		en: 'Lane grid rows (grid only)'
	},
	'board.colSuffix': { ko: '열', en: ' col' },
	'board.rowSuffix': { ko: '행', en: ' row' },
	'board.settingsTitle': {
		ko: '레인 순서 / 숨김 / 그룹·단독 노드 가리기',
		en: 'Lane order / hide / hide group·solo nodes'
	},
	'board.settings': { ko: '보드 설정', en: 'Board settings' },
	'board.laneTint': {
		ko: '레인 배경에 상태 색 입히기',
		en: 'Tint lane backgrounds with status color'
	},
	'board.groupRects': {
		ko: '관계로 묶인 그룹을 회색 사각형으로 표시',
		en: 'Show related groups as gray rectangles'
	},
	'board.arrangeStrictDown': {
		ko: '정렬할 때 자식·후행을 무조건 아래로',
		en: 'When arranging, always put children and successors below'
	},
	'board.arrangeStrictDownHint': {
		ko: '끄면 아래 또는 옆 — 부모·선행과 같은 줄 옆에도 설 수 있다. 정렬 버튼을 누를 때 적용된다.',
		en: 'Off: below or beside — they may also sit next to the parent/prerequisite on the same row. Applies when you press Arrange.'
	},
	'board.hideHelp': {
		ko: '레인 순서 변경 + 숨김 + 그룹·단독 노드 가리기. ◀ / ▶ 로 좌우 이동, 표시 해제 시 그 레인 전체 숨김.',
		en: 'Reorder lanes + hide + hide group/solo nodes. ◀ / ▶ to move, unchecking Show hides the whole lane.'
	},
	'board.hideHelpRows': {
		ko: '레인 순서 변경 + 숨김 + 그룹·단독 노드 가리기. ▲ / ▼ 로 위아래 이동, 표시 해제 시 그 레인 전체 숨김.',
		en: 'Reorder lanes + hide + hide group/solo nodes. ▲ / ▼ to move, unchecking Show hides the whole lane.'
	},
	'board.arrangeGroupTitle': {
		ko: '모든 노드 정렬 — 연관 그룹은 직사각형 영역으로 묶고, isolated 는 위쪽에 배치',
		en: 'Arrange all nodes — related groups boxed, isolated on top'
	},
	'board.arrangeFlatTitle': {
		ko: '모든 노드 정렬 — 슬러그 순으로 lane 안에서 왼쪽 위부터 채움',
		en: 'Arrange all nodes — fill each lane top-left by slug order'
	},
	'board.arrangeMode': { ko: '정렬 모드', en: 'Arrange mode' },
	// 사용자 지적: 툴바 버튼 라벨이 영어 하드코딩이라 한글 로케일에서도 영문.
	'board.snapBtn': { ko: '스냅', en: 'Snap' },
	'board.arrangeToolbarBtn': { ko: '정렬', en: 'Arrange' },
	'board.arrangeModeGroup': { ko: '그룹', en: 'Group' },
	'board.arrangeModeAll': { ko: '전체', en: 'All' },
	'board.fitView': { ko: '화면에 맞추기 (F)', en: 'Fit view (F)' },
	'board.undo': { ko: '실행 취소 (Ctrl+Z)', en: 'Undo (Ctrl+Z)' },
	'board.redo': { ko: '다시 실행 (Ctrl+Shift+Z)', en: 'Redo (Ctrl+Shift+Z)' },
	'board.toolbarExpand': { ko: '도구바 펼치기', en: 'Expand toolbar' },
	'board.toolbarCollapse': {
		ko: '도구바 접기 — 레인 라벨이 가려질 때',
		en: 'Collapse toolbar — when lane labels are hidden'
	},
	'board.toolbarCollapseShort': { ko: '도구바 접기', en: 'Collapse toolbar' },
	'board.colOrder': { ko: '순서', en: 'Order' },
	'board.colLane': { ko: '레인', en: 'Lane' },
	'board.colShow': { ko: '표시', en: 'Show' },
	'board.colHideGroup': { ko: '그룹 숨김', en: 'Hide group' },
	'board.colHideSolo': { ko: '단독 노드 숨김', en: 'Hide solo' },
	'board.moveLeft': { ko: '왼쪽으로', en: 'Move left' },
	'board.moveRight': { ko: '오른쪽으로', en: 'Move right' },
	'board.moveUp': { ko: '위로', en: 'Move up' },
	'board.moveDown': { ko: '아래로', en: 'Move down' },
	'board.laneShowTitle': {
		ko: '레인 표시 (체크 해제 시 레인 전체 숨김)',
		en: 'Show lane (unchecking hides the whole lane)'
	},
	'board.filter': { ko: '필터', en: 'Filter' },
	'board.filterHelp': {
		ko: '매치 안 되는 노드는 보드에서 흐리게 표시됩니다(숨기지 않음). 여기서 바꾼 필터는 리스트와 공유됩니다.',
		en: 'Non-matching nodes are dimmed (not hidden). Filters set here are shared with the list.'
	},
	'board.laneToggle': { ko: '레인 접기/펼치기', en: 'Collapse/expand lane' },
	'board.laneSortCols': { ko: '이 레인 정렬 열 수', en: 'Sort columns for this lane' },
	'board.laneSortRows': { ko: '이 레인 정렬 행 수', en: 'Sort rows for this lane' },
	'board.laneSortMode': { ko: '이 레인 정렬 모드', en: 'Sort mode for this lane' },
	'board.laneArrange': { ko: '이 레인 정렬', en: 'Arrange this lane' },
	'board.laneSettingsCollapse': { ko: '레인 설정 접기', en: 'Collapse lane settings' },
	'board.laneSettingsExpand': { ko: '레인 설정 펼치기', en: 'Expand lane settings' },
	'board.confirmChangeSuffix': { ko: ' 상태로 변경할까요?', en: ' — change status?' },
	'board.confirmChangeCountMid': { ko: '개 퀘스트를 ', en: ' quests → ' },
	'board.urgencyClampPre': { ko: 'urgency 원본값 ', en: 'urgency raw value ' },
	'board.urgencyClampPost': {
		ko: ' 가 범위(1-4) 밖 — clamp 표시 중',
		en: ' is out of range (1-4) — showing clamped'
	},

	// DEV-205 모듈4: 퀘스트 상세 고유 문자열.
	'qd.attachFailed': { ko: '첨부 실패', en: 'Attachment failed' },
	'qd.candidateFailed': { ko: '후보 조회 실패', en: 'Failed to load candidates' },
	'qd.addFailed': { ko: '추가 실패', en: 'Failed to add' },
	'qd.detachFailed': { ko: '분리 실패', en: 'Failed to detach' },
	'qd.deleteFailed': { ko: '삭제 실패', en: 'Failed to delete' },
	'qd.campaignLinkFailed': { ko: 'campaign 연결 실패', en: 'Failed to link campaign' },
	'qd.campaignUnlinkFailed': { ko: 'campaign 연결 해제 실패', en: 'Failed to unlink campaign' },
	'qd.urgencyClampPre': { ko: 'urgency 원본값 ', en: 'urgency raw value ' },
	'qd.urgencyClampPost': {
		ko: ' 가 유효 범위(1-4) 밖 — clamp 표시 중. .guild 파일의 urgency 를 1~4 로 정정하세요.',
		en: ' is out of the valid range (1-4) — showing clamped. Fix urgency to 1-4 in the .guild file.'
	},
	'qd.outOfRange': { ko: '범위 밖', en: 'Out of range' },
	'qd.requiredDue': { ko: '필수 기한', en: 'Required due' },
	'qd.desiredDue': { ko: '희망 기한', en: 'Desired due' },
	'qd.desiredDueHint': { ko: '(정보성)', en: '(informational)' },
	'qd.requiredDueHint': { ko: '(임박 / Overdue 기준)', en: '(basis for imminent / overdue)' },
	'qd.titleLabel': { ko: '제목', en: 'Title' },
	'qd.typeChange': { ko: '타입 변경', en: 'Change type' },
	'qd.typeChangeHint': {
		ko: '(slug 바뀜 — 즉시 적용)',
		en: '(slug changes — applies immediately)'
	},
	'qd.currentType': { ko: '현재 타입', en: 'Current type' },
	'qd.changeToSuffix': { ko: ' 로 변경 — slug 바뀜', en: ' — changes slug' },
	'qd.descLabel': {
		ko: '설명 (Markdown) — 첨부는 드래그&드랍 / Ctrl+V 또는 아래 첨부 섹션',
		en: 'Description (Markdown) — attach via drag & drop / Ctrl+V or the section below'
	},
	'qd.attachUploadFailed': { ko: '첨부 업로드 실패', en: 'Attachment upload failed' },
	'qd.statusChange': { ko: '상태 변경', en: 'Change status' },
	'qd.noDescription': { ko: '설명 없음.', en: 'No description.' },
	'qd.addDescription': { ko: '설명 추가하기', en: 'Add description' },
	'qd.newSub': { ko: '+ 신규', en: '+ New' },
	'qd.assignExisting': { ko: '+ 기존 지정', en: '+ Assign existing' },
	'qd.detachFromParent': { ko: '부모에서 분리', en: 'Detach from parent' },
	'qd.noSubQuests': { ko: '서브퀘스트 없음.', en: 'No sub-quests.' },
	// DEV-279: 빈 섹션을 숨기는 대신 하나의 '연관 추가' 버튼에서 종류를 고른다.
	'qd.addRelation': { ko: '+ 연관 추가', en: '+ Add relation' },
	'qd.addRelationTitle': { ko: '추가할 연관 종류', en: 'Relation to add' },
	// DEV-278: 선행/후속도 신규 생성으로 추가할 수 있게 — 종류별 두 갈래.
	'qd.removePrereq': { ko: '선행 퀘스트 제거', en: 'Remove prerequisite' },
	'qd.removeSuccessor': { ko: '후속 연결 해제', en: 'Unlink successor' },
	'qd.noPrereqs': { ko: '선행 퀘스트 없음.', en: 'No prerequisites.' },
	'qd.addSuccessor': { ko: '후속 퀘스트 추가', en: 'Add successor' },
	'qd.noSuccessors': { ko: '후속 퀘스트 없음.', en: 'No successors.' },
	'qd.noLinkableCampaigns': { ko: '연결 가능한 캠페인이 없습니다', en: 'No linkable campaigns' },
	'qd.selectCampaign': { ko: '캠페인 선택', en: 'Select campaign' },
	'qd.linkBtn': { ko: '+ 연결', en: '+ Link' },
	'qd.unlinkCampaign': { ko: '캠페인 연결 해제', en: 'Unlink campaign' },
	'qd.noLinkedCampaigns': { ko: '연결된 캠페인 없음.', en: 'No linked campaigns.' },
	'qd.loadingCandidates': { ko: '후보 조회 중…', en: 'Loading candidates…' },
	'qd.searchByIdTitle': { ko: 'ID 또는 제목으로 검색', en: 'Search by ID or title' },
	'qd.linkCampaignTitle': { ko: '캠페인 연결', en: 'Link campaign' },
	'qd.campaignSearchPlaceholder': { ko: 'C-NNN 또는 캠페인 제목', en: 'C-NNN or campaign title' },
	'qd.changeTypeTitle': { ko: '타입 변경', en: 'Change type' },
	'qd.changeTypeMsg1': { ko: ' 의 타입을 ', en: ' type will change to ' },
	'qd.changeTypeMsg2': { ko: ' 로 변경합니다.', en: '.' },
	'qd.changeTypeMsg3': { ko: ' 형태의 새 번호가 부여됩니다.', en: '-format number.' },
	'qd.changeTypeWarnPre': { ko: '다른 퀘스트 본문 안에 ', en: 'Mentions of ' },
	'qd.changeTypeWarnPost': {
		ko: ' 를 직접 언급(예 "참조") 한 부분은 자동으로',
		en: ' (e.g. "ref") in other quest bodies are not'
	},
	'qd.unsavedWarnStrong': {
		ko: '저장하지 않은 제목/설명 편집은 사라집니다.',
		en: 'Unsaved title/description edits will be lost.'
	},
	'qd.unsavedWarnRest': { ko: ' 먼저 저장 후 변경을 권장.', en: ' Save first before changing.' },
	'qd.changing': { ko: '변경 중…', en: 'Changing…' },
	'qd.comboSub': {
		ko: '기존 퀘스트를 서브퀘스트로 지정',
		en: 'Assign existing quest as sub-quest'
	},
	'qd.comboPrereq': { ko: '선행 퀘스트 추가', en: 'Add prerequisite' },
	// DEV-339: 상위(부모) 퀘스트 지정.
	'qd.comboParent': { ko: '상위 퀘스트 지정', en: 'Set parent quest' },
	'qd.comboSuccessor': { ko: '후속 퀘스트 추가', en: 'Add successor' },
	'qd.slugChangeSuffix': {
		ko: ' 슬러그(quest_id) 가 바뀌어',
		en: ' The slug (quest_id) will change and'
	},
	'qd.autoBlockNote': {
		ko: '갱신되지 않습니다. 필요하면 검색해서 직접 수정하세요. 부모/자식/선행 관계의 auto-block 메타는',
		en: 'are not updated automatically. Search and edit manually if needed. Parent/child/prerequisite auto-block metadata is updated automatically.'
	},
	'qd.autoUpdated': { ko: '자동 갱신됩니다.', en: '' },
	'qd.immediateNavWarn': {
		ko: '변경 즉시 새 슬러그 페이지로 이동합니다 — ',
		en: 'You will be navigated to the new slug page immediately — '
	},
	'questList.tree': { ko: '트리', en: 'Tree' },
	'questList.list': { ko: '리스트', en: 'List' },

	// DEV-205: 커스텀 타이틀바(DEV-253) 버튼 툴팁 + 메뉴.
	'titlebar.welcome': { ko: '시작 화면', en: 'Welcome' },
	'titlebar.back': { ko: '뒤로', en: 'Back' },
	'titlebar.forward': { ko: '앞으로', en: 'Forward' },
	'titlebar.menu': { ko: '메뉴', en: 'Menu' },
	'titlebar.pin': { ko: '항상 위에 고정', en: 'Pin (always on top)' },
	'titlebar.unpin': { ko: '고정 해제', en: 'Unpin' },
	'titlebar.minimize': { ko: '최소화', en: 'Minimize' },
	'titlebar.maximize': { ko: '최대화', en: 'Maximize' },
	'titlebar.restore': { ko: '이전 크기로 복원', en: 'Restore' },
	'titlebar.close': { ko: '닫기', en: 'Close' },
	'titlebar.search': { ko: '문서 검색', en: 'Search documents' },
	// DEV-276: 최근 본 문서 드롭다운.
	'titlebar.recent': { ko: '최근 본 문서', en: 'Recently viewed' },
	'titlebar.newQuest': { ko: '퀘스트 추가', en: 'New quest' },
	'titlebar.menuCampaigns': { ko: '캠페인', en: 'Campaigns' },
	'titlebar.menuWorklog': { ko: '작업 기록', en: 'Work Log' },
	'titlebar.menuTags': { ko: '태그', en: 'Tags' },

	// DEV-205: 새 퀘스트 모달 (NewQuestModal).
	'nqm.newQuest': { ko: '새 퀘스트', en: 'New Quest' },
	'nqm.newSubQuest': { ko: '새 서브퀘스트', en: 'New Sub-Quest' },
	'nqm.noTypes': { ko: '퀘스트 타입이 없습니다', en: 'No quest types' },
	'nqm.noTypesMsg': {
		ko: 'Quest type (DEV / BUG / REQ 같은 prefix) 이 하나도 정의되어 있지 않아 새 퀘스트를 만들 수 없습니다. 먼저 Admin 페이지에서 type 을 추가하세요.',
		en: 'No quest type (prefix like DEV / BUG / REQ) is defined, so a quest cannot be created. Add a type in Admin first.'
	},
	'nqm.close': { ko: '닫기', en: 'Close' },
	'nqm.noStatuses': { ko: '퀘스트 상태가 없습니다', en: 'No quest statuses' },
	'nqm.goToAdmin': { ko: 'Admin 으로 가기', en: 'Go to Admin' },
	'nqm.noStatusMsg1': {
		ko: 'Quest status 가 하나도 정의되어 있지 않아 새 퀘스트를 만들 수 없습니다. 기본 ',
		en: 'No quest statuses are defined, so a quest cannot be created. Create the default '
	},
	'nqm.noStatusMsg2': {
		ko: ' (게시됨, 회색) 을 만들고 계속할까요? 필요하면 그 뒤 Admin 페이지에서 색 / 이름을 바꾸거나 다른 상태를 추가할 수 있습니다.',
		en: ' (Published, gray) and continue? You can change its color/name or add other statuses later in Admin.'
	},
	'nqm.addingStatus': { ko: '추가 중…', en: 'Adding…' },
	'nqm.addDefaultStatus': {
		ko: "기본 'Open' 추가하고 계속",
		en: "Add default 'Open' and continue"
	},
	'nqm.template': { ko: '템플릿', en: 'Template' },
	'nqm.noTemplate': { ko: '(템플릿 없이)', en: '(no template)' },
	'nqm.type': { ko: '타입', en: 'Type' },
	'nqm.status': { ko: '상태', en: 'Status' },
	'nqm.title': { ko: '제목 *', en: 'Title *' },
	'nqm.titlePlaceholder': { ko: '퀘스트 제목을 입력하세요', en: 'Enter a quest title' },
	'nqm.descOptional': { ko: '설명 (선택)', en: 'Description (optional)' },
	'nqm.descPlaceholder': {
		ko: 'Markdown 형식으로 작성할 수 있습니다',
		en: 'You can write in Markdown'
	},
	'nqm.relationsOptional': { ko: '연관관계 (선택)', en: 'Relations (optional)' },
	'nqm.relationsHint': {
		ko: '생성과 함께 상위·하위·선행·후속 퀘스트를 연결합니다.',
		en: 'Link parent, sub-quests, prerequisites, and successors on creation.'
	},
	'nqm.relationAdd': { ko: '+ 선택', en: '+ Select' },
	'nqm.relationRemove': { ko: '연관 제거', en: 'Remove relation' },
	'nqm.relationPartialFailPre': {
		ko: '퀘스트는 생성됐지만 연관관계 ',
		en: 'The quest was created, but '
	},
	'nqm.relationPartialFailPost': {
		ko: '개를 연결하지 못했습니다. 상세 화면에서 다시 추가해주세요.',
		en: ' relation(s) could not be linked. Add them again from the detail page.'
	},
	'nqm.creating': { ko: '생성 중…', en: 'Creating…' },
	'nqm.create': { ko: '퀘스트 생성', en: 'Create quest' },
	'nqm.saveAsTpl': { ko: '템플릿으로 저장', en: 'Save as template' },
	'nqm.closeSaveTpl': { ko: '템플릿 저장 닫기', en: 'Close template save' },
	'nqm.tplNamePlaceholder': {
		ko: '템플릿 이름 (예: bug-report)',
		en: 'Template name (e.g. bug-report)'
	},
	'nqm.tplNameRequired': { ko: '템플릿 이름을 입력하세요.', en: 'Please enter a template name.' },
	'nqm.tplExistsPre': { ko: "'", en: "'" },
	'nqm.tplExistsPost': {
		ko: "' 이미 있음 — 덮어쓰시겠습니까?",
		en: "' already exists — overwrite?"
	},
	'nqm.titleRequired': { ko: '제목을 입력해주세요.', en: 'Please enter a title.' },
	'nqm.typeRequired': { ko: '타입을 선택해주세요.', en: 'Please select a type.' },
	'nqm.noStatusError': {
		ko: '상태가 없습니다. 먼저 상태를 추가하세요.',
		en: 'No status available. Please add a status first.'
	},

	// DEV-205(2차): 업데이트 확인 알림(UpdateBanner) — 우하단 floating toast.
	'update.uptodate': { ko: '최신 버전입니다.', en: 'You are up to date.' },
	'update.availablePre': { ko: '새 버전 ', en: 'New version ' },
	'update.availablePost': { ko: ' 사용 가능', en: ' available' },
	'update.releaseNotes': { ko: '릴리즈 노트', en: 'Release notes' },
	'update.installBtn': {
		ko: '지금 업데이트 (다운로드 + 재시작)',
		en: 'Update now (download + restart)'
	},
	'update.downloading': { ko: '다운로드 중…', en: 'Downloading…' },
	'update.ready': { ko: '설치 완료 — 재시작 중…', en: 'Install complete — restarting…' },
	'update.error': { ko: '확인 실패', en: 'Check failed' },

	// DEV-205(2차): 작업 기록(worklog) 페이지.
	// REQ-006: 작업 기록 compact 뷰 — 같은 문서 조작을 문서 단위로 묶는다.
	'worklogPage.view.compact': { ko: '문서별', en: 'By document' },
	'worklogPage.view.full': { ko: '전체', en: 'All' },
	'worklogPage.view.compactHint': {
		ko: '같은 문서의 조작을 묶어서 봅니다',
		en: 'Group activities by document'
	},
	'worklogPage.view.fullHint': {
		ko: '모든 조작을 시간순으로 봅니다',
		en: 'Show every activity in time order'
	},
	'worklogPage.group.count': { ko: '건', en: '' },
	'worklogPage.unit.day': { ko: '일', en: 'Day' },
	'worklogPage.unit.week': { ko: '주', en: 'Week' },
	'worklogPage.unit.month': { ko: '월', en: 'Month' },
	'worklogPage.unit.range': { ko: '구간', en: 'Range' },
	'worklogPage.badge.status': { ko: '상태', en: 'Status' },
	'worklogPage.badge.type': { ko: '타입', en: 'Type' },
	'worklogPage.badge.comment': { ko: '댓글', en: 'Comment' },
	'worklogPage.badge.created': { ko: '생성', en: 'Created' },
	'worklogPage.badge.discussion': { ko: '토론', en: 'Discussion' },
	// DEV-288: 규칙·도서관 변경 활동.
	'worklogPage.badge.rule': { ko: '규칙', en: 'Rule' },
	'worklogPage.badge.book': { ko: '문서', en: 'Doc' },
	// DEV-482: 규칙 · 도서관 줄은 무엇을 했는지로 보인다(앞의 종류 칩과 겹치지 않게).
	'worklogPage.docOp.create': { ko: '생성', en: 'Created' },
	'worklogPage.docOp.update': { ko: '수정', en: 'Edited' },
	'worklogPage.docOp.delete': { ko: '삭제', en: 'Deleted' },
	'worklogPage.docOp.rename': { ko: '이름 바꿈', en: 'Renamed' },
	// DEV-482: 캠페인의 "다 끝남" 기록 — 무엇이 다 끝났는지 칩 앞에.
	'worklogPage.flow.quests': { ko: '퀘스트', en: 'Quests' },
	'worklogPage.flow.checklist': { ko: '체크리스트', en: 'Checklist' },
	// DEV-457: 고르기(.seg)의 이름 — 화면 읽기용.
	'worklogPage.unitAria': { ko: '기간 단위', en: 'Period unit' },
	'worklogPage.viewAria': { ko: '표시 방식', en: 'Display' },
	// DEV-481: 필터 — 문서 종류 · 활동 종류 여러 개 고르기. 아무것도 안 고르면 전체.
	'worklogPage.filter.all': { ko: '전체', en: 'All' },
	'worklogPage.filter.docAria': { ko: '문서 종류', en: 'Document type' },
	'worklogPage.filter.actAria': { ko: '활동 종류', en: 'Activity type' },
	'worklogPage.filter.act.status': { ko: '상태 변경', en: 'Status' },
	'worklogPage.filter.act.comment': { ko: '댓글', en: 'Comments' },
	'worklogPage.filter.act.created': { ko: '생성', en: 'Created' },
	'worklogPage.filter.act.discussion': { ko: '토론', en: 'Discussion' },
	'worklogPage.filter.act.doc': { ko: '문서 변경', en: 'Doc changes' },
	'worklogPage.filter.noMatch': {
		ko: '고른 조건에 맞는 활동이 없습니다.',
		en: 'No activity matches the filter.'
	},
	'worklogPage.title': { ko: '작업 기록', en: 'Work Log' },
	'worklogPage.rangeStartAria': { ko: '구간 시작', en: 'Range start' },
	'worklogPage.rangeEndAria': { ko: '구간 끝', en: 'Range end' },
	'worklogPage.prevAria': { ko: '이전', en: 'Previous' },
	'worklogPage.monthSelectAria': { ko: '월 선택', en: 'Select month' },
	'worklogPage.dateSelectAria': { ko: '날짜 선택', en: 'Select date' },
	'worklogPage.nextAria': { ko: '다음', en: 'Next' },
	'worklogPage.today': { ko: '오늘', en: 'Today' },
	'worklogPage.notePre': { ko: '노트 — ', en: 'Note — ' },
	'worklogPage.noteEdit': { ko: '편집', en: 'Edit' },
	'worklogPage.noteWrite': { ko: '작성', en: 'Write' },
	'worklogPage.saving': { ko: '저장…', en: 'Saving…' },
	'worklogPage.save': { ko: '저장', en: 'Save' },
	'worklogPage.cancel': { ko: '취소', en: 'Cancel' },
	'worklogPage.noNotePre': { ko: '노트 없음 — "', en: 'No note — click "' },
	'worklogPage.noNotePost': { ko: '" 으로 남기기.', en: '" to write one.' },
	'worklogPage.notesInRangePre': { ko: '기간 내 노트 ', en: 'Notes in range: ' },
	'worklogPage.notesInRangePost': { ko: '건', en: '' },
	'worklogPage.activitiesPre': { ko: '활동 ', en: 'Activities: ' },
	'worklogPage.activitiesPost': { ko: '건', en: '' },
	'worklogPage.noActivity': { ko: '활동 없음.', en: 'No activity.' },
	'worklogPage.summary.statusChanges': { ko: '상태변경', en: 'status changes' },
	'worklogPage.summary.comments': { ko: '댓글', en: 'comments' },
	'worklogPage.summary.created': { ko: '생성', en: 'created' },
	'worklogPage.summary.discussion': { ko: '토론 전환', en: 'discussion toggles' },
	'worklogPage.summary.docChanges': { ko: '문서 변경', en: 'doc changes' },
	'worklogPage.summary.doneTransitions': { ko: 'done 전환', en: 'done transitions' },

	// DEV-205(2차): TagPills 공용 컴포넌트(규칙/도서관 태그 편집).
	'tagPills.add': { ko: '+ 추가', en: '+ Add' },
	'tagPills.cancel': { ko: '취소', en: 'Cancel' },
	'tagPills.removeTitle': { ko: '태그 제거', en: 'Remove tag' },
	'tagPills.none': { ko: '태그 없음.', en: 'No tags.' },
	'tagPills.newPlaceholder': {
		ko: '새 태그 (공백 구분으로 여러 개)',
		en: 'New tag(s), space-separated'
	},
	'tagPills.newAria': { ko: '새 태그', en: 'New tag' },

	// DEV-205(2차): 퀘스트/캠페인 콤보박스(검색 결과 없음).
	'combobox.questPlaceholder': {
		ko: '퀘스트 검색 (ID 또는 제목)',
		en: 'Search quests (ID or title)'
	},
	'combobox.campaignPlaceholder': {
		ko: '캠페인 검색 (C-NNN 또는 제목)',
		en: 'Search campaigns (C-NNN or title)'
	},
	'combobox.noResults': { ko: '결과 없음', en: 'No results' },

	// DEV-205(2차): 도서관 페이지.
	'library.title': { ko: '도서관', en: 'Library' },
	'library.tagSaveFail': { ko: '태그 저장 실패', en: 'Failed to save tags' },
	'library.titleRequired': { ko: '제목을 입력하세요.', en: 'Please enter a title.' },
	'library.createFail': { ko: '생성 실패', en: 'Creation failed' },
	'library.deleteFail': { ko: '삭제 실패', en: 'Deletion failed' },
	'library.retitleFail': { ko: '제목 변경 실패', en: 'Failed to rename' },
	'library.moveFail': { ko: '이동 실패', en: 'Failed to move' },
	'library.folderNameRequired': {
		ko: '폴더 이름을 입력하세요.',
		en: 'Please enter a folder name.'
	},
	'library.createFolderFail': { ko: '폴더 생성 실패', en: 'Failed to create folder' },
	'library.deleteFolderFail': {
		ko: '폴더 삭제 실패 — 비어 있는지 확인하세요',
		en: 'Failed to delete folder — check that it is empty'
	},
	// DEV-457: 보기 고르기(.seg)의 이름 — 화면 읽기용.
	'library.viewModeAria': { ko: '보기 방식', en: 'View mode' },
	'library.treeView': { ko: '트리 보기', en: 'Tree view' },
	'library.listView': { ko: '목록 보기', en: 'List view' },
	'library.iconView': { ko: '아이콘 보기', en: 'Icon view' },
	'library.newFolder': { ko: '+ 폴더', en: '+ Folder' },
	'library.newDoc': { ko: '+ 신규', en: '+ New' },
	// REQ-012: 검색 팔레트 강화 검색 토글 + 매치 영역 라벨.
	'palette.wideToggle': { ko: '넓게', en: 'Wide' },
	// REQ-040: 팔레트 맨 아래 — 검색어를 들고 검색 페이지로.
	'palette.allResults': {
		ko: "'{q}' 모든 결과 보기 — 검색 페이지",
		en: "See all results for '{q}' — search page"
	},
	'palette.wideToggleTitle': {
		ko: '넓은 검색 — 댓글 / 첨부 이름까지 (서버 조회, 약간 느림)',
		en: 'Wide search — includes comments / attachment names (server query, slightly slower)'
	},
	'search.field.body': { ko: '본문', en: 'body' },
	'search.field.comment': { ko: '댓글', en: 'comment' },
	'search.field.attachment': { ko: '첨부', en: 'attachment' },
	'search.field.memo': { ko: '메모', en: 'memo' },
	// REQ-040: 검색 페이지.
	'search.field.title': { ko: '제목', en: 'title' },
	'search.title': { ko: '문서 검색', en: 'Search documents' },
	'search.placeholder': {
		ko: '퀘스트 · 캠페인 · 도서관 · 규칙의 제목 · 본문 · 댓글 · 첨부 이름',
		en: 'Titles, bodies, comments and attachment names of quests, campaigns, library and rules'
	},
	'search.memo': { ko: '메모 포함', en: 'Include memos' },
	'search.memoHint': {
		ko: '메모는 이 기계에만 있는 개인 기록이라 켤 때만 찾습니다',
		en: 'Memos are personal notes kept on this machine, so they are searched only when this is on'
	},
	'search.tabsAria': { ko: '종류', en: 'Kind' },
	'search.tabAll': { ko: '전체', en: 'All' },
	'search.queryNeedsKind': {
		ko: '쿼리는 종류마다 키가 달라 퀘스트 · 캠페인 · 도서관 · 댓글 탭에서 씁니다',
		en: 'Query keys differ by kind — pick the Quest, Campaign, Library or Comment tab to use a query'
	},
	'search.hint': {
		ko: '찾을 말을 넣으세요 — /정규식/ 도 됩니다. library: · quest: · campaign: · rule: 을 앞에 쓰면 그 종류에서만 찾습니다. 제목에서 맞은 문서가 먼저 나옵니다',
		en: 'Type what to find — /regex/ works too. Start with library: · quest: · campaign: · rule: to search one kind only. Documents with a title match come first'
	},
	'search.loading': { ko: '찾는 중…', en: 'Searching…' },
	'search.empty': { ko: '맞는 문서가 없습니다', en: 'No matching documents' },
	'library.searchPlaceholder': { ko: '제목 · 번호 · 본문 검색', en: 'Search title, number, body' },
	// REQ-011: 도서관 검색 영역 확장. 도서관 문서엔 댓글이 없어 첨부 이름만 대상이다.
	'library.searchAttachments': { ko: '첨부 이름 포함', en: 'Include attachment names' },
	'library.sortAria': { ko: '문서 정렬', en: 'Sort documents' },
	'library.sortTitle': { ko: '정렬 기준', en: 'Sort by' },
	'library.sortDesc': { ko: '내림차순 — 클릭 시 오름차순', en: 'Descending — click for ascending' },
	'library.sortAsc': { ko: '오름차순 — 클릭 시 내림차순', en: 'Ascending — click for descending' },
	'library.sortDirAria': { ko: '정렬 방향', en: 'Sort direction' },
	'library.tagFilterAria': { ko: '태그 필터', en: 'Tag filter' },
	'library.tagFilterOffPre': { ko: '', en: '' },
	'library.tagFilterOffPost': { ko: ' 필터 해제', en: ' filter off' },
	'library.tagFilterOnPost': { ko: ' 필터 추가', en: ' filter on' },
	'library.clearTagFiltersTitle': { ko: '태그 필터 모두 해제', en: 'Clear all tag filters' },
	'library.clearTagFilters': { ko: '전체 해제', en: 'Clear all' },
	'library.upToParent': { ko: '상위 폴더로', en: 'Up to parent folder' },
	'library.deleteCurrentFolder': { ko: '현재 폴더 삭제', en: 'Delete current folder' },
	// BUG-313(admin): 옆의 '현재 폴더 삭제' 와 짝이 맞아야 한다 — 둘 다 **지금 들어와 있는**
	// 폴더를 가리킨다. 그냥 '이름 바꾸기' 면 무엇의 이름인지 알 수 없다.
	'library.renameCurrentFolder': { ko: '현재 폴더 이름 바꾸기', en: 'Rename current folder' },
	'library.newFolderPlaceholder': { ko: '새 폴더 이름', en: 'New folder name' },
	'library.newFolderPathPlaceholder': {
		ko: '새 폴더 경로 (예: 아키텍처/서브)',
		en: 'New folder path (e.g. architecture/sub)'
	},
	'library.create': { ko: '생성', en: 'Create' },
	'library.cancel': { ko: '취소', en: 'Cancel' },
	'library.docTitlePlaceholder': { ko: '문서 제목', en: 'Document title' },
	'library.noSearchResults': { ko: '검색 결과 없음.', en: 'No search results.' },
	'library.emptyFolder': {
		ko: '비어 있음. "+ 신규" 또는 "+ 폴더" 로 만들기.',
		en: 'Empty. Create with "+ New" or "+ Folder".'
	},
	'library.emptyRoot': {
		ko: '문서 없음. "+ 신규" 로 만들기.',
		en: 'No documents. Create with "+ New".'
	},
	'library.topLevel': { ko: '(최상위)', en: '(top level)' },
	'library.pickFirstDoc': {
		ko: '"+ 신규" 로 첫 문서를 만드세요.',
		en: 'Create your first document with "+ New".'
	},
	// BUG-203: 모바일은 목록이 위에 오므로 '좌측에서' 가 맞지 않는다 — 방향을 뺀다.
	'library.pickDocFromList': {
		ko: '목록에서 문서를 선택하세요.',
		en: 'Select a document from the list.'
	},
	'library.backToList': { ko: '목록', en: 'List' },
	// DEV-419: 아이콘 뷰에서 여러 개 고르기.
	'library.pickedCount': { ko: '{n}개 선택됨', en: '{n} selected' },
	'library.pickedClear': { ko: '선택 해제', en: 'Clear' },
	'library.deletePickedTitle': { ko: '고른 항목 삭제', en: 'Delete selected' },
	'library.deletePickedMsg': {
		ko: '고른 {n}개를 지웁니다. 폴더는 비어 있을 때만 지워집니다.',
		en: 'Delete the {n} selected items. Folders are only deleted when empty.'
	},
	// REQ-028: 도서관을 파일 시스템으로 — 폴더 구조 그대로.
	'library.copyOut': { ko: '복사', en: 'Copy' },
	'library.exportOut': { ko: '내보내기', en: 'Export' },
	'library.exportPick': { ko: '내보낼 폴더 고르기', en: 'Choose a folder to export into' },
	'library.exportDone': { ko: '문서 {n}개를 내보냈습니다.', en: 'Exported {n} document(s).' },
	'library.copyDone': {
		ko: '문서 {n}개를 복사했습니다 — 탐색기에서 붙여넣으세요.',
		en: 'Copied {n} document(s) — paste them in your file explorer.'
	},
	'library.editDoc': { ko: '편집', en: 'Edit' },
	'library.writeDoc': { ko: '+ 작성', en: '+ Write' },
	'library.retitle': { ko: '제목 변경', en: 'Rename' },
	'library.moveFolder': { ko: '폴더 이동', en: 'Move folder' },
	'library.delete': { ko: '삭제', en: 'Delete' },
	'library.created': { ko: '생성', en: 'Created' },
	'library.updated': { ko: '변경', en: 'Updated' },
	'library.newTitlePlaceholder': { ko: '새 제목', en: 'New title' },
	'library.change': { ko: '변경', en: 'Change' },
	'library.move': { ko: '이동', en: 'Move' },
	'library.bodyHint': {
		ko: '본문 (Markdown) — 첨부는 드래그&드랍 / Ctrl+V',
		en: 'Body (Markdown) — attach via drag & drop / Ctrl+V'
	},
	'library.attachUploadFail': { ko: '첨부 업로드 실패: ', en: 'Attachment upload failed: ' },
	'library.noBodyYet': { ko: '아직 작성된 본문이 없습니다.', en: 'No content written yet.' },
	'library.writeNow': { ko: '지금 작성', en: 'Write now' },
	'library.deleteDocTitle': { ko: '문서 삭제', en: 'Delete document' },
	'library.deleteDocMessage': {
		ko: '문서를 삭제할까요? (번호는 재사용되지 않습니다)',
		en: 'Delete this document? (the number is never reused)'
	},
	'library.deleteFolderTitle': { ko: '폴더 삭제', en: 'Delete folder' },
	'library.editingMoveTitle': { ko: '편집중 이동', en: 'Leave while editing' },
	'library.editingMoveMessage': {
		ko: '편집 중인 변경 사항이 있습니다. 버리고 이동할까요?',
		en: 'You have unsaved changes. Discard and leave?'
	},
	'library.discardAndMove': { ko: '버리고 이동', en: 'Discard and leave' },
	'library.folderExpand': { ko: '폴더 펼치기', en: 'Expand folder' },
	'library.folderCollapse': { ko: '폴더 접기', en: 'Collapse folder' },
	// DEV-397: 폴더 옮기기·이름 바꾸기.
	'library.folderRenameTitle': { ko: '폴더 이름 바꾸기', en: 'Rename folder' },
	'library.folderRenameSubmit': { ko: '이름 바꾸기', en: 'Rename' },
	'library.moveFolderFail': { ko: '폴더를 옮기지 못했습니다', en: 'Failed to move the folder' },
	'library.folderDeleteTitle': {
		ko: '폴더 삭제 (비어 있을 때만)',
		en: 'Delete folder (only if empty)'
	},
	'library.sort.number': { ko: '번호', en: 'Number' },
	'library.sort.title': { ko: '이름', en: 'Title' },
	'library.sort.updated': { ko: '수정', en: 'Updated' },
	'library.deleteFolderMessagePre': { ko: "폴더 '", en: "Delete folder '" },
	'library.deleteFolderMessagePost': {
		ko: "' 를 삭제할까요? (비어 있어야 삭제 가능)",
		en: "'? (must be empty to delete)"
	},

	// DEV-205(3차): 검색 팔레트(SearchPalette) + 미리보기 팝업.
	'kind.quest': { ko: '퀘스트', en: 'Quest' },
	'kind.campaign': { ko: '캠페인', en: 'Campaign' },
	'kind.rule': { ko: '규칙', en: 'Rule' },
	'kind.book': { ko: '도서관', en: 'Library' },
	'palette.closeAria': { ko: '검색 닫기', en: 'Close search' },
	'palette.dialogAria': { ko: '문서 검색', en: 'Search documents' },
	'palette.scopeOnly': { ko: '만', en: ' only' },
	'palette.placeholder': {
		ko: '검색어 · 범위(rules: · quest: …) · #태그',
		en: 'Search · scope (rules: · quest: …) · #tag'
	},
	// DEV-294: recent 모드 — 같은 팔레트를 최근 본 문서 목록으로 재사용.
	'palette.placeholderRecent': {
		ko: '최근 본 문서 · 입력하면 전체 검색',
		en: 'Recently viewed · type to search everything'
	},
	'palette.noRecent': { ko: '최근 본 문서 없음', en: 'No recently viewed documents' },
	'palette.loading': { ko: '불러오는 중…', en: 'Loading…' },
	'palette.noResults': { ko: '검색 결과 없음', en: 'No results' },
	'palette.preview': { ko: '미리보기', en: 'Preview' },
	'palette.openWindow': { ko: '새 창으로 열기', en: 'Open in new window' },
	'palette.goPage': { ko: '페이지로 이동', en: 'Go to page' },
	'palette.backToListTitle': { ko: '목록으로 (Esc)', en: 'Back to list (Esc)' },
	'palette.backToList': { ko: '목록', en: 'List' },
	'palette.goPageArrow': { ko: '페이지로 이동', en: 'Go to page' },
	'palette.emptyBody': { ko: '_(본문 없음)_', en: '_(no content)_' },
	'palette.previewLoadFail': {
		ko: '_미리보기를 불러오지 못했습니다._',
		en: '_Failed to load preview._'
	},
	'palette.resizeHandle': { ko: '아래로 드래그해 크기 조절', en: 'Drag down to resize' },
	// REQ-015: 도서관 / 규칙의 좌우 폭 조절 핸들.
	'pane.resizeHandle': { ko: '영역 폭 조절', en: 'Resize panel' },
	'pane.resizeHint': {
		ko: '드래그해 폭 조절 · 두 번 클릭하면 기본값 · 방향키로도 조절',
		en: 'Drag to resize · double-click to reset · arrow keys also work'
	},
	// DEV-435: 같은 본문 동시 편집 — 충돌 화면.
	'editConflict.title.text': {
		ko: '다른 곳에서 같은 줄을 고쳤습니다',
		en: 'The same lines were changed elsewhere'
	},
	'editConflict.title.stale': {
		ko: '편집하는 사이 바뀌었습니다',
		en: 'It changed while you were editing'
	},
	'editConflict.title.renamed': {
		ko: '편집하는 사이 번호가 바뀌었습니다',
		en: 'Its ID changed while you were editing'
	},
	'editConflict.title.deleted': {
		ko: '편집하는 사이 삭제되었습니다',
		en: 'It was deleted while you were editing'
	},
	'editConflict.hint': {
		ko: '겹치지 않은 곳은 이미 합쳤습니다. 부딪힌 곳마다 남길 쪽을 고르면 합친 글이 편집기에 들어갑니다 — 확인하고 저장하세요.',
		en: 'Non-overlapping changes are already merged. Pick what to keep for each clash; the merged text goes into the editor — review it and save.'
	},
	'editConflict.current': { ko: '지금 저장된 것', en: 'Saved now' },
	'editConflict.mine': { ko: '내가 쓴 것', en: 'Mine' },
	'editConflict.empty': { ko: '(지움)', en: '(removed)' },
	'editConflict.pick': { ko: '남길 쪽', en: 'Keep' },
	'editConflict.useCurrent': { ko: '지금 것', en: 'Saved' },
	'editConflict.useMine': { ko: '내 것', en: 'Mine' },
	'editConflict.useBoth': { ko: '둘 다', en: 'Both' },
	'editConflict.keepEditing': {
		ko: '닫기 (내 글은 편집기에 그대로)',
		en: 'Close (your text stays in the editor)'
	},
	'editConflict.apply': { ko: '합친 글을 편집기에 넣기', en: 'Put the merged text in the editor' },
	'editConflict.openNew': {
		ko: '{id} 로 열기 (내 글은 클립보드에 복사)',
		en: 'Open {id} (your text is copied to the clipboard)'
	}
};

/** 현재 locale 기준 번역. 누락 키는 ko 원문 그대로(안전한 fallback). */
export function t(key: string, l: Locale): string {
	const entry = DICT[key];
	if (!entry) return key;
	return l === 'en' ? entry.en : entry.ko;
}
