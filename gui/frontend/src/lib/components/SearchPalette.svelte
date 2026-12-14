<!--
  DEV-253: 전 문서 검색 팔레트 (vscode Quick Open 식).

  타이틀바 중앙의 길드 이름 pill 을 누르면 열린다. 길드의 모든 문서
  (퀘스트 / 캠페인 / 규칙 / 도서관)를 제목·식별자·태그로 검색한다.
  `#태그` 로 시작하면 태그 전용 검색.

  결과 선택(Enter / 클릭) 시 페이지 이동 없이 내용 미리보기 팝업을 띄우고,
  거기서 "페이지로 이동" 으로 실제 라우트 이동. 미리보기 본문은 아래
  가장자리 핸들로 세로 크기 조절 가능(기존 OverlayScrollbar 사용).

  검색은 클라이언트 사이드 — 각 타입의 기존 list API 를 병합해 필터.
  본문 미리보기는 선택 시점에 상세 API 로 지연 로드.
-->
<script lang="ts">
	import { looseIncludes } from '$lib/utils/loose-match';
	// DEV-454: 글자 아이콘 대신 SVG.
	import Icon from './Icon.svelte';
	import { onMount, onDestroy } from 'svelte';
	import DocRowActions from './DocRowActions.svelte';
	import HitText from './HitText.svelte';
	import { afterNavigate } from '$app/navigation';
	import { questsApi } from '$lib/api/quests';
	import { campaignsApi } from '$lib/api/campaigns';
	import { rulesApi } from '$lib/api/rules';
	import { libraryApi } from '$lib/api/library';
	// REQ-012: 강화 검색 — 켰을 때만 서버에 묻는다.
	import { searchApi, type SearchHit } from '$lib/api/search';
	import { LatestQuery } from '$lib/utils/enhanced-search';
	// BUG-248: 팔레트가 떠 있는 동안 배경 페이지 스크롤 잠금. 다른 모달들이
	// 이미 쓰는 장치(BUG-199) 인데 팔레트만 빠져 있었다.
	import { modalScrollLock } from '$lib/actions/modal-scroll-lock';
	import { modalFocus } from '$lib/actions/modal-focus';
	// REQ-014: 발췌에서 걸린 부분 표시.
	import { highlightSegments } from '$lib/utils/highlight';
	import MarkdownView from './MarkdownView.svelte';
	// BUG-157: 팔레트의 결과 목록/미리보기 본문도 overlay 스크롤바 —
	// 콤보박스·퀘스트 목록 등 다른 스크롤 영역과 같은 규칙(컨텐츠 폭 0 차지).
	import OverlayScrollbar from './OverlayScrollbar.svelte';
	// 크로스링크(`[[kind:ID]]`)와 동일한 네임스페이스 별칭 — 검색 범위 좁히기.
	import { KIND_ALIASES } from '$lib/stores/questIndex';
	// DEV-255: 결과 열기 방식(미리보기/자식윈도우/페이지이동) 선택 — 공용 헬퍼.
	import { openInWindow, openInPage } from '$lib/utils/open-item';
	import { withFindParam } from '$lib/utils/find-in-page';
	// REQ-040: 팔레트는 빨리 가기 — 찾아보기는 검색 페이지로.
	import { searchPageHref } from '$lib/utils/search-page';
	// DEV-205(3차): i18n — KIND_LABEL(ko 고정) 대신 t() 기반 kindLabel().
	import { locale, t } from '$lib/stores/locale';
	// DEV-294: recent 모드에서 최근 본 문서 순서 소스.
	import { recentDocs } from '$lib/stores/recentDocs';
	// DEV-297: 전체 제목은 네이티브 title 대신 앱 스타일 커스텀 팝업으로.
	import { titlePopup } from '$lib/actions/title-popup';
	import {
		hoverSelect,
		animateSelectionChange,
		isPointerDrivenHover,
		markUserScroll
	} from '$lib/utils/anchor-scroll';

	// DEV-294: `mode='recent'` — 별도 드롭다운을 만들지 않고 이 팔레트를 그대로
	// 재사용해 "최근 본 문서"를 보여준다(폭·행 레이아웃·미리보기·스크롤 전부 공유).
	// 검색어를 입력하는 순간 일반 검색과 동일하게 동작.
	let { onclose, mode = 'search' }: { onclose: () => void; mode?: 'search' | 'recent' } = $props();

	type Kind = 'quest' | 'campaign' | 'rule' | 'book';
	interface Item {
		kind: Kind;
		label: string; // "DEV-253" / "C-001" / rule slug / "BOOK-012"
		title: string;
		tags: string[];
		href: string;
		// 상태 등 짧은 부가 정보 — 언어 토글에 반응하도록 양쪽 언어를 들고
		// 렌더 시점에 고른다(목록은 loadAll 1회 적재라 재계산이 안 됨).
		metaKo: string;
		metaEn: string;
		load: () => Promise<string>; // 미리보기 본문(markdown) 지연 로더
		// DEV-362 후속: slug 칩 색. 퀘스트는 **타입 색**(DEV/BUG/REQ 별로 다름)을
		// 쓴다 — 목록/보드(QuestListItem·QuestBoard)가 이미 quest_id 뱃지에
		// type_color 를 쓰고 있어 팔레트만 다르면 같은 ID 가 화면마다 다른 색이
		// 된다. 타입 개념이 없는 캠페인/규칙/도서관은 undefined → 종류 색 사용.
		color?: string;
	}

	function kindLabel(k: Kind): string {
		return t(`kind.${k}`, $locale);
	}
	function metaOf(it: Item): string {
		return $locale === 'en' ? it.metaEn : it.metaKo;
	}

	let all = $state<Item[]>([]);
	let loading = $state(true);
	let query = $state('');
	let selIndex = $state(0);
	let inputEl = $state<HTMLInputElement | null>(null);
	// DEV-255 버그 수정: 방향키로 선택이 화면 밖으로 나가도 스크롤 안 되던 문제
	// — 선택 행을 scrollIntoView 하기 위한 목록 컨테이너 참조.
	let rowsEl = $state<HTMLDivElement | null>(null);
	// BUG-157: 미리보기 본문도 overlay 스크롤바 대상.
	let previewBodyEl = $state<HTMLDivElement | null>(null);

	// ── REQ-012: 강화된 검색 토글 ──
	//
	// 팔레트는 열릴 때 모든 문서의 **제목·slug·태그만** 받아 메모리에 들고
	// 타이핑하면 그 배열을 즉시 필터한다. 그래서 키 입력마다 서버를 안 거친다.
	// 강화 검색은 댓글 본문까지 봐야 하는데 그 양이 커서(실측 길드: 퀘스트
	// 607개에 댓글 수천 건) 전부 내릴 수 없다 — 켰을 때만 서버에 묻는다.
	//
	// 즉 이 토글은 성능 스위치가 아니라 **상호작용 모델**의 전환이다. 끄면
	// 지금의 즉각 반응이 그대로다.
	const WIDE_KEY = 'openguild.paletteWideSearch';
	function loadWide(): boolean {
		try {
			return localStorage.getItem(WIDE_KEY) === 'true';
		} catch {
			return false;
		}
	}
	let wide = $state(loadWide());
	function toggleWide() {
		wide = !wide;
		try {
			localStorage.setItem(WIDE_KEY, String(wide));
		} catch {
			/* 무시 */
		}
	}
	/**
	 * 강화 검색 결과. **어느 검색어의 결과인지 함께 들고 있는다** — 검색어가
	 * 바뀐 뒤 새 응답이 오기 전까지 옛 결과를 그대로 보여주면, 기다리는 중이
	 * 아니라 틀린 답을 낸 것처럼 보인다. 검색어가 어긋나면 로컬 매치만 쓰고
	 * 진행 표시로 조회 중임을 알린다.
	 *
	 * `hits`: `kind\u0000id` → 어디서 맞았는지. null = 강화 검색 미사용.
	 */
	let wideHits = $state<{ term: string; hits: Map<string, SearchHit> } | null>(null);
	let wideLoading = $state(false);
	const hitKey = (kind: string, id: string) => `${kind}\u0000${id}`;
	// 디바운스 + stale-async 가드는 utils 에 있다(REQ-013 에서 분리, 테스트 8건).
	// 늦게 온 응답이 최신 결과를 덮으면 '수' 의 결과가 '수달' 을 밀어낸다.
	const wideQuery = new LatestQuery<string, SearchHit[]>((q) => searchApi.enhanced(q));

	$effect(() => {
		const term = parsed.term;
		const on = wide;
		if (!on || !term) {
			wideQuery.cancel();
			wideHits = null;
			wideLoading = false;
			return;
		}
		wideLoading = true;
		wideQuery.run(
			term,
			(hits) => {
				wideHits = { term, hits: new Map(hits.map((h) => [hitKey(h.kind, h.id), h])) };
				wideLoading = false;
			},
			() => {
				// 실패하면 로컬 필터만으로 — 아무것도 안 나오는 것보다 낫다.
				wideHits = null;
				wideLoading = false;
			}
		);
	});

	onDestroy(() => wideQuery.cancel());

	// 미리보기 상태.
	let preview = $state<Item | null>(null);
	let previewBody = $state('');
	let previewLoading = $state(false);
	let previewH = $state(220);

	onMount(() => {
		inputEl?.focus();
		void loadAll();
	});

	// DEV-255 회귀 수정(3차): `<svelte:window onclick>` 을 쓰면 컴포넌트 생성
	// 즉시(=같은 tick) 리스너가 등록된다. 그런데 팔레트를 여는 그 클릭(타이틀바
	// 검색 pill) 자체가 아직 window 까지 버블링 중이던 이벤트라, 새로 등록된
	// 리스너가 그 "여는 클릭"에도 반응해 열리자마자 다시 닫혀버렸다("검색
	// 팔레트 안 열림" 재현). setTimeout(0) 지연으로 임시 봉합했었으나 — 왜
	// 동작하는지 불분명한 타이밍 hack이라 근본 원인에 맞는 방식으로 교체.
	//
	// 근본 원인은 이벤트 종류: 한 번의 클릭은 mousedown → mouseup → click
	// 순서로 발생하고 그중 click 이 가장 마지막. "여는 클릭"과 같은 이벤트
	// 종류(click)로 바깥-클릭 감지를 걸면 그 이벤트가 window 까지 버블링되는
	// 도중에 리스너가 새로 붙어 자기 자신을 잡는다. mousedown 으로 감지하면
	// 그 시점엔 이미 "여는 클릭"의 mousedown 이 완전히 끝난 뒤라 새로 등록된
	// 리스너가 되짚어 잡을 이벤트가 없음 — 다음 실제 mousedown 부터만 반응.
	// 지연/타이머 없이 동작 원리로 해결(Radix/Headless UI 등도 outside-press
	// 감지에 pointerdown/mousedown 을 쓰는 이유와 동일).
	//
	// DEV-255 회귀 수정(4차 — "타이틀바 클릭으로 안 닫힘"): Tauri 가 주입하는
	// drag-region 스크립트(tauri src/window/scripts/drag.js)가 titlebar
	// (data-tauri-drag-region) 위 mousedown 에서 `e.stopImmediatePropagation()`
	// 을 호출한다. 그 핸들러는 document(버블)에 붙어 있어, window(버블,
	// document 다음)에 붙인 우리 리스너에는 이벤트가 아예 도달하지 않았음 —
	// 타이틀바 빈 영역 클릭이 팔레트를 못 닫던 진짜 원인. capture 단계는
	// window → document → target 순서로 어떤 핸들러보다도 먼저 실행되고
	// stopImmediatePropagation 의 영향도 받지 않으므로 capture 로 등록한다.
	// (여는 클릭의 mousedown 은 mount 이전에 이미 끝났으므로 capture 여도
	// 자기 자신을 닫는 문제는 재발하지 않음.)
	onMount(() => {
		window.addEventListener('mousedown', onWindowMouseDown, { capture: true });
		return () => window.removeEventListener('mousedown', onWindowMouseDown, { capture: true });
	});

	// DEV-255 후속(사용자 요청): Esc 로 닫기 — 이전엔 입력박스의 onkeydown 에만
	// 걸려 있어 커서가 입력박스 밖(미리보기 스크롤 후 등)이면 Esc 가 안 먹혔다.
	// window 레벨로 옮겨 포커스 위치와 무관하게 동작. 입력박스에 포커스가 있어도
	// 이벤트는 여기까지 버블되므로 단일 경로로 처리(onKey/backdrop 의 기존 Esc
	// 처리는 중복 방지 위해 제거).
	function onWindowKeyDown(e: KeyboardEvent) {
		if (e.key !== 'Escape') return;
		e.preventDefault();
		if (preview) preview = null;
		else onclose();
	}
	onMount(() => {
		window.addEventListener('keydown', onWindowKeyDown);
		return () => window.removeEventListener('keydown', onWindowKeyDown);
	});

	// DEV-255 버그 수정: 방향키 이동 시 선택 행이 보이도록 스크롤.
	// DEV-255 후속(사용자 보고 "스크롤이 이상함"): selIndex 는 마우스 호버
	// (onmouseenter)로도 바뀌는데, 그때마다 scrollIntoView 를 부르면 커서가
	// 목록 위를 지나갈 때마다 스크롤이 강제로 움직여 덜컥거렸다 — 크로스링크
	// 자동완성(QuestCommentsSection, BUG-114)에서 이미 확립한 대로 키보드
	// (↑/↓) 이동일 때만 스크롤하고 마우스 호버는 무시한다.
	let selFromKeyboard = false;
	// DEV-297 수정: 선택된 행은 팝업 대신 **제자리에서 펼쳐** 전체 제목을
	// 보여준다 — 팝업이 위/아래 행을 통째로 가렸다(admin 보고).
	// DEV-359: 호버로 고른 행도 마찬가지다. 예전엔 키보드만 펼치고 호버는
	// 툴팁이었는데, 두 방식이 섞여 오히려 어색했다. 펼친 내용은 흐름을 밀지 않고
	// 겹쳐 그려서, 훑는 동안 목록이 전혀 움직이지 않는다.
	// DEV-359 후속: 펼침/접힘 전환. `$effect.pre` 는 DOM 갱신 **전에** 돌아서
	// 접힌 높이를 잴 수 있다 — 키보드·호버 어느 쪽으로 선택이 옮겨가든 여기서
	// 처리된다. 펼친 내용은 흐름을 밀지 않고 아래로 겹쳐 그려진다.
	let animPrevSel = 0;
	const rowAt = (k: number) => rowsEl?.children[k] as HTMLElement | undefined;
	// 호버 경로는 hoverSelect 가 보정과 함께 직접 애니메이션을 건다. 여기는 그
	// 외의 경로(키보드·필터 리셋)만 맡는다.
	let hoverHandled = false;
	$effect.pre(() => {
		const next = selIndex;
		if (next === animPrevSel) return;
		const prev = animPrevSel;
		animPrevSel = next;
		if (hoverHandled) {
			hoverHandled = false;
			return;
		}
		animateSelectionChange(rowAt(prev), rowAt(next));
	});
	$effect(() => {
		void selIndex;
		if (preview || !rowsEl) return;
		if (!selFromKeyboard) return;
		selFromKeyboard = false;
		const el = rowsEl.children[selIndex] as HTMLElement | undefined;
		// DEV-297 수정: 펼침으로 행 높이가 바뀐 **뒤** 위치를 재계산해야 늘어난
		// 행이 화면 밖으로 밀리지 않는다.
		requestAnimationFrame(() => el?.scrollIntoView({ block: 'nearest' }));
	});

	// DEV-255 버그 수정: 타이틀바(메뉴 버튼 포함)를 눌러도 팔레트가 안 꺼지던
	// 문제 — 기존 backdrop 은 titlebar 영역을 제외(inset: titlebar-h)해서
	// 그 위 클릭이 안 잡혔다. window 레벨로 팔레트 바깥 클릭을 감지해 닫는다.
	function onWindowMouseDown(e: MouseEvent) {
		const target = e.target as HTMLElement;
		if (!target.closest('.palette')) onclose();
	}

	// DEV-255 버그 수정: 팔레트가 열린 채로 뒤로/앞으로가기(타이틀바 버튼·
	// 마우스 사이드버튼·단축키 등 어떤 경로든)가 되면 팔레트가 남아있던 문제
	// — 어떤 이유로든 라우트가 바뀌면 팔레트를 닫는다.
	// DEV-255 회귀 수정: `afterNavigate` 는 "컴포넌트가 mount 될 때도" 한 번
	// 호출된다(SvelteKit 문서: "runs ... when the current component mounts,
	// and also whenever we navigate") — 그 첫 호출(type === 'enter')까지
	// onclose() 를 태워서 팔레트가 열리자마자 닫혀버렸다(검색 팔레트 안 열림
	// 버그). 실제 라우트 전환(mount 이후)만 걸러서 닫는다.
	afterNavigate((nav) => {
		if (nav.type === 'enter') return;
		onclose();
	});

	async function loadAll() {
		loading = true;
		try {
			const [quests, camps, rules, books] = await Promise.all([
				// DEV-277: 최근 갱신순 — 검색 전 첫 화면에 최근 손댄 문서가 위로.
				questsApi.listRecent(true).catch(() => []),
				campaignsApi.list().catch(() => []),
				rulesApi.list().catch(() => ({ entries: [] })),
				libraryApi.list().catch(() => [])
			]);
			const items: Item[] = [];
			for (const q of quests) {
				items.push({
					kind: 'quest',
					label: q.quest_id,
					title: q.title,
					tags: q.tags ?? [],
					// BUG(발견 2026-07-14): 이전엔 q.id(숫자 row id) 사용 — [id] 라우트는
					// getBySlug(quest_id 문자열) 로 조회해 "이동"/"자식창" 모두 빈 화면.
					href: `/quests/${q.quest_id}`,
					metaKo: q.status_name_ko || q.status_name_en,
					metaEn: q.status_name_en || q.status_name_ko,
					color: q.type_color,
					load: async () => (await questsApi.get(q.id)).description ?? ''
				});
			}
			for (const c of camps) {
				items.push({
					kind: 'campaign',
					label: c.campaign_slug,
					title: c.title,
					tags: [],
					href: `/campaigns/${encodeURIComponent(c.campaign_slug)}`,
					metaKo: String(c.status),
					metaEn: String(c.status),
					load: async () => (await campaignsApi.get(c.campaign_slug)).description ?? ''
				});
			}
			for (const r of rules.entries) {
				items.push({
					kind: 'rule',
					// 규칙은 slug 가 곧 식별자 — 별도 제목 없음(중복 표시 방지).
					label: r.slug,
					title: '',
					tags: r.tags ?? [],
					href: `/rules?slug=${encodeURIComponent(r.slug)}`,
					metaKo: '규칙',
					metaEn: 'Rule',
					load: async () => r.content ?? ''
				});
			}
			for (const b of books) {
				items.push({
					kind: 'book',
					label: b.book_id,
					title: b.title,
					tags: b.tags ?? [],
					href: `/library?id=${encodeURIComponent(b.book_id)}`,
					metaKo: '도서관',
					metaEn: 'Library',
					load: async () => (await libraryApi.get(b.book_id)).body ?? ''
				});
			}
			all = items;
		} finally {
			loading = false;
		}
	}

	// 입력을 `namespace:` 접두 + 나머지 검색어로 분리. 크로스링크(`[[kind:ID]]`)와
	// 동일한 별칭 테이블 재사용: quest/q · campaign/c · rule/rules/r · book/library/lib.
	const parsed = $derived.by((): { kind: Kind | null; term: string } => {
		let raw = query.trim();
		const ci = raw.indexOf(':');
		if (ci > 0) {
			const prefix = raw.slice(0, ci).toLowerCase();
			const k = KIND_ALIASES[prefix];
			if (k) return { kind: k, term: raw.slice(ci + 1).trim() };
		}
		return { kind: null, term: raw };
	});

	// 제목 · 번호 · 태그에 칠할 말. `#태그` 검색이면 태그만 칠한다.
	const hitTerm = $derived(parsed.term.startsWith('#') ? '' : parsed.term);
	const tagHitTerm = $derived(parsed.term.startsWith('#') ? parsed.term.slice(1) : parsed.term);

	/** `/…/` 한 토막이면 정규식(대소문자 무시), 아니면 `null`. 못 읽는 정규식은 아무것도 안 맞는 것으로. */
	function asRegex(term: string): RegExp | null {
		if (!(term.length >= 3 && term.startsWith('/') && term.endsWith('/') && !/\s/.test(term)))
			return null;
		try {
			return new RegExp(term.slice(1, -1), 'iu');
		} catch {
			return /$^/;
		}
	}

	// 활성 네임스페이스 범위 — 있으면 그 종류만 검색(범위 칩 표시용).
	const scopeKind = $derived(parsed.kind);

	const filtered = $derived.by(() => {
		const { kind, term } = parsed;
		// DEV-294: recent 모드 + 검색어 없음 → 최근 본 문서만, 최근순.
		if (mode === 'recent' && !term && !kind) {
			const order = new Map($recentDocs.map((d, i) => [d.href, i]));
			return all
				.filter((i) => order.has(i.href))
				.sort((a, b) => (order.get(a.href) ?? 0) - (order.get(b.href) ?? 0));
		}
		const pool = kind ? all.filter((i) => i.kind === kind) : all;
		// 결과 개수 상한 없음 — 단순 행이라 문서가 많아도 렌더 부담 미미, 영역 스크롤.
		if (!term) return pool;
		if (term.startsWith('#')) {
			const tag = term.slice(1).toLowerCase();
			if (!tag) return pool.filter((i) => i.tags.length > 0);
			return pool.filter((i) => i.tags.some((tg) => looseIncludes(tg, tag)));
		}
		const q = term.toLowerCase();
		// REQ-040: `/…/` 는 정규식(강화 검색 · 쿼리와 같다). JS 가 못 읽으면 아무것도 안 맞는다 — 넓게 켜면 서버가 판단한다.
		const re = asRegex(term);
		const has = (s: string) => (re ? re.test(s) : s.toLowerCase().includes(q));
		const local = (i: Item) => has(i.title) || has(i.label) || i.tags.some(has);
		// REQ-012: 강화 검색이 켜져 있으면 서버가 찾아낸 문서를 **합친다**(대체가
		// 아니라). 로컬 매치는 즉시 보이고, 서버 응답이 오면 댓글·첨부에서 맞은
		// 것이 뒤이어 붙는다 — 켠 순간 목록이 비었다가 채워지지 않는다.
		// 이 검색어의 결과일 때만 합친다(옛 검색어의 결과는 쓰지 않는다).
		const hits = wideHits?.term === term ? wideHits.hits : null;
		if (!hits) return pool.filter(local);
		return pool.filter((i) => local(i) || hits.has(hitKey(i.kind, i.label)));
	});

	/**
	 * 강화 검색에서**만** 나온 행 → 어디서 맞았는지. 제목/slug/태그로도 맞는
	 * 행은 이유를 따로 보여줄 필요가 없어 넣지 않는다.
	 */
	const wideWhyByKey = $derived.by(() => {
		const m = new Map<string, SearchHit>();
		if (!wideHits || wideHits.term !== parsed.term) return m;
		const q = parsed.term.toLowerCase();
		for (const it of filtered) {
			const h = wideHits.hits.get(hitKey(it.kind, it.label));
			if (!h) continue;
			const re = asRegex(parsed.term);
			const has = (s: string) => (re ? re.test(s) : s.toLowerCase().includes(q));
			const localMatch = has(it.title) || has(it.label) || it.tags.some(has);
			if (!localMatch) m.set(hitKey(it.kind, it.label), h);
		}
		return m;
	});

	// 필터가 바뀌어 선택 index 가 범위를 벗어나면 리셋.
	$effect(() => {
		if (selIndex >= filtered.length) selIndex = 0;
	});

	async function openPreview(it: Item) {
		preview = it;
		previewLoading = true;
		previewBody = '';
		try {
			previewBody = await it.load();
			if (!previewBody.trim()) previewBody = t('palette.emptyBody', $locale);
		} catch {
			previewBody = t('palette.previewLoadFail', $locale);
		} finally {
			previewLoading = false;
		}
	}

	/**
	 * DEV-467: 본문 · 댓글 등에서만 맞은 문서(강화 검색 — 제목 · 번호 · 태그로는 안 맞은 것)는 열면서
	 * 찾기 바를 그 검색어로 띄운다 → 찾은 곳으로 바로 간다. 제목 등으로 맞은 문서는 그냥 연다.
	 */
	function targetHref(it: Item): string {
		if (!wideWhyByKey.has(hitKey(it.kind, it.label))) return it.href;
		return withFindParam(it.href, parsed.term);
	}

	// DEV-255: 페이지로 이동 — 현재 창 라우팅 + 팔레트 닫기(기존 동작 유지).
	function goItem(it: Item) {
		openInPage(targetHref(it));
		onclose();
	}

	// DEV-255: 항목별 새 창 — 팔레트는 열어둔 채 유지(여러 개 동시에 띄우고
	// 비교하는 사용 흐름 지원, AskUserQuestion 결정).
	function windowItem(it: Item) {
		void openInWindow(targetHref(it), displayName(it));
	}

	// 표시 이름 — 규칙처럼 title 이 비면 label 만(중복/후행 공백 방지).
	function displayName(it: Item): string {
		return it.title ? `${it.label} ${it.title}` : it.label;
	}

	// Esc 는 window 레벨(onWindowKeyDown)에서 단일 처리 — 여기선 목록 탐색만.
	function onKey(e: KeyboardEvent) {
		if (preview) return;
		if (e.key === 'ArrowDown') {
			e.preventDefault();
			selFromKeyboard = true;
			selIndex = Math.min(selIndex + 1, filtered.length - 1);
		} else if (e.key === 'ArrowUp') {
			e.preventDefault();
			selFromKeyboard = true;
			selIndex = Math.max(selIndex - 1, 0);
		} else if (e.key === 'Enter') {
			e.preventDefault();
			const it = filtered[selIndex];
			if (it) void openPreview(it);
		}
	}

	// 미리보기 아래 가장자리 = 세로 크기 조절 핸들.
	function startResize(e: MouseEvent) {
		e.preventDefault();
		const startY = e.clientY;
		const startH = previewH;
		const onMove = (ev: MouseEvent) => {
			previewH = Math.max(90, Math.min(460, startH + (ev.clientY - startY)));
		};
		const onUp = () => {
			window.removeEventListener('mousemove', onMove);
			window.removeEventListener('mouseup', onUp);
			document.body.style.userSelect = '';
		};
		document.body.style.userSelect = 'none';
		window.addEventListener('mousemove', onMove);
		window.addEventListener('mouseup', onUp);
	}
</script>

<!-- DEV-255 버그 수정: 팔레트 바깥(타이틀바 포함) 아무 데나 클릭해도 닫힘.
     리스너(mousedown, 위 onMount)는 여는 클릭과 이벤트 종류가 달라 자기
     자신을 잡지 않음 — 상세 이유는 onMount 주석 참고. -->

<!-- 바깥 클릭으로 닫기. backdrop 은 투명 — 콘텐츠를 어둡게 덮지 않음.
     Esc 는 window 레벨(onWindowKeyDown)에서 단일 처리 — 키보드 접근성은
     그쪽이 담당하므로 backdrop 자체 keydown 은 불필요. -->
<!-- svelte-ignore a11y_click_events_have_key_events -->
<div
	class="backdrop"
	role="button"
	tabindex="-1"
	aria-label={t('palette.closeAria', $locale)}
	onclick={onclose}
	use:modalScrollLock
></div>

<div
	class="modal-box palette"
	role="dialog"
	aria-label={t('palette.dialogAria', $locale)}
	use:modalFocus
>
	{#if !preview}
		<div class="input-wrap">
			{#if scopeKind}
				<span class="scope-chip {scopeKind}"
					>{kindLabel(scopeKind)}{t('palette.scopeOnly', $locale)}</span
				>
			{/if}
			<input
				bind:this={inputEl}
				data-autofocus
				bind:value={query}
				onkeydown={onKey}
				placeholder={t(
					mode === 'recent' ? 'palette.placeholderRecent' : 'palette.placeholder',
					$locale
				)}
				spellcheck="false"
			/>
			<!-- REQ-012: 강화 검색 토글. 입력란 오른쪽 — 켜면 댓글·첨부 이름까지
			     서버가 훑는다(그래서 즉각 반응 대신 약간의 지연이 생긴다). -->
			<button
				class="wide-toggle"
				class:on={wide}
				class:busy={wideLoading}
				onclick={toggleWide}
				aria-pressed={wide}
				title={t('palette.wideToggleTitle', $locale)}
				data-testid="palette-wide-toggle"
			>
				{t('palette.wideToggle', $locale)}
			</button>
		</div>
		<!-- DEV-359: 굴리는 동안에는 펼침이 따라오지 않게 — wheel/touchmove 는
		     사용자 입력에서만 발생하므로 우리 스크롤 보정과 구분된다. -->
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<div class="rows" bind:this={rowsEl} onwheel={markUserScroll} ontouchmove={markUserScroll}>
			{#if loading}
				<div class="empty">{t('palette.loading', $locale)}</div>
			{:else if filtered.length === 0}
				<div class="empty">
					{t(
						mode === 'recent' && !query.trim() ? 'palette.noRecent' : 'palette.noResults',
						$locale
					)}
				</div>
			{:else}
				{#each filtered as it, i (it.kind + it.label)}
					{@const why = wideWhyByKey.get(it.kind + '\u0000' + it.label)}
					<!-- DEV-255: 행 = 라벨(기본 클릭 = 미리보기) + 열기 방식 아이콘 3개(항상 노출). -->
					<!-- svelte-ignore a11y_no_static_element_interactions -->
					<div
						class="row"
						class:sel={i === selIndex}
						class:expanded={i === selIndex}
						class:has-why={!!why}
						onmouseenter={(ev) => {
							// DEV-359: 호버도 펼침. 굴리는 중에 행이 커서 밑을 지나가며 들어오는
							// hover(커서는 가만히 있다)는 무시한다 — 선택이 휠을 따라다니면
							// 걸리는 느낌이 난다.
							if (!isPointerDrivenHover(ev)) return;
							hoverHandled = true;
							hoverSelect({
								scroller: rowsEl,
								prev: rowAt(selIndex),
								next: ev.currentTarget as HTMLElement,
								apply: () => (selIndex = i)
							});
						}}
					>
						<button class="row-main" onclick={() => openPreview(it)}>
							<!-- DEV-362: 종류 칩 + slug 칩을 한 묶음으로. 접힘=가로, 펼침=세로.

							     slug 칩은 **짧은 식별자**(DEV-362 / C-006 / BOOK-001)를 담기
							     위한 것이다. 규칙은 slug 가 곧 이름이라(`title: ''`) 긴
							     kebab-case 가 칩에 들어가고 제목 자리는 비어, 다른 항목들과
							     리듬이 깨졌다. 그런 항목은 칩을 만들지 않고 이름을 제목
							     자리에 그대로 둔다 — 종류 칩("규칙")이 이미 무엇인지 알려준다. -->
							<span class="pills {it.kind}" style:--kind-c={it.color}>
								<span class="ptype {it.kind}">{kindLabel(it.kind)}</span>
								{#if it.title}
									<span class="pill mono xs pslug"><HitText text={it.label} query={hitTerm} /></span
									>
								{/if}
							</span>
							<!-- 제목 · 번호 · 태그에서 맞았어도 어느 글자인지 칠한다(발췌와 같은 노랑). -->
							<span class="ptitle"><HitText text={it.title || it.label} query={hitTerm} /></span>
							{#if it.tags.length}
								<span class="ptags"
									><HitText
										text={it.tags.map((tg) => '#' + tg).join(' ')}
										query={tagHitTerm}
									/></span
								>
							{/if}
							<!-- REQ-012: 제목/slug 에 없는데 나왔다면 왜 나왔는지 — 댓글에서
							     맞았는데 제목만 보여주면 알 수가 없다. -->
							{#if why}
								<span class="pwhy">
									{#each why.matched_in as f (f)}
										<span class="pwhy-f">{t(`search.field.${f}`, $locale)}</span>
									{/each}
									{#if why.excerpt}
										<span class="pwhy-x">
											{#each highlightSegments(why.excerpt, parsed.term) as seg, si (si)}
												{#if seg.hit}<mark>{seg.text}</mark>{:else}{seg.text}{/if}
											{/each}
										</span>
									{/if}
								</span>
							{/if}
						</button>
						<!-- DEV-417: 아이콘·설명·순서를 DocRowActions 한 곳에 뒀다 — 관계 목록·연관
						     문서도 같은 것을 쓴다(한쪽만 고쳐져 갈라지지 않게). -->
						<div class="row-actions">
							<DocRowActions
								onpreview={() => openPreview(it)}
								onwindow={() => windowItem(it)}
								onpage={() => goItem(it)}
							/>
						</div>
					</div>
				{/each}
			{/if}
		</div>
		<!-- BUG-157: native scrollbar 대신 overlay — 목록 폭을 밀지 않는다. -->
		{#if rowsEl}
			<OverlayScrollbar target={rowsEl} />
		{/if}
		<!-- REQ-040: 검색어를 들고 검색 페이지로 — 본문 · 댓글까지, 종류별로 찾아본다. -->
		{#if parsed.term && !parsed.term.startsWith('#')}
			<button
				type="button"
				class="all-results"
				data-testid="palette-all-results"
				onclick={() => {
					openInPage(searchPageHref(parsed.term, parsed.kind));
					onclose();
				}}>{t('palette.allResults', $locale).replace('{q}', parsed.term)}</button
			>
		{/if}
	{:else}
		<div class="dp-head">
			<span class="ptype {preview.kind}">{kindLabel(preview.kind)}</span>
			<span class="dp-title" use:titlePopup={displayName(preview)}>{displayName(preview)}</span>
			<button
				class="dp-x"
				onclick={() => (preview = null)}
				title={t('palette.backToListTitle', $locale)}><Icon name="close" size="1em" /></button
			>
		</div>
		<div class="dp-meta">
			<span>{metaOf(preview)}</span>
			{#if preview.tags.length}
				<span class="tag">{preview.tags.map((tg) => '#' + tg).join(' ')}</span>
			{/if}
		</div>
		<div class="dp-body" bind:this={previewBodyEl} style="height:{previewH}px">
			{#if previewLoading}
				<div class="empty">{t('palette.loading', $locale)}</div>
			{:else}
				<!-- BUG-338: 미리보기 칸 안에서 또 미리보기를 띄우지 않는다. -->
				<MarkdownView
					source={previewBody}
					linkPreview={false}
					here={`${preview.kind}:${preview.label}`}
				/>
			{/if}
		</div>
		{#if previewBodyEl}
			<OverlayScrollbar target={previewBodyEl} />
		{/if}
		<div class="dp-foot">
			<button class="dp-btn" onclick={() => (preview = null)}
				><Icon name="arrow-left" size="1em" /> {t('palette.backToList', $locale)}</button
			>
			<!-- DEV-255: 미리보기에서도 자식윈도우/페이지이동으로 전환 가능. -->
			<button class="dp-btn" onclick={() => preview && windowItem(preview)}
				>{t('palette.openWindow', $locale)}</button
			>
			<button class="dp-btn primary" onclick={() => preview && goItem(preview)}
				>{t('palette.goPageArrow', $locale)} <Icon name="arrow-right" size="1em" /></button
			>
		</div>
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<div
			class="dp-resize"
			onmousedown={startResize}
			title={t('palette.resizeHandle', $locale)}
		></div>
	{/if}
</div>

<style>
	.backdrop {
		position: fixed;
		inset: var(--titlebar-h, 0px) 0 0 0;
		z-index: 1190;
		background: transparent;
		border: none;
		cursor: default;
	}
	.palette {
		position: fixed;
		top: calc(var(--titlebar-h, 32px) + 2px);
		left: 50%;
		transform: translateX(-50%);
		/* BUG-252: rem 이라 UI 배율(root font-size)을 따라간다. 예전엔 560px
		   고정이라, 배율을 올리면 **안의 글자·칩만 커지고 상자는 그대로**여서
		   제목이 잘리고 발췌가 한 줄에 거의 안 들어갔다.
		   35rem = 기본 배율에서 560px — 기존 치수를 그대로 재현한다.

		   vw 상한 62 → 80 (admin 요청). 62vw 는 "넓은 모니터에서 과하게
		   벌어지지 않게" 넣은 값인데, **높은 배율에서도** 걸려서 1400px 창
		   기준 약 1.55배부터 팔레트가 더 안 커졌다(실측: 150% 840px →
		   175% 868px 에서 멈춤). 배율을 올린 사용자는 크게 보려는 것이므로
		   상한을 올린다. 여전히 화면을 다 먹지는 않는다. */
		width: min(35rem, 80vw);
		z-index: 1200;
		overflow: hidden;
	}
	/* DEV-257: 모바일 폭에선 62vw 가 너무 좁음(375px 기준 232px) — 거의 전폭. */
	@media (max-width: 640px) {
		.palette {
			width: calc(100vw - 16px);
		}
	}
	.input-wrap {
		display: flex;
		align-items: center;
		gap: var(--sp-8);
		padding: 0 var(--sp-12);
		background: var(--bg-subtle);
		border-bottom: var(--bw) solid var(--border);
	}
	/* REQ-012: 강화 검색 토글. 범위 칩(.scope-chip)과 같은 치수 언어로. */
	.wide-toggle {
		flex: none;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		padding: var(--sp-2) var(--sp-6);
		border: var(--bw) solid var(--border);
		border-radius: var(--r-sm);
		background: transparent;
		color: var(--text-muted);
		font-size: var(--fs-xs);
		font-weight: var(--fw-semibold);
		cursor: pointer;
	}
	.wide-toggle:hover {
		color: var(--text);
		border-color: var(--text-muted);
	}
	.wide-toggle.on {
		color: var(--accent);
		border-color: color-mix(in srgb, var(--accent) 55%, transparent);
		background: color-mix(in srgb, var(--accent) 14%, transparent);
	}
	/* 조회 중 표시. 예전엔 옆에 회전 원을 뒀는데, 켜고 끌 때 버튼 폭이 흔들리지
	   않게 **자리를 항상 잡아** 두다 보니 46px 버튼에 13px 가 늘 빈 칸이었다 —
	   글자가 왼쪽으로 치우쳐 보였다. 폭을 전혀 건드리지 않는 방식으로 바꾼다:
	   테두리만 은은하게 깜빡인다. */
	.wide-toggle.busy {
		animation: wide-busy 0.9s ease-in-out infinite;
	}
	@keyframes wide-busy {
		50% {
			border-color: var(--accent);
		}
	}
	@media (prefers-reduced-motion: reduce) {
		.wide-toggle.busy {
			animation: none;
			border-color: var(--accent);
		}
	}
	/* 제목/slug 에 없는데 나온 이유 + 발췌. */
	/* 매치 이유 + 발췌는 **언제나 제목 아래 줄**에 온다(접힘·펼침 공통).
	   같은 줄에서 제목과 가로 공간을 다투면 좁은 화면에서 제목이 한 글자 폭까지
	   눌린다 — 아래 `.row.expanded .ptitle` 의 `overflow-wrap: anywhere` 주석
	   참고. 폭 제한으로 막으면 화면 폭에 따라 다시 깨지므로 줄을 나눈다. */
	.pwhy {
		display: flex;
		align-items: baseline;
		gap: var(--sp-4);
		min-width: 0;
		flex-basis: 100%;
		max-width: 100%;
		/* 접힌 높이 추정치(.row.has-why)가 정확하려면 이 줄 높이가 확정돼야 한다. */
		line-height: var(--lh-snug);
	}
	.pwhy-f {
		flex: none;
		padding: 0 var(--sp-4);
		border-radius: var(--r-sm);
		background: color-mix(in srgb, var(--accent) 14%, transparent);
		color: var(--accent);
		font-size: var(--fs-xs);
		font-weight: var(--fw-semibold);
	}
	.pwhy-x mark {
		/* REQ-014: 검색 일치 표시. 기본 mark 의 노란 배경은 다크 테마에서 튀므로
		   테마별 토큰을 쓴다(global.css 의 --search-hit-*). */
		background: var(--search-hit-bg);
		color: var(--search-hit-text);
		border-radius: var(--r-xs);
		padding: 0 0.0625rem;
	}
	.pwhy-x {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		color: var(--text-muted);
		font-size: var(--fs-xs);
	}

	.scope-chip {
		flex: none;
		font-size: var(--fs-xs);
		font-weight: var(--fw-semibold);
		border-radius: var(--r-sm);
		padding: var(--sp-2) var(--sp-6);
		color: var(--accent);
		background: color-mix(in srgb, var(--accent) 14%, transparent);
	}
	.scope-chip.campaign {
		color: var(--hl-pre);
		background: color-mix(in srgb, var(--hl-pre) 14%, transparent);
	}
	.scope-chip.rule {
		color: var(--success);
		background: color-mix(in srgb, var(--success) 14%, transparent);
	}
	.scope-chip.book {
		color: var(--warning);
		background: color-mix(in srgb, var(--warning) 14%, transparent);
	}
	input {
		flex: 1;
		width: 100%;
		padding: var(--sp-8) 0;
		font-size: var(--fs-md);
		border: none;
		outline: none;
		background: transparent;
		color: var(--text-strong);
	}
	input::placeholder {
		color: var(--text-faint);
	}
	.rows {
		/* BUG-252: 세로도 같은 이유로 rem. 21.25rem = 기본 배율에서 340px. */
		max-height: 21.25rem;
		overflow-y: auto;
		/* BUG-248: 목록 끝까지 굴렸을 때 배경으로 이어지지 않게(scroll chaining).
		   배경 잠금과 별개로 필요하다 — 잠금은 페이지 스크롤을 막고, 이건 이
		   스크롤러 밖으로 새는 것을 막는다. */
		overscroll-behavior: contain;
		/* BUG-157: native scrollbar 숨김 — OverlayScrollbar 가 대신 그린다
		   (QuestCombobox 등과 동일 규칙). */
		scrollbar-width: none;
	}
	.rows::-webkit-scrollbar {
		display: none;
	}
	.all-results {
		display: block;
		width: 100%;
		padding: var(--sp-8) var(--sp-16);
		border: none;
		border-top: var(--bw) solid var(--border);
		background: transparent;
		color: var(--accent);
		font-size: var(--fs-sm);
		text-align: left;
		cursor: pointer;
	}
	.all-results:hover {
		background: var(--bg-subtle);
	}
	.empty {
		padding: var(--sp-16);
		text-align: center;
		font-size: var(--fs-sm);
		color: var(--text-faint);
	}
	/* DEV-255: 행 = row-main(라벨, 기본 클릭 = 미리보기) + row-actions(열기 방식
	   아이콘 3개). 이전엔 행 전체가 하나의 <button> 이었으나 중첩 버튼이
	   필요해져 컨테이너를 div 로 변경. */
	.row {
		display: flex;
		align-items: stretch;
		width: 100%;
	}
	.row.sel {
		background: var(--nav-hover-bg);
	}
	.row-main {
		display: flex;
		/* BUG-244: 접힘·펼침 **모두 상자 중앙 정렬**(admin 결정). 보정값 없음. */
		align-items: center;
		/* (참고) DEV-359 는 여기를 `flex-start` 로 두었다 — 당시엔 접힘/펼침이 이 한
		   규칙을 공유해서, `center` 면 제목이 1줄→2줄이 될 때 정렬 기준이 바뀌며
		   칩과 우측 버튼이 튀었다.
		   지금은 펼친 행이 `.row.expanded .row-main` 에서 따로 `center` 를 받으므로
		   **두 상태가 모두 center** 다 — 기준이 바뀌지 않아 그 문제가 없고,
		   접힌 행에서도 요소들이 세로 가운데에 온다. */
		gap: var(--sp-8);
		/* 발췌(.pwhy)가 flex-basis:100% 로 다음 줄에 놓이게 — 다른 항목은 폭이
		   남는 한 첫 줄에 그대로 있다. row-gap 은 두 줄 사이 간격. */
		flex-wrap: wrap;
		row-gap: var(--sp-4);
		flex: 1;
		min-width: 0;
		padding: var(--sp-8) var(--sp-12);
		font-size: var(--fs-md);
		background: transparent;
		border: none;
		cursor: pointer;
		text-align: left;
	}
	.row-actions {
		flex: none;
		display: flex;
		align-items: center;
		gap: var(--sp-2);
		padding: 0 var(--sp-8) 0 0;
	}
	/* DEV-417: 버튼 자체의 모양은 DocRowActions 안에 있다 — 여기서는 자리만 잡는다. */
	.ptype {
		flex: none;
		min-width: 3.6rem;
		text-align: center;
		/* slug 칩과 **같은 글자 크기**. 나란히 놓이는 두 칩이라 크기가 다르면
		   한쪽이 잘못된 것처럼 보인다. 모양(각진 4px)은 일부러 다르게 둔다 —
		   이건 식별자가 아니라 분류 라벨이다. */
		/* BUG-244: 제목(0.85rem)에 비해 너무 작아 읽히지 않는다는 보고 —
		   0.68 → 0.78rem. 상자 높이도 제목 한 줄(line-height 21.76px)에 맞춰
		   20px 로 키워, 칩 가운데와 제목 글자 가운데가 같은 선에 오게 한다. */
		font-size: var(--fs-sm);
		font-weight: var(--fw-semibold);
		border-radius: var(--r-sm);
		/* 나란히 놓이는 칩이라 **상자 높이는** slug 칩과 같아야 한다. 모양(각진
		   4px, sans)은 일부러 다르게 둔다 — 이건 식별자가 아니라 분류 라벨이다. */
		display: inline-flex;
		align-items: center;
		justify-content: center;
		/* BUG-244: 접힌 행에서 우측 액션 버튼과 같은 상자 높이(22px = 1.375rem).
		   UI 크기 조절(DEV-101)을 따라가도록 rem. */
		height: 1.375rem;
		padding: 0 var(--sp-6);
		box-sizing: border-box;
		line-height: var(--lh-tight);
		border: var(--bw) solid transparent;
	}
	/* 타입별 색 — QuestBoard / 문서 톤과 맞춤. */
	/* DEV-362: 종류 칩과 slug 칩 묶음. 접힌 행은 가로로 나란히(한 줄에 눌러
	   담는다), 펼친 행은 세로로 나란히 — 칩이 쌓이면서 제목이 차지할 가로폭도
	   넓어진다. 이 때문에 원래 1줄로 들어가던 항목도 펼치면 높이가 커진다
	   (요청자가 인지한 의도된 부작용). */
	.pills {
		display: flex;
		flex-direction: row;
		/* BUG-244: 두 칩은 높이가 다르다(종류 22px / slug 1.7em) — 서로 가운데를
		   맞춘다. 높이는 각자 유지. */
		align-items: center;
		gap: var(--sp-6);
		flex: none;
	}
	.row.expanded .pills,
	.row:global(.collapsing) .pills {
		flex-direction: column;
		/* 세로로 쌓이면 교차축이 가로가 된다 — 종류 칩과 slug 칩의 폭이 달라
		   왼쪽 정렬이면 들쭉날쭉해 보인다. 서로 가운데를 맞춘다. */
		align-items: center;
	}
	/* DEV-362 후속: slug 칩도 종류 색을 따른다. 색 자체는 `.pills` 에
	   `--kind-c` 로 한 번만 정하고 칩들이 그걸 참조한다 — `.ptype` 의 종류별
	   규칙은 미리보기 헤더에서도 쓰이므로(단독 사용) 건드리지 않는다. */
	.pills.quest {
		--kind-c: var(--accent);
	}
	.pills.campaign {
		--kind-c: var(--hl-pre);
	}
	.pills.rule {
		--kind-c: var(--success);
	}
	.pills.book {
		--kind-c: var(--warning);
	}
	/* slug 는 식별자라 줄바꿈/말줄임 없이 통째로 보여야 한다.
	   배경은 종류 칩(14%)보다 옅은 8% — 같은 색 계열이되 종류 칩이 먼저
	   읽히도록 위계를 남긴다. */
	/* slug 칩은 **보드 노드의 slug 칩**(`QuestBoard` 의 `.node-pill.mono`)과 같은
	   공식을 쓴다. 같은 quest_id 를 보여주는 칩이 화면마다 모양·글꼴이 다르면
	   같은 것으로 안 읽힌다.
	   그쪽 값 그대로: monospace / 10px / 600 / 높이 17px 고정 / radius 9px /
	   배경 16% / 테두리 55% / line-height 1.
	   `height` + `line-height: 1` 이 함께 있어 줄 간격 상속(전역 1.6)에 영향받지
	   않는다 — 높이가 행마다 흔들리지 않는 이유다. */
	/* DEV-364: 모양은 global.css 의 `.pill.mono.xs` 가 정본 — 보드 노드의 slug
	   칩과 같은 공식이다(같은 quest_id 를 보여주는 칩이 화면마다 다르면 같은
	   것으로 안 읽힌다). 여기서 정하는 것은 두 가지뿐이다.

	   - 상자 높이: 나란히 놓이는 `.ptype` 과 **같아야** 한다. 어긋나면 한쪽이
	     잘못된 것처럼 보인다. BUG-244 가 `.ptype` 을 제목 한 줄에 맞춰
	     1.375rem(22px)으로 키우면서 이쪽을 안 따라와 2.4px 어긋나 있었다.
	   - 글자 크기는 일부러 조금 작다 — 식별자는 고정폭이라 같은 크기면 분류
	     라벨보다 넓어 보인다.
	   - 색: 종류/타입 색(`--kind-c`)을 `.pill` 이 읽는 `--c` 로 넘긴다.

	   `.pill.pslug` 로 적는 이유: `--pill-h` 는 `.pill.xs`(0,2,0)도 정하는데
	   `.pslug`(+ Svelte 스코프 클래스)도 0,2,0 이라 **순서로 갈린다**. global.css
	   가 뒤에 오므로 그냥 `.pslug` 로 쓰면 기본값 1.7em 이 이긴다. 실제로 그렇게
	   썼다가 브라우저 실측에서 19.58px 로 안 바뀌는 것을 확인하고 고쳤다. */
	.pill.pslug {
		--pill-fs: 0.72rem;
		--pill-h: 1.375rem;
		--c: var(--kind-c, var(--text-muted));
		flex: none;
	}
	.ptype.quest {
		color: var(--accent);
		background: color-mix(in srgb, var(--accent) 14%, transparent);
	}
	.ptype.campaign {
		color: var(--hl-pre);
		background: color-mix(in srgb, var(--hl-pre) 14%, transparent);
	}
	.ptype.rule {
		color: var(--success);
		background: color-mix(in srgb, var(--success) 14%, transparent);
	}
	.ptype.book {
		color: var(--warning);
		background: color-mix(in srgb, var(--warning) 14%, transparent);
	}
	.ptitle {
		flex: 1;
		color: var(--text);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	/* DEV-297 수정: 키보드로 선택된 행만 말줄임을 풀어 제자리에서 펼친다.
	   행 높이는 내용만큼만 늘고, 선택이 옮겨가면 다시 한 줄. 우측 액션 버튼이
	   따라 내려가지 않도록 정렬만 위로 붙인다. */
	/* DEV-359 후속(반응 속도): 결과가 600행쯤 되면 **매 프레임 목록 전체가 다시
	   레이아웃된다** — 펼침 높이 애니메이션이나 스크롤 보정처럼 프레임마다 도는
	   작업에서 그 비용이 그대로 체감된다(실측: 강제 레이아웃 10회 13.3ms).
	   화면 밖 행은 레이아웃을 건너뛰게 하면 같은 측정이 0.2ms 로 떨어진다.
	   접힌 행은 높이가 일정해서 예상 크기를 정확히 줄 수 있고, 펼쳐지는 행은
	   언제나 화면 안이라 영향이 없다. 미지원 엔진에서는 그냥 무시된다. */
	.row {
		content-visibility: auto;
		/* `auto` 로 두면 마지막 렌더 크기(펼친 높이)를 기억해 화면 밖 행마다 예상
		   높이가 달라지고, 그만큼 스크롤이 흔들린다. 접힌 높이로 고정한다.
		   BUG-244: 값이 실제 접힌 높이와 **정확히** 같아야 한다 — 36px 로 두면
		   실측 36.38px 와 0.38px 어긋나, 행이 화면에 들어오는 순간 추정이 실측으로
		   교체되며 그만큼 움직인다(규칙처럼 펼쳐도 1줄인 항목에서 "잠깐 늘었다
		   줄어드는" 것처럼 보이던 정체). 실제 높이 = 칩(1.375rem) + `.row-main`
		   상하 패딩(0.45rem × 2) = 2.275rem. rem 이라 UI 배율도 따라간다. */
		contain-intrinsic-size: 2.275rem;
	}
	/* REQ-012: 매치 이유·발췌가 붙은 행은 접혀도 **두 줄**이다. 위 추정치를 그대로
	   두면 그 행이 36.4px 로 고정돼 둘째 줄이 잘리고, 화면에 들어오는 순간
	   실측으로 교체되며 스크롤이 튄다 — BUG-244 가 0.38px 로도 잡아낸 그 문제다.
	   값은 같은 방식으로 정확히 계산한다:
	     첫 줄 2.275rem + row-gap 0.2rem + 발췌 줄(0.68rem × line-height 1.25
	     = 0.85rem) = 3.325rem. */
	.row.has-why {
		contain-intrinsic-size: 3.325rem;
	}
	/* DEV-297: 선택된 행은 말줄임을 풀어 제자리에서 펼친다. 우측 액션 버튼이
	   따라 내려가지 않도록 정렬만 위로 붙인다.
	   DEV-359: `.collapsing` 은 접힘 애니메이션 동안만 붙는다 — 펼친 글자 배치를
	   유지한 채 높이만 줄어야 접히는 게 보인다(anchor-scroll.ts 주석 참고). */
	.row.expanded,
	.row:global(.collapsing) {
		/* 펼친 행은 칩·제목·우측 버튼을 **위아래 가운데**로 맞춘다. 접힌 행은
		   여전히 flex-start 다 — DEV-359 가 거기서 `center` 를 뺀 이유(제목이
		   1줄일 때와 2줄일 때 정렬 기준이 달라져 상자 높이가 4px 튀는 문제)는
		   접힌 상태에 해당하고, 접힌 높이는 `contain-intrinsic-size: 36px` 의
		   전제이기도 하다. */
		align-items: center;
		/* content-visibility 는 paint 억제(=클리핑)를 함께 걸어, 펼치는 동안
		   내용이 잘린다. 해당 행에서만 끈다. */
		content-visibility: visible;
	}
	/* BUG-244 후속: 펼친 행도 **가운데 정렬**로 되돌린다(admin).
	   - 제목이 여러 줄이면 그 덩어리가 세로 가운데에 온다.
	   - 접힘/펼침이 같은 정렬을 쓰므로, 규칙처럼 펼쳐도 1줄인 항목은 상자
	     높이가 전혀 안 바뀐다 — 예전엔 정렬이 바뀌며 0.38px 씩 움직여 잠깐
	     늘었다 줄어드는 것처럼 보였다. */
	.row.expanded .row-main,
	.row:global(.collapsing) .row-main {
		align-items: center;
	}
	.row.expanded .ptitle,
	.row:global(.collapsing) .ptitle {
		overflow: visible;
		text-overflow: clip;
		white-space: normal;
		overflow-wrap: anywhere;
	}

	.ptags {
		flex: none;
		font-size: var(--fs-xs);
		color: var(--text-faint);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		max-width: 40%;
	}
	/* ── 미리보기 ── */
	.dp-head {
		display: flex;
		align-items: center;
		gap: var(--sp-8);
		padding: var(--sp-8) var(--sp-12);
		border-bottom: var(--bw) solid var(--border);
	}
	.dp-title {
		flex: 1;
		font-size: var(--fs-md);
		font-weight: var(--fw-semibold);
		color: var(--text-strong);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.dp-x {
		flex: none;
		color: var(--text-muted);
		font-size: var(--fs-sm);
		background: none;
		border: none;
		cursor: pointer;
		padding: var(--sp-4) var(--sp-6);
		border-radius: var(--r-sm);
	}
	.dp-x:hover {
		background: var(--nav-hover-bg);
		color: var(--text);
	}
	.dp-meta {
		display: flex;
		gap: var(--sp-16);
		padding: var(--sp-6) var(--sp-12);
		font-size: var(--fs-xs);
		color: var(--text-muted);
		border-bottom: var(--bw) solid var(--border);
	}
	.dp-meta .tag {
		color: var(--accent);
	}
	.dp-body {
		padding: var(--sp-8) var(--sp-12);
		overflow-y: auto;
		/* BUG-157: 예전 주석은 "global.css 커스텀 스크롤바로 충분"이라 했지만,
		   그건 native scrollbar 를 얇게 칠한 것일 뿐 컨텐츠 폭을 차지한다.
		   다른 스크롤 영역과 같이 OverlayScrollbar 로 통일. */
		scrollbar-width: none;
	}
	.dp-body::-webkit-scrollbar {
		display: none;
	}
	.dp-foot {
		display: flex;
		justify-content: flex-end;
		gap: var(--sp-8);
		padding: var(--sp-8) var(--sp-12);
		border-top: var(--bw) solid var(--border);
	}
	.dp-btn {
		font-size: var(--fs-sm);
		padding: var(--sp-4) var(--sp-12);
		border-radius: var(--r-md);
		border: var(--bw) solid var(--border);
		background: transparent;
		color: var(--text);
		cursor: pointer;
	}
	.dp-btn:hover {
		background: var(--nav-hover-bg);
	}
	.dp-btn.primary {
		background: var(--btn-primary-bg);
		border-color: transparent;
		color: var(--btn-primary-text);
	}
	/* 아래 가장자리 = 세로 크기 조절 핸들. */
	.dp-resize {
		height: 0.4375rem;
		cursor: ns-resize;
		background: var(--bg-subtle);
		border-top: var(--bw) solid var(--border);
		display: flex;
		align-items: center;
		justify-content: center;
	}
	.dp-resize::before {
		content: '';
		width: 2.125rem;
		height: 0.1875rem;
		border-radius: var(--r-xs);
		background: var(--text-faint);
	}
	.dp-resize:hover::before {
		background: var(--text-muted);
	}
</style>
