<!--
  BUG-021 fix1: Markdown 본문 렌더링 공유 컴포넌트.

  Quest Detail 과 Campaign Detail 의 본문 프리뷰가 같은 스타일을 쓰도록
  통일. 캠페인 스타일 base (헤더 사이즈 = 브라우저 기본 = 명확히 구분,
  배경 var(--bg)) + Quest 의 확장 (pre / blockquote / table / hr / a) 머지.
-->
<script lang="ts">
	import { Marked } from 'marked';
	// DEV-183: 코드펜스 syntax highlighting — highlight.js (로컬 번들, 외부 통신 없음).
	import { markedHighlight } from 'marked-highlight';
	import hljs from 'highlight.js';
	import DOMPurify, { type Config as PurifyConfig } from 'dompurify';
	import { ALLOWED_URI_REGEXP } from '$lib/utils/link-scheme';
	import { tick } from 'svelte';
	import { get } from 'svelte/store';
	import { commentJump, pageCommentDoc, pageCommentIds } from '$lib/stores/findQuery';
	// DEV-443: 개인 형광펜 — 읽는 화면에서 칠한다. 본문은 안 건드린다.
	import { locale, t } from '$lib/stores/locale';
	import { highlightsOf, editHighlights } from '$lib/stores/highlights';
	import type { Highlight } from '$lib/api/highlights';
	import { collectText, rangeOffsets, offsetOf, findQuote, rangeAt } from '$lib/utils/text-quote';
	import { canPaint, paintRanges, clearRanges } from '$lib/utils/highlight-paint';
	import { planAdd, planErase, coverage, marksAt, type Plan } from '$lib/utils/highlight-plan';
	import { highlightMode } from '$lib/stores/highlightMode';
	import { showToast } from '$lib/stores/toast';
	// DEV-111: mermaid 다이어그램 렌더링 — lazy import (~700KB), 블록 있을 때만.
	// BUG-121: `theme`(ThemeChoice) 대신 `effectiveTheme` 구독 — system 모드에서
	// OS 가 테마를 바꿔도 `theme` 값 자체는 'system' 그대로라 재통지가 안 됨.
	import { effectiveTheme } from '$lib/stores/theme';
	// DEV-140: 본문 cross-link — [[DEV-033]] / [[C-001]] 위키문법을 링크로.
	// DEV-219: [[kind:ID]] 명시 네임스페이스 지원 — resolveCrossLinkToken 이 접두
	// 유무와 무관하게 kind/ref 를 함께 풀어준다.
	import {
		questIndex,
		loadQuestIndex,
		refHref,
		resolveCrossLinkToken,
		// BUG-173: missing 발견 시 쿨다운 1회 재적재(자가 치유).
		refreshIndexForMissing,
		KIND_LABEL,
		type Kind
	} from '$lib/stores/questIndex';

	// BUG-338: `linkPreview` — 크로스링크에 마우스를 올리면 미리보기 팝업을 띄울지. **미리보기
	// 안의 본문**(미리보기 팝업 · 검색 팔레트의 미리보기 칸)은 끈다: 미리보기 안에서 또 미리보기가
	// 겹쳐 뜨면 무엇을 보고 있었는지 잃는다(admin). 링크 자체는 그대로 눌린다.
	//
	// DEV-443: `hlTarget` + `hlPart` 를 주면 **개인 형광펜**을 켠다 — 글을 고르면 [형광펜], 칠한 곳을 누르면
	// [지우기]. 대상은 `quest:DEV-001` · `campaign:C-001` · `rule:{slug}` · `library:BOOK-001`, 부분은
	// `body` · `memo` · `comment:{번호}`. 미리보기 · 검색 결과처럼 안 주는 곳에서는 꺼져 있다.
	let {
		source,
		linkPreview = true,
		hlTarget = undefined,
		hlPart = undefined,
		here = hlTarget
	}: {
		source: string;
		linkPreview?: boolean;
		hlTarget?: string;
		hlPart?: string;
		/** DEV-502: 이 글이 실린 문서(`quest:DEV-001` 모양) — `[[#3]]` 이 가리키는 곳. */
		here?: string;
	} = $props();

	// DEV-256: 크로스링크 호버 미리보기 — 실재하는 링크(a.xlink, missing 제외)에
	// 마우스를 잠시(280ms) 올리면 검색 팔레트식 미리보기 팝업을 앵커 근처에
	// 띄운다. 링크/팝업 둘 다에서 벗어나면 지연(300ms) 후 닫힘 — 링크→팝업으로
	// 마우스를 옮기는 동안 닫히지 않게. 팝업 컴포넌트는 동적 import — 정적
	// 순환 의존(LinkPreviewPopup ↔ MarkdownView) 회피 + 첫 호버 전 비용 0.
	type HoverTarget = {
		kind: Kind;
		id: string;
		slug?: string;
		title: string;
		href: string;
		comment?: string;
		anchorRect: { left: number; right: number; top: number; bottom: number };
	};
	let PopupComp = $state<typeof import('./LinkPreviewPopup.svelte').default | null>(null);
	let hoverTarget = $state<HoverTarget | null>(null);
	let openTimer: ReturnType<typeof setTimeout> | null = null;
	let closeTimer: ReturnType<typeof setTimeout> | null = null;

	function cancelClose() {
		if (closeTimer) {
			clearTimeout(closeTimer);
			closeTimer = null;
		}
	}
	function scheduleClose() {
		cancelClose();
		closeTimer = setTimeout(() => (hoverTarget = null), 300);
	}
	function onContainerOver(e: MouseEvent) {
		if (!linkPreview) return;
		const a = (e.target as HTMLElement).closest?.('a.xlink') as HTMLAnchorElement | null;
		if (!a || !container?.contains(a) || !a.dataset.xkind) return;
		cancelClose();
		if (openTimer) clearTimeout(openTimer);
		openTimer = setTimeout(async () => {
			openTimer = null;
			if (!PopupComp) PopupComp = (await import('./LinkPreviewPopup.svelte')).default;
			const r = a.getBoundingClientRect();
			hoverTarget = {
				kind: a.dataset.xkind as Kind,
				id: a.dataset.xid ?? '',
				slug: a.dataset.xslug,
				title: a.dataset.xtitle ?? '',
				href: a.getAttribute('href') ?? '#',
				comment: a.dataset.xcomment,
				anchorRect: { left: r.left, right: r.right, top: r.top, bottom: r.bottom }
			};
		}, 280);
	}
	function onContainerOut(e: MouseEvent) {
		const a = (e.target as HTMLElement).closest?.('a.xlink');
		if (!a) return;
		if (openTimer) {
			clearTimeout(openTimer);
			openTimer = null;
		}
		if (hoverTarget) scheduleClose();
	}
	// BUG: 팝업이 뜬 채로 팝업의 버튼이 아니라 본문 a.xlink 자체를 클릭해
	// 이동하면(SvelteKit 기본 anchor 인터셉트), onnavigate 경로를 안 타서
	// hoverTarget 이 안 지워지고 팝업이 새 페이지까지 남아있었다. 클릭도
	// 위임으로 잡아 즉시 정리.
	function onContainerClick(e: MouseEvent) {
		onMarkClick(e);
		const a = (e.target as HTMLElement).closest?.('a.xlink') as HTMLAnchorElement | null;
		if (!a || !container?.contains(a) || !a.dataset.xkind) return;
		if (openTimer) {
			clearTimeout(openTimer);
			openTimer = null;
		}
		cancelClose();
		hoverTarget = null;
		// DEV-502: 지금 보는 문서의 댓글이면 페이지를 다시 열지 않고 그 댓글로 간다. 새 탭으로 여는 누름은 그대로.
		if (a.dataset.xcomment && isPageDoc(a) && e.button === 0) {
			if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
			e.preventDefault();
			commentJump.set({ id: Number(a.dataset.xcomment) });
		}
	}
	/** DEV-502: 이 링크의 문서가 지금 페이지의 문서인가. */
	function isPageDoc(a: HTMLAnchorElement): boolean {
		return get(pageCommentDoc) === `${a.dataset.xkind}:${a.dataset.xid}`.toLowerCase();
	}
	$effect(() => () => {
		// 언마운트 시 타이머 정리.
		if (openTimer) clearTimeout(openTimer);
		if (closeTimer) clearTimeout(closeTimer);
	});

	// DEV-183: highlight.js 연동 marked 인스턴스. language-mermaid 는 mermaid 가
	// 따로 렌더 — plaintext 로 하이라이트돼도 innerText 가 보존돼 영향 없음.
	// BUG-387: 본문에 쓸 만한 HTML 태그. 여기 없는 태그(꺾쇠로 감싼 slug · String 같은 글 속 자리표시, 그리고
	// style · script 같은 태그 언급)는 **글자로 보인다** — 예전엔 모르는 태그로 들어가 글자가 사라졌고, style 은 그
	// 뒤 문단을 통째로 CSS 로 삼켜 숨겼다(실제 길드 DEV-183 · DEV-131). 남은 태그도 아래 DOMPurify 가 속성까지 거른다.
	const BODY_TAGS = new Set(
		(
			'a abbr b bdi bdo blockquote br caption cite code col colgroup dd del details dfn div dl dt em figcaption ' +
			'figure h1 h2 h3 h4 h5 h6 hr i img ins kbd li mark ol p picture pre q rp rt ruby s samp small source span ' +
			'strong sub summary sup table tbody td tfoot th thead time tr u ul var video audio wbr center font'
		).split(' ')
	);
	function htmlOrText(raw: string): string {
		// 속성값은 따옴표 안의 `<` · `>` 까지 한 태그로 읽는다 — `srcdoc="<script>…"` 에서 끊기면 앞부분이 태그로 남는다.
		return raw.replace(
			/<(\/?)([a-zA-Z][\w-]*)((?:"[^"]*"|'[^']*'|[^'"<>])*)>/g,
			(tag, _slash, name: string) =>
				BODY_TAGS.has(name.toLowerCase())
					? tag
					: tag.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
		);
	}

	const md = new Marked(
		{ renderer: { html: (token) => htmlOrText(token.text) } },
		markedHighlight({
			emptyLangClass: 'hljs',
			langPrefix: 'hljs language-',
			highlight(code, lang) {
				const language = lang && hljs.getLanguage(lang) ? lang : 'plaintext';
				return hljs.highlight(code, { language }).value;
			}
		})
	);
	// BUG-387: 본문 속 HTML 은 그대로 통과한다(marked) — 남이 쓴 본문이 git · 서버로 들어오므로 **거른다.**
	// DOMPurify 는 허용한 것만 남긴다: 스크립트 · `on…` 속성 · `javascript:` 주소 · iframe · object 등은 지운다.
	// 첨부 동영상(video 태그 · controls · src), 코드 하이라이트의 class, 체크박스, 표, 이미지는 그대로다.
	// 더 막는 것: style 태그와 style 속성 — 스크립트가 없어도 앱 화면을 덮어 꾸밀 수 있다(허용 단추 흉내 등).
	// form 류 — 본문에 입력칸을 만들어 보내게 할 수 있다(체크박스 input 은 marked 가 만든다).
	// DEV-485: 링크 주소는 종류를 가리지 않는다(`vscode://` 등) — 앱 안에서 도는 javascript: · vbscript: · data: 만
	// 지운다. DOMPurify 기본은 http · mailto 등 몇 가지만 남겨 다른 앱으로 가는 링크가 지워졌다.
	const PURIFY: PurifyConfig = {
		FORBID_TAGS: ['style', 'form', 'button', 'textarea', 'select'],
		FORBID_ATTR: ['style'],
		ALLOWED_URI_REGEXP
	};
	let html = $derived(
		DOMPurify.sanitize(md.parse(source ?? '', { async: false }) as string, {
			...PURIFY,
			RETURN_TRUSTED_TYPE: false
		})
	);
	let container: HTMLDivElement | undefined = $state(undefined);

	// 매 effect 실행 시 mermaid 블록 탐지 + 렌더. id 충돌 방지용 counter.
	let renderCounter = 0;

	// DEV-111 fix1: mermaid.render() 는 임시 컨테이너를 body 에 만들어 SVG 를
	// 그리는데, syntax error 시 그 임시 div 에 bomb 아이콘 + "Syntax error in
	// text mermaid version X.Y.Z" 를 그려놓고 throw 한다. 우리 catch 는 throw
	// 만 잡고 댓글 안의 <pre> 만 교체하므로 body 끝의 leftover 가 남아
	// 페이지 최하단에 폭탄이 계속 보임. SPA 라우트 전환에도 사라지지 않아
	// markdown preview 없는 페이지에서도 보였음.
	//
	// 수정:
	//   (A) mermaid.parse(code, { suppressErrors: true }) 로 render 전 검증.
	//       false 면 render 자체를 부르지 않음 — DOM 오염 X.
	//   (B) 안전망: render 실패 시 mermaid 가 만들었을 수 있는 임시 노드를
	//       id 기준으로 직접 제거.
	async function renderMermaidBlocks() {
		if (!container) return;
		const blocks = container.querySelectorAll<HTMLElement>('pre > code.language-mermaid');
		if (blocks.length === 0) return;
		const { default: mermaid } = await import('mermaid');
		const eff = $effectiveTheme;
		mermaid.initialize({
			startOnLoad: false,
			theme: eff === 'dark' ? 'dark' : 'default',
			// BUG-387: strict — 'loose' 는 `click 노드 "javascript:…"` 를 링크로 만들어 누르면 스크립트가 돌았다(본문은
			// 남이 쓴다). strict 는 click 을 끄고 그림 글자 속 HTML 을 글자로 둔다(줄바꿈 br 은 그대로).
			securityLevel: 'strict',
			fontFamily: 'inherit'
		});
		for (const block of Array.from(blocks)) {
			const pre = block.parentElement;
			if (!pre) continue;
			const code = block.innerText;
			const id = `mm-${++renderCounter}-${Math.random().toString(36).slice(2, 8)}`;
			// (A) parse pre-check — syntax error 시 render 안 부름.
			let parseOk: boolean;
			let parseErr: unknown = null;
			try {
				const res = await mermaid.parse(code, { suppressErrors: true });
				parseOk = res !== false;
			} catch (e) {
				// suppressErrors:true 면 throw 안 하지만 방어.
				parseOk = false;
				parseErr = e;
			}
			if (!parseOk) {
				showInlineError(pre, parseErr ?? new Error('syntax error'));
				continue;
			}
			try {
				const { svg } = await mermaid.render(id, code);
				const wrap = document.createElement('div');
				wrap.className = 'mermaid-rendered';
				wrap.innerHTML = svg;
				pre.replaceWith(wrap);
			} catch (e) {
				showInlineError(pre, e);
				// (B) 혹시 모를 leftover 정리. mermaid 가 만드는 임시 컨테이너 후보:
				//   - `<svg id="${id}">` (render 호출 시 전달한 id)
				//   - `<div id="d${id}">` (mermaid v11 의 hidden 임시 div)
				document.getElementById(id)?.remove();
				document.getElementById(`d${id}`)?.remove();
			}
		}
	}

	function showInlineError(pre: HTMLElement, e: unknown) {
		const err = document.createElement('div');
		err.className = 'mermaid-error';
		err.textContent = `mermaid 렌더 실패: ${(e as Error)?.message ?? String(e)}`;
		pre.replaceWith(err);
	}

	// DEV-140: cross-link 판정용 인덱스 — 최초 1회 적재 (실패 무해).
	loadQuestIndex();

	$effect(() => {
		// html / theme / 인덱스 변경 시 재렌더.
		void html;
		void $effectiveTheme;
		void $questIndex;
		tick().then(() => {
			const later = Promise.allSettled([renderMermaidBlocks(), rewriteLocalMedia()]);
			rewriteCrossLinks();
			// DEV-443: 글자가 다 놓인 뒤 칠한다. 다이어그램 · 그림이 늦게 바꾸는 자리가 있어 그 뒤에 한 번 더.
			applyMarks();
			later.then(applyMarks);
		});
	});

	// ── DEV-443: 개인 형광펜 ──────────────────────────────────────────
	const hlOn = $derived(!!hlTarget && !!hlPart && canPaint());
	const paintOwner = Symbol('md-highlights');
	/** 이 글(부분)의 형광펜. */
	let marks = $state<Highlight[]>([]);
	/** 칠한 자리 — 누른 곳이 어느 형광펜인지 가리고(BUG-412) 겹친 것을 합칠 때 쓴다. */
	let placed: { h: Highlight; range: Range; s: number; e: number }[] = [];
	/** 글이 바뀌어 못 찾은 형광펜 — 말없이 버리지 않고 알린다. */
	let missing = $state<Highlight[]>([]);
	/** 글을 고르면 뜨는 [형광펜] 버튼. */
	/** DEV-499: 칠한 글자가 섞였으면 [지우기](고른 부분만), 안 칠한 글자가 섞였으면 [형광펜]. */
	let addAt = $state<{
		x: number;
		y: number;
		s: number;
		e: number;
		canAdd: boolean;
		canErase: boolean;
		/** DEV-500: 화면 오른쪽 위에 고정(`fixed` 방식). */
		fixed?: boolean;
	} | null>(null);
	/** 칠한 곳을 누르면 뜨는 [지우기] — 그 자리에 든 형광펜 모두(예전에 겹쳐 둔 것까지). */
	let removeAt = $state<{ x: number; y: number; ids: string[] } | null>(null);

	$effect(() => {
		if (!hlOn || !hlTarget) {
			marks = [];
			return;
		}
		const part = hlPart;
		return highlightsOf(hlTarget).subscribe((list) => {
			marks = list.filter((h) => h.part === part);
		});
	});
	// 목록이 바뀌면(칠하기 · 지우기 · 처음 받기) 다시 칠한다.
	$effect(() => {
		void marks;
		tick().then(applyMarks);
	});
	$effect(() => () => clearRanges(paintOwner));

	function applyMarks() {
		if (!hlOn || !container) {
			placed = [];
			missing = [];
			clearRanges(paintOwner);
			return;
		}
		const map = collectText(container);
		const found: typeof placed = [];
		const lost: Highlight[] = [];
		for (const h of marks) {
			const at = findQuote(map.text, h);
			const r = at && rangeAt(map, at[0], at[1]);
			if (at && r) found.push({ h, range: r, s: at[0], e: at[1] });
			else lost.push(h);
		}
		placed = found;
		missing = lost;
		paintRanges(
			paintOwner,
			found.map((p) => p.range)
		);
	}

	/** 지금 고른 글이 이 글 안이면 — 글자 위치와, 칠할 것 · 지울 것이 있는지. */
	function selectionPick() {
		const sel = window.getSelection();
		if (!sel || sel.isCollapsed || sel.rangeCount === 0 || !container) return null;
		const range = sel.getRangeAt(0);
		if (!container.contains(range.commonAncestorContainer)) return null;
		const map = collectText(container);
		const at = rangeOffsets(map, range);
		if (!at) return null;
		// BUG-412: 이미 다 칠한 곳이면 [형광펜] 을 띄우지 않는다 — 또 칠하면 겹쳐 쌓였다.
		// DEV-499: 칠한 글자가 섞였으면 [지우기] — 고른 부분만 지운다.
		const cov = coverage(map.text, at[0], at[1], spans());
		if (!cov.unpainted && !cov.painted) return null;
		return { range, s: at[0], e: at[1], canAdd: cov.unpainted, canErase: cov.painted };
	}

	/** DEV-500: 터치로 고른 곳을 누른 때 — 뒤따르는 마우스 흉내 이벤트가 띄운 팝업을 닫지 않게. */
	let touchPickAt = 0;

	/** 고른 글이 이 글 안이면 [형광펜] 을 띄운다(방식에 따라). */
	function onSelectEnd(e?: MouseEvent) {
		if (!hlOn || !container) return;
		// BUG-379: 오른쪽 · 가운데 버튼은 고르기가 아니다 — WebKit 은 우클릭하면 그 단어를 골라 버려서, 이미
		// 칠한 글에 [형광펜] 이 떴다.
		if (e && e.button !== 0) {
			if (e.button !== 2) return;
			if (finishRightDrag(e)) return;
			if ($highlightMode === 'context') {
				const pick = rightPick;
				rightPick = null;
				if (pick) {
					removeAt = null;
					addAt = { ...pick, x: e.clientX, y: e.clientY };
					window.getSelection()?.removeAllRanges();
					const r = container && rangeAt(collectText(container), pick.s, pick.e);
					if (r) window.getSelection()?.addRange(r);
					return;
				}
			}
			onMarkContext(e);
			return;
		}
		// DEV-500: 우클릭 방식 · 우클릭 끌기 방식에서는 왼쪽으로 고르기만 해서는 띄우지 않는다.
		if ($highlightMode === 'context' || $highlightMode === 'rdrag') {
			if (Date.now() - touchPickAt > 800) addAt = null;
			return;
		}
		const fixed = $highlightMode === 'fixed';
		// 마우스를 뗀 직후에는 선택이 아직 안 굳은 브라우저가 있다 — 한 틱 뒤에 본다.
		setTimeout(() => {
			const pick = selectionPick();
			if (!pick) {
				addAt = null;
				return;
			}
			const rects = pick.range.getClientRects();
			const last = rects[rects.length - 1] ?? pick.range.getBoundingClientRect();
			removeAt = null;
			addAt = {
				x: last.right,
				y: last.bottom,
				s: pick.s,
				e: pick.e,
				canAdd: pick.canAdd,
				canErase: pick.canErase,
				fixed
			};
		}, 0);
	}

	/** DEV-500(`context`): 고른 곳 위의 점이면 그 고른 것. 고른 곳 밖이면 `null`. */
	function pickUnder(x: number, y: number) {
		const pick = selectionPick();
		const at = offsetAtPoint(x, y);
		if (!pick || at == null || at < pick.s || at > pick.e) return null;
		return { s: pick.s, e: pick.e, canAdd: pick.canAdd, canErase: pick.canErase };
	}
	/**
	 * DEV-500(`context`): 우클릭을 **누를 때** 고른 곳 위였는지. 맥(WebKit · 크롬)은 우클릭하면 그 단어를 새로
	 * 골라 버려서, 뗄 때 보면 고른 곳 밖을 눌러도 '고른 곳 위' 가 된다.
	 */
	let rightPick: ReturnType<typeof pickUnder> = null;

	function pickAtPoint(x: number, y: number): boolean {
		const pick = pickUnder(x, y);
		if (!pick) return false;
		removeAt = null;
		addAt = { x, y, ...pick };
		return true;
	}

	/** DEV-500(`context`, 터치): 고른 곳을 누르면 팝업 — 누르는 순간 고른 글이 풀리는 기기가 있어 누를 때 본다. */
	function onPointerDown(e: PointerEvent) {
		if (!hlOn || e.pointerType !== 'touch' || $highlightMode !== 'context') return;
		if (pickAtPoint(e.clientX, e.clientY)) touchPickAt = Date.now();
	}

	// ── DEV-500(`rdrag`): 우클릭으로 끌면 바로 칠한다 ──
	let rdrag: { start: number; end: number } | null = null;

	function onMouseDown(e: MouseEvent) {
		if (!hlOn || !container || e.button !== 2) return;
		if ($highlightMode === 'context') {
			rightPick = pickUnder(e.clientX, e.clientY);
			return;
		}
		if ($highlightMode !== 'rdrag') return;
		const at = offsetAtPoint(e.clientX, e.clientY);
		if (at == null) return;
		// WebKit 이 우클릭한 단어를 고르지 않게.
		e.preventDefault();
		rdrag = { start: at, end: at };
		addAt = null;
		removeAt = null;
		document.addEventListener('mousemove', onRightDragMove);
		document.addEventListener('mouseup', onRightDragUp);
	}

	function onRightDragMove(e: MouseEvent) {
		if (!rdrag || !container) return;
		const at = offsetAtPoint(e.clientX, e.clientY);
		if (at == null) return;
		rdrag.end = at;
		// 끄는 동안 어디까지인지 고른 글로 보여 준다.
		const sel = window.getSelection();
		const [a, b] = [Math.min(rdrag.start, at), Math.max(rdrag.start, at)];
		const r = a < b ? rangeAt(collectText(container), a, b) : null;
		sel?.removeAllRanges();
		if (r) sel?.addRange(r);
	}

	/** 글 밖에서 뗐을 때. 글 안에서 떼면 `onSelectEnd` 가 먼저 끝낸다. */
	function onRightDragUp(e: MouseEvent) {
		if (e.button === 2) finishRightDrag(e);
	}

	/** 끌기를 끝낸다 — 끈 것이 있으면 칠하거나(다 칠한 곳이면 지우고) `true`. 제자리 우클릭이면 `false`. */
	function finishRightDrag(e: MouseEvent): boolean {
		if (!rdrag) return false;
		document.removeEventListener('mousemove', onRightDragMove);
		document.removeEventListener('mouseup', onRightDragUp);
		const start = rdrag.start;
		const end = offsetAtPoint(e.clientX, e.clientY) ?? rdrag.end;
		rdrag = null;
		if (start === end || !container) return false;
		window.getSelection()?.removeAllRanges();
		const [a, b] = [Math.min(start, end), Math.max(start, end)];
		const text = collectText(container).text;
		const cov = coverage(text, a, b, spans());
		if (cov.unpainted) void apply(planAdd(text, a, b, spans()));
		else if (cov.painted) void apply(planErase(text, a, b, spans()));
		return true;
	}
	$effect(() => () => {
		document.removeEventListener('mousemove', onRightDragMove);
		document.removeEventListener('mouseup', onRightDragUp);
	});

	/** 칠한 자리 — 글자 위치로. */
	function spans() {
		return placed.map((p) => ({ id: p.h.id, s: p.s, e: p.e }));
	}

	/** 지우고 칠하기를 한 번에 적는다. */
	async function apply(plan: Plan | null) {
		if (!hlTarget || !hlPart) return;
		const part = hlPart;
		try {
			if (plan) {
				await editHighlights(hlTarget, {
					remove: plan.remove,
					add: plan.add.map((q) => ({ part, ...q }))
				});
			}
			window.getSelection()?.removeAllRanges();
		} catch (e) {
			showToast(e instanceof Error ? e.message : t('hl.failed', $locale), 'error');
		}
	}

	async function doAdd() {
		const at = addAt;
		if (!at || !container) return;
		addAt = null;
		// BUG-412: 겹치거나 맞닿은 형광펜은 하나로 합친다 — 옛것을 지우고 합친 것을 칠한다(한 번에).
		await apply(planAdd(collectText(container).text, at.s, at.e, spans()));
	}

	/** DEV-499: 고른 부분만 지운다 — 걸친 형광펜을 지우고 앞뒤 남는 부분을 다시 칠한다(한 번에). */
	async function doErase() {
		const at = addAt;
		if (!at || !container) return;
		addAt = null;
		await apply(planErase(collectText(container).text, at.s, at.e, spans()));
	}

	async function doRemove(ids: string[]) {
		removeAt = null;
		if (!hlTarget || ids.length === 0) return;
		try {
			await editHighlights(hlTarget, { remove: ids, add: [] });
		} catch (e) {
			showToast(e instanceof Error ? e.message : t('hl.failed', $locale), 'error');
		}
	}

	async function removeMissing() {
		await doRemove(missing.map((h) => h.id));
	}

	/** 화면 좌표 → 이 글의 글자 위치. 글 밖이면 `null`. */
	function offsetAtPoint(x: number, y: number): number | null {
		type CaretDoc = Document & {
			caretRangeFromPoint?: (x: number, y: number) => Range | null;
			caretPositionFromPoint?: (
				x: number,
				y: number
			) => { offsetNode: Node; offset: number } | null;
		};
		const doc = document as CaretDoc;
		let node: Node | null = null;
		let offset = 0;
		const r = doc.caretRangeFromPoint?.(x, y);
		if (r) {
			node = r.startContainer;
			offset = r.startOffset;
		} else {
			const p = doc.caretPositionFromPoint?.(x, y);
			if (p) {
				node = p.offsetNode;
				offset = p.offset;
			}
		}
		if (!node || !container || !container.contains(node)) return null;
		return offsetOf(collectText(container), node, offset);
	}

	/** 누른 곳이 칠한 자리면 그 자리의 형광펜들(BUG-412: 예전에 겹쳐 둔 것까지). 없으면 `null`. */
	function markAtPoint(x: number, y: number): string[] | null {
		const at = offsetAtPoint(x, y);
		if (at == null) return null;
		// 글자 사이를 누른 것 — 누른 쪽 글자로 본다(앞 글자 끝이면 그 글자).
		const ids = marksAt(at, spans());
		const ids2 = ids.length ? ids : marksAt(at - 1, spans());
		return ids2.length ? ids2 : null;
	}

	function onMarkClick(e: MouseEvent) {
		if (!hlOn || placed.length === 0) return;
		if (Date.now() - touchPickAt < 800) return; // DEV-500: 고른 곳을 누른 것이다.
		// 링크는 링크로 — 칠한 링크를 눌러도 이동한다.
		if ((e.target as HTMLElement).closest?.('a')) return;
		const sel = window.getSelection();
		if (sel && !sel.isCollapsed) return; // 고르는 중이다.
		const ids = markAtPoint(e.clientX, e.clientY);
		removeAt = ids ? { x: e.clientX, y: e.clientY, ids } : null;
		if (ids) addAt = null;
	}

	/**
	 * BUG-379(admin): 칠한 곳을 **우클릭**하면 [지우기] — 링크도. 링크는 왼쪽 클릭이 이동이라 그 길로는 지울 수
	 * 없었다. 앱은 우클릭 메뉴를 통째로 막아 두므로(`contextmenu` 가 여기까지 안 온다) 버튼을 뗄 때 받는다.
	 * 칠하지 않은 곳의 우클릭은 그대로 둔다.
	 */
	function onMarkContext(e: MouseEvent) {
		if (!hlOn || placed.length === 0) return;
		const ids = markAtPoint(e.clientX, e.clientY);
		if (!ids) return;
		// 우클릭이 고른 단어는 버린다 — 남겨 두면 다음 클릭이 '고르는 중' 으로 읽힌다.
		window.getSelection()?.removeAllRanges();
		addAt = null;
		removeAt = { x: e.clientX, y: e.clientY, ids };
	}
	/** 브라우저로 볼 때는 우클릭 메뉴가 살아 있다 — 칠한 곳에서는 [지우기] 와 겹치지 않게 막는다. */
	function onContextMenu(e: MouseEvent) {
		if (!hlOn) return;
		// DEV-500: 우클릭 끌기 방식은 우클릭이 곧 칠하기다. 우클릭 방식은 고른 곳에서 팝업이 뜬다.
		if ($highlightMode === 'rdrag') return e.preventDefault();
		if ($highlightMode === 'context') {
			const pick = selectionPick();
			const at = offsetAtPoint(e.clientX, e.clientY);
			if (pick && at != null && at >= pick.s && at <= pick.e) return e.preventDefault();
		}
		if (placed.length > 0 && markAtPoint(e.clientX, e.clientY)) e.preventDefault();
	}

	// 바깥을 누르거나, Esc 거나, 화면이 움직이면 띄운 버튼을 닫는다 — 버튼은 화면 좌표에 붙어 있다.
	$effect(() => {
		if (!addAt && !removeAt) return;
		const close = () => {
			addAt = null;
			removeAt = null;
		};
		// DEV-500: 오른쪽 위에 고정한 팝업은 글을 따라가지 않으니 움직여도 그대로 둔다.
		const onScroll = () => {
			if (!addAt?.fixed || removeAt) close();
		};
		const onDown = (e: MouseEvent) => {
			if ((e.target as HTMLElement).closest?.('.hl-pop')) return;
			// 글 안을 다시 누르는 것은 새로 고르거나 누르는 것 — 그쪽 처리가 다시 정한다.
			if (container?.contains(e.target as Node)) return;
			close();
		};
		const onKey = (e: KeyboardEvent) => {
			if (e.key === 'Escape') close();
		};
		document.addEventListener('mousedown', onDown, true);
		document.addEventListener('keydown', onKey);
		window.addEventListener('scroll', onScroll, true);
		window.addEventListener('resize', close);
		return () => {
			document.removeEventListener('mousedown', onDown, true);
			document.removeEventListener('keydown', onKey);
			window.removeEventListener('scroll', onScroll, true);
			window.removeEventListener('resize', close);
		};
	});

	// DEV-140: `[[DEV-033]]` / `[[C-001]]` / `[[규칙slug]]` → 내부 링크.
	// 실재=파랑 / 미존재=빨강.
	//
	// marked 는 `[[...]]` 를 링크로 해석하지 않아 본문에 리터럴 텍스트로 남음.
	// 렌더 후 텍스트 노드만 훑어 토큰을 anchor 로 치환 (code/pre/기존 a 안은 제외).
	// DEV-220(사용자 결정): **명시 `[[..]]` 만 인식** — bare `DEV-033`(대괄호 없음)
	// 자동 링크는 제거(의도치 않은 링크화가 불편). slug 는 한글 등 비ASCII 허용
	// (공백/대괄호 제외 — DEV-173).
	// DEV-219: 접두 `kind:` (quest/q, campaign/c, rules/rule/r, library/lib/book)
	// 를 허용 — 나머지 문자 클래스는 기존과 동일(공백/대괄호 제외).
	// BUG-156: 규칙 slug 는 파일명이라 **공백을 포함할 수 있다**(예: `[[코딩 규칙]]`).
	// 예전 문자 클래스가 `\s` 를 통째로 배제해 띄어쓰기 있는 규칙은 cross-link
	// 자체가 불가능했다. 줄바꿈만 배제(한 줄 안에서만 매칭 — 문단을 가로질러
	// `[[` … `]]` 가 엮이는 오탐 방지)하고 공백/탭은 허용.
	const CROSS_LINK_RE = /\[\[([^[\]\n\r]{1,64})\]\]/g;
	// 별도 non-global tester — /g 의 lastIndex 부작용 없이 acceptNode 에서 검사.
	const CROSS_LINK_TEST = /\[\[[^[\]\n\r]{1,64}\]\]/;
	// quest/campaign 추적번호 형식 (XXX-NNN). 이 형식이 아니면 규칙 slug 로 본다.
	const ID_TOKEN_RE = /^[A-Za-z]{1,}-\d+$/;
	// DEV-219: 접두 없을 때만 쓰는 형태 추정 fallback (미존재 ID 용).
	function guessKindByShape(id: string): 'quest' | 'campaign' | 'rule' | 'book' {
		if (!ID_TOKEN_RE.test(id)) return 'rule';
		if (/^BOOK-\d+$/i.test(id)) return 'book';
		return /^C-\d+$/i.test(id) ? 'campaign' : 'quest';
	}
	// DEV-256에서 발견한 기존 레이스: 첫 렌더 시점에 인덱스가 아직 적재 전이면
	// 링크가 missing(빨강)으로 만들어지는데, 인덱스 적재 후 effect 가 재실행돼도
	// 원본 텍스트 노드는 이미 anchor 로 치환된 뒤라 TreeWalker 가 다시 잡지
	// 못했다 — missing 상태가 영구 고착. anchor 에 원본 토큰(data-xtoken)을
	// 남겨두고, 재실행 시 기존 anchor 들을 다시 resolve 해 갱신한다(reindex 후
	// 존재→미존재 전환도 같은 경로로 반영).
	function applyRefToAnchor(a: HTMLAnchorElement, rawToken: string) {
		const resolved = resolveCrossLinkToken(rawToken, here);
		const { comment } = resolved;
		const rawId = resolved.id;
		const id = rawId.toUpperCase();
		const kind = resolved.kind ?? guessKindByShape(id);
		// DEV-502: 지금 보는 문서는 댓글 번호를 다 안다 — 없는 번호면 없는 링크다. 다른 문서는 문서가 있는지만 본다.
		const noComment =
			comment !== undefined &&
			get(pageCommentDoc) === `${kind}:${id}`.toLowerCase() &&
			!get(pageCommentIds).has(Number(comment));
		const ref = noComment ? null : resolved.ref;
		// BUG-282: **없는 것은 링크가 아니다.** 예전엔 존재 여부와 무관하게 href 를
		// 붙였다 — 빨갛게 칠하고 "존재하지 않는 …" 툴팁까지 띄우면서 누르면
		// 그대로 이동했다(지워진 도서관 문서를 누르면 도서관 페이지로 튕겨
		// 나갔다). 호버 미리보기는 missing 을 제대로 빼고 있었으니 클릭만 빠진
		// 셈이었다.
		//
		// href 를 안 붙이면 브라우저가 링크로 취급하지 않아 클릭도 포커스 이동도
		// 없다. 나중에 인덱스가 채워지면([[BUG-173]]) 이 함수가 다시 불려 href 가
		// 붙는다 — 셀렉터가 `a.xlink` 라 href 유무와 무관하다.
		if (ref) {
			a.href = refHref(id, kind, ref.slug ?? rawId, comment);
		} else {
			a.removeAttribute('href');
		}
		// DEV-173: 규칙 slug 는 소문자가 정체성 — 원문 그대로 표시.
		a.textContent = kind === 'rule' ? (ref?.slug ?? rawId) : id;
		// DEV-502: `[[#3]]` 은 적은 그대로 `#3`, 문서까지 적었으면 `DEV-001#3`.
		if (comment !== undefined) a.textContent = `${rawToken.startsWith('#') ? '' : id}#${comment}`;
		a.className = ref ? 'xlink' : 'xlink missing';
		a.title = ref
			? `${KIND_LABEL[kind]}: ${ref.title}`
			: `존재하지 않는 ${KIND_LABEL[kind]} — ${kind === 'rule' ? rawId : id}`;
		if (comment !== undefined) {
			a.title = ref ? `${a.title} — 댓글 #${comment}` : `존재하지 않는 댓글 — ${a.textContent}`;
			a.dataset.xcomment = comment;
		}
		a.dataset.xtoken = rawToken;
		// DEV-256: 실재 링크만 호버 미리보기 대상 — 팝업이 읽을 메타를
		// data 속성으로 실어둔다(missing 은 보여줄 본문이 없음).
		if (ref) {
			a.dataset.xkind = kind;
			a.dataset.xid = kind === 'rule' ? (ref.slug ?? rawId) : id;
			if (ref.slug) a.dataset.xslug = ref.slug;
			a.dataset.xtitle = ref.title;
		} else {
			delete a.dataset.xkind;
			delete a.dataset.xid;
			delete a.dataset.xslug;
			delete a.dataset.xtitle;
		}
	}
	// DEV-502: 댓글이 읽히거나 달리고 지워지면 댓글 링크의 색만 다시 맞춘다(본문은 다시 그리지 않는다).
	$effect(() => {
		void $pageCommentIds;
		void $pageCommentDoc;
		container?.querySelectorAll<HTMLAnchorElement>('a.xlink[data-xcomment]').forEach((a) => {
			if (a.dataset.xtoken) applyRefToAnchor(a, a.dataset.xtoken);
		});
	});
	function rewriteCrossLinks() {
		if (!container) return;
		// 이미 만들어진 anchor 갱신 — 인덱스 늦은 적재/reindex 반영.
		for (const a of Array.from(container.querySelectorAll<HTMLAnchorElement>('a.xlink'))) {
			if (a.dataset.xtoken) applyRefToAnchor(a, a.dataset.xtoken);
		}
		const walker = document.createTreeWalker(container, NodeFilter.SHOW_TEXT, {
			acceptNode(node) {
				const parent = node.parentElement;
				if (!parent) return NodeFilter.FILTER_REJECT;
				// code / pre / 이미 만든 링크 안은 건너뜀.
				if (parent.closest('code, pre, a')) return NodeFilter.FILTER_REJECT;
				return CROSS_LINK_TEST.test(node.nodeValue ?? '')
					? NodeFilter.FILTER_ACCEPT
					: NodeFilter.FILTER_REJECT;
			}
		});
		const targets: Text[] = [];
		let n: Node | null;
		while ((n = walker.nextNode())) targets.push(n as Text);

		for (const textNode of targets) {
			const text = textNode.nodeValue ?? '';
			CROSS_LINK_RE.lastIndex = 0;
			const frag = document.createDocumentFragment();
			let last = 0;
			let m: RegExpExecArray | null;
			while ((m = CROSS_LINK_RE.exec(text))) {
				const whole = m[0];
				// [[token]] 안 — kind: 접두 있을 수 있음(DEV-219).
				// BUG-156: 공백 허용 이후 `[[ 규칙명 ]]` 처럼 여백을 준 표기도
				// 같은 대상으로 풀리도록 trim (내부 공백은 slug 의 일부라 보존).
				const rawToken = m[1].trim();
				if (!rawToken) {
					// `[[   ]]` 같은 빈 토큰은 링크로 만들지 않고 원문 유지.
					continue;
				}
				if (m.index > last) {
					frag.appendChild(document.createTextNode(text.slice(last, m.index)));
				}
				// 접두가 있었으면 그 kind 를 그대로 신뢰(존재 여부와 무관), 없었고
				// 미존재면 형태로 추정 — 상세는 applyRefToAnchor.
				const a = document.createElement('a');
				applyRefToAnchor(a, rawToken);
				frag.appendChild(a);
				last = m.index + whole.length;
			}
			if (last < text.length) {
				frag.appendChild(document.createTextNode(text.slice(last)));
			}
			textNode.parentNode?.replaceChild(frag, textNode);
		}

		// BUG-173: missing 이 하나라도 남았으면 인덱스를 한 번 다시 받아본다.
		// 인덱스는 세션당 1회 적재라, GUI 를 켜둔 채 CLI/에이전트가 만든 문서를
		// 가리키는 링크는 실재하는데도 계속 빨강이었다. 쿨다운이 있어 매 렌더마다
		// 네트워크를 때리지 않고, 성공 시 $questIndex 변경 → 위 재-resolve 경로로
		// 자동 반영된다(진짜 없는 링크는 그대로 빨강).
		if (container.querySelector('a.xlink.missing')) {
			refreshIndexForMissing();
		}
	}

	// DEV-069: markdown 본문의 로컬 이미지 / 동영상 참조 해석.
	//
	// WebView 는 raw 파일 경로 / file:// 로드를 차단 (frontend origin 이
	// http://tauri.localhost) — `![](attachments/foo.png)` 같은 `.guild/` 상대
	// 참조를 asset URL (Tauri convertFileSrc) / 서버 endpoint (브라우저) 로
	// 재작성. 웹 URL (http/https/data/asset) 은 그대로 통과.
	import { guildFileUrl, decodeRelPath } from '$lib/utils/banner';
	function isExternalSrc(src: string): boolean {
		return /^(https?:|data:|asset:|blob:|\/api\/)/i.test(src) || src.startsWith('//');
	}
	async function rewriteLocalMedia() {
		if (!container) return;
		const targets = container.querySelectorAll<HTMLElement>('img, video, source');
		for (const el of Array.from(targets)) {
			const src = el.getAttribute('src');
			if (!src || isExternalSrc(src) || el.dataset.ogRewritten) continue;
			// 절대 OS 경로 (`C:\...` / `/home/...`) 는 보안상 미지원 — `.guild/`
			// 상대 (attachments/ / assets/) 만. 그 외는 그대로 (깨진 이미지 표시).
			// BUG-263: 목적지를 `<...>` 로 감싸면(공백 있는 파일명) marked 가 src 를
			// 퍼센트 인코딩해 낸다. 아래는 파일 경로로 쓰이므로 먼저 푼다.
			const rel = decodeRelPath(src.replace(/^\.\//, ''));
			if (!rel.startsWith('attachments/') && !rel.startsWith('assets/')) continue;
			try {
				const url = await guildFileUrl(rel);
				el.setAttribute('src', url);
				el.dataset.ogRewritten = '1';
			} catch {
				/* 해석 실패 — 원본 유지 */
			}
		}
	}
</script>

<!-- DEV-256: mouseover/out/click 델리게이션 — 동적 생성되는 a.xlink 에 개별
     리스너를 달 수 없어 컨테이너에서 위임. 키보드 접근성은 링크 자체가 anchor
     라 기본 포커스/이동/Enter 로 이미 제공됨(팝업은 마우스 보조 UI). -->
<!-- svelte-ignore a11y_mouse_events_have_key_events, a11y_no_static_element_interactions -->
<div
	class="md"
	bind:this={container}
	onmouseover={onContainerOver}
	onmouseout={onContainerOut}
	onclick={onContainerClick}
	onmouseup={onSelectEnd}
	onmousedown={onMouseDown}
	onpointerdown={onPointerDown}
	oncontextmenu={onContextMenu}
	onkeyup={(e) => {
		if (e.shiftKey) onSelectEnd();
	}}
>
	<!-- BUG-387: `html` 은 DOMPurify 로 거른 것이다(위). -->
	<!-- eslint-disable-next-line svelte/no-at-html-tags -->
	{@html html}
</div>

{#if hlOn && missing.length > 0}
	<!-- DEV-443: 글이 바뀌어 못 찾은 형광펜 — 말없이 사라지면 칠했던 것을 잃은 줄도 모른다. -->
	<p class="hl-missing" title={missing.map((h) => h.exact).join('\n')}>
		{t('hl.missingPre', $locale)}{missing.length}{t('hl.missingPost', $locale)}
		<button type="button" class="hl-missing-clear" onclick={removeMissing}
			>{t('hl.clearMissing', $locale)}</button
		>
	</p>
{/if}

{#if addAt}
	<!-- 누를 때 고른 글이 풀리지 않게 mousedown 을 막는다. -->
	<!-- svelte-ignore a11y_no_static_element_interactions -->
	<div
		class="hl-pop"
		class:fixed={addAt.fixed}
		style:left={addAt.fixed ? null : `${addAt.x}px`}
		style:top={addAt.fixed ? null : `${addAt.y}px`}
		onmousedown={(e) => e.preventDefault()}
	>
		{#if addAt.canAdd}
			<button type="button" class="hl-pop-btn" onclick={doAdd}>
				<span class="hl-swatch" aria-hidden="true"></span>{t('hl.add', $locale)}
			</button>
		{/if}
		{#if addAt.canErase}
			<button type="button" class="hl-pop-btn" onclick={doErase}>
				{t('hl.remove', $locale)}
			</button>
		{/if}
	</div>
{/if}
{#if removeAt}
	{@const ids = removeAt.ids}
	<div class="hl-pop" style:left="{removeAt.x}px" style:top="{removeAt.y}px">
		<button type="button" class="hl-pop-btn" onclick={() => doRemove(ids)}>
			{t('hl.remove', $locale)}
		</button>
	</div>
{/if}

{#if PopupComp && hoverTarget}
	<PopupComp
		{...hoverTarget}
		onenter={cancelClose}
		onleave={scheduleClose}
		onnavigate={() => (hoverTarget = null)}
	/>
{/if}

<style>
	/* DEV-443: 형광펜 버튼 — 고른 글 끝(또는 누른 곳) 바로 아래에 뜬다. */
	.hl-pop {
		position: fixed;
		z-index: 1150; /* 붙은 입력창(1100) 위, 검색 팔레트(1200) 아래. */
		margin-top: var(--sp-4);
		transform: translateX(-50%);
		/* DEV-499: [형광펜] · [지우기] 가 함께 뜰 때. */
		display: flex;
		gap: var(--sp-4);
	}
	/* DEV-500: 오른쪽 위에 고정 — 머리 띠 바로 아래. */
	.hl-pop.fixed {
		top: calc(var(--nav-h, 3.25rem) + var(--titlebar-h, 0px) + var(--sp-8));
		right: var(--sp-16);
		margin-top: 0;
		transform: none;
	}
	.hl-pop-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--sp-6);
		padding: var(--sp-4) var(--sp-8);
		border: var(--bw) solid var(--border);
		border-radius: var(--r-pill);
		background: var(--bg-elevated);
		color: var(--text);
		box-shadow: var(--shadow-md);
		font-size: var(--fs-sm);
		cursor: pointer;
	}
	.hl-pop-btn:hover {
		background: var(--nav-hover-bg);
	}
	.hl-swatch {
		width: 0.75rem;
		height: 0.75rem;
		border-radius: var(--r-xs);
		background: var(--search-hit-bg);
		border: var(--bw) solid var(--border);
	}
	.hl-missing {
		margin: var(--sp-6) 0 0;
		font-size: var(--fs-xs);
		color: var(--text-muted);
	}
	.hl-missing-clear {
		margin-left: var(--sp-4);
		padding: 0 var(--sp-6);
		border: var(--bw) solid var(--border);
		border-radius: var(--r-sm);
		background: transparent;
		color: var(--text-muted);
		font-size: var(--fs-xs);
		cursor: pointer;
	}
	.hl-missing-clear:hover {
		color: var(--text);
	}
	.md {
		/* BUG-269: 선택 색이 상자를 넘어 창 끝까지 번지던 것(admin 보고).
		   WebKit 전용 증상이다 — 크롬은 정상.

		   WebKit 은 여러 블록에 걸친 선택에서 문단 사이 빈 공간까지 칠하고
		   (selection gap), 그 폭을 **가장 가까운 selection root** 로 잡는다.
		   그 판정은 대략 `문서 루트 / out-of-flow / float / overflow 가
		   visible 이 아님 / flex·grid 아이템 / 테이블 셀` 인데, 이 카드는
		   배경·테두리·패딩만 있어 어디에도 안 걸렸다. 그래서 조상을 타고
		   올라가 결국 `main`(창 전체)이 기준이 됐다.

		   `overflow: hidden` 도 같은 효과지만 택하지 않았다 — 그러면 이 카드가
		   **스크롤 컨테이너**가 되고, `scrollIntoView` 는 가장 가까운 스크롤
		   조상을 움직이므로 찾기([[REQ-018]])와 댓글 딥링크([[BUG-258]])가
		   페이지 대신 카드 안을 스크롤하게 된다. `contain: paint` 는 칠하기만
		   가둔다.

		   자손 중 밖으로 나가야 하는 것은 없다: 넓은 코드블록은 `pre` 가
		   자체 `overflow-x: auto` 로 스크롤하고, 링크 미리보기 팝업은 이
		   상자 **바깥**에 렌더된다. */
		contain: paint;
		background: var(--bg);
		border: var(--bw) solid var(--bg-subtle);
		border-radius: var(--r-md);
		padding: var(--sp-12) var(--sp-16);
		color: var(--text);
		font-size: var(--fs-md);
		line-height: var(--lh-body);
		/* BUG-039: 자식 (긴 링크 / inline code 등) 이 컨테이너 폭을 못 넘게. */
		max-width: 100%;
		overflow-wrap: anywhere;
	}

	/* 헤더 — 캠페인 spirit (브라우저 기본 사이즈로 명확 구분, 컬러만 통일). */
	.md :global(h1),
	.md :global(h2),
	.md :global(h3),
	.md :global(h4),
	.md :global(h5),
	.md :global(h6) {
		color: var(--text-strong);
		margin: 1em 0 0.4em;
	}

	.md :global(p) {
		margin: 0.5em 0;
	}
	.md :global(ul),
	.md :global(ol) {
		padding-left: var(--sp-24);
		margin: 0.4em 0;
	}
	.md :global(input[type='checkbox']) {
		margin-right: var(--sp-6);
	}

	.md :global(code) {
		background: var(--bg-elevated);
		padding: var(--sp-2) var(--sp-4);
		border-radius: var(--r-xs);
	}
	.md :global(pre) {
		background: var(--bg-elevated);
		border: var(--bw) solid var(--bg-subtle);
		border-radius: var(--r-md);
		padding: var(--sp-12) var(--sp-16);
		overflow-x: auto;
	}
	.md :global(pre code) {
		background: none;
		padding: 0;
		color: var(--text);
	}
	/* DEV-183: highlight.js 토큰 매핑 테마 — 고정 hex 대신 테마 토큰을 써서
	   다크/라이트 자동 적응 (컴포넌트 CSS no-hex 정책 준수). */
	.md :global(.hljs-comment),
	.md :global(.hljs-quote) {
		color: var(--text-faint);
		font-style: italic;
	}
	.md :global(.hljs-keyword),
	.md :global(.hljs-selector-tag),
	.md :global(.hljs-literal),
	.md :global(.hljs-section),
	.md :global(.hljs-built_in),
	.md :global(.hljs-type),
	.md :global(.hljs-name),
	.md :global(.hljs-title) {
		color: var(--accent);
	}
	.md :global(.hljs-string),
	.md :global(.hljs-regexp),
	.md :global(.hljs-attr),
	.md :global(.hljs-attribute),
	.md :global(.hljs-addition),
	.md :global(.hljs-symbol) {
		color: var(--success);
	}
	.md :global(.hljs-number),
	.md :global(.hljs-bullet),
	.md :global(.hljs-meta) {
		color: var(--warning);
	}
	.md :global(.hljs-deletion) {
		color: var(--danger);
	}
	.md :global(.hljs-emphasis) {
		font-style: italic;
	}
	.md :global(.hljs-strong) {
		font-weight: var(--fw-bold);
	}
	.md :global(blockquote) {
		border-left: 3px solid var(--border);
		margin: 0.5em 0;
		padding: 0.25em 0.75em;
		color: var(--text-muted);
	}
	/* BUG-039: 긴 URL 이 본문 폭을 넘어 가로 스크롤 발생하던 문제 — anywhere
	   으로 break (`word-break: break-word` 는 deprecated 대안 — 둘 다 적용해서
	   브라우저 지원 폭 확보). */
	.md :global(a) {
		color: var(--accent);
		overflow-wrap: anywhere;
		word-break: break-word;
	}
	/* DEV-140: cross-link 칩 — 인라인 ID 링크. 미존재 ID 는 빨강. */
	.md :global(a.xlink) {
		font-weight: var(--fw-semibold);
		text-decoration: none;
		background: color-mix(in srgb, var(--accent) 12%, transparent);
		border: var(--bw) solid color-mix(in srgb, var(--accent) 30%, transparent);
		border-radius: var(--r-sm);
		padding: 0 var(--sp-4);
		white-space: nowrap;
	}
	.md :global(a.xlink:hover) {
		background: color-mix(in srgb, var(--accent) 22%, transparent);
	}
	.md :global(a.xlink.missing) {
		/* 누를 수 없으므로 손가락 커서를 주지 않는다 — 커서가 "눌린다" 고
		   말하면 클릭이 안 먹는 것이 고장으로 보인다. */
		cursor: default;
		color: var(--danger);
		background: color-mix(in srgb, var(--danger) 12%, transparent);
		border-color: color-mix(in srgb, var(--danger) 35%, transparent);
	}
	.md :global(a.xlink.missing:hover) {
		background: color-mix(in srgb, var(--danger) 20%, transparent);
	}
	.md :global(hr) {
		border: none;
		border-top: var(--bw) solid var(--bg-subtle);
		margin: 1em 0;
	}
	.md :global(table) {
		border-collapse: collapse;
		width: 100%;
		font-size: var(--fs-md);
	}
	.md :global(th),
	.md :global(td) {
		border: var(--bw) solid var(--bg-subtle);
		padding: var(--sp-6) var(--sp-8);
	}
	.md :global(th) {
		background: var(--bg-elevated);
	}
	/* DEV-335/BUG-224: 첨부 이미지·동영상 HDR 표시 제한 — 설정(hdrSettings)이
	   `<html>` 에 쓰는 `--hdr-limit` 를 따라간다. 미지원 브라우저는 프로퍼티
	   자체가 무시됨. 원래 img 만 걸려있었음 — HDR 동영상엔 안 먹힘. */
	.md :global(img) {
		max-width: 100%;
	}
	.md :global(img),
	.md :global(video) {
		dynamic-range-limit: var(--hdr-limit, no-limit);
	}
	/* DEV-111: mermaid 다이어그램 렌더 영역. */
	.md :global(.mermaid-rendered) {
		display: flex;
		justify-content: center;
		padding: var(--sp-8) 0;
		margin: 0.5em 0;
		/* BUG-237: `.md` 는 BUG-039 때문에 `overflow-wrap: anywhere` 를 건다
		   (긴 링크/inline code 가 컨테이너를 넘지 않게). 그런데 mermaid 는 노드·엣지
		   라벨을 `<foreignObject>` 안 HTML 로 그리므로 그 규칙을 **그대로 상속**한다.

		   그 결과 라벨이 **단어 중간에서 강제로 줄바꿈**된다 — 실측 사례:
		   `CSP_UpdateMaintenanceStates` → `CSP_UpdateMaintenanceSt` / `ates`.
		   mermaid 는 끊기지 않은 너비로 상자 크기를 이미 정해놨으므로, 줄이 늘어난
		   텍스트가 상자를 넘쳐 잘려 보인다.

		   다이어그램 안에서는 상속을 끊는다. 라벨은 저자가 `<br/>` 로 준 곳에서만
		   줄바꿈되어야 mermaid 의 측정과 실제 렌더가 일치한다. */
		overflow-wrap: normal;
		word-break: normal;
	}
	.md :global(.mermaid-rendered svg) {
		max-width: 100%;
		height: auto;
	}
	.md :global(.mermaid-error) {
		padding: var(--sp-8) var(--sp-12);
		background: color-mix(in srgb, var(--danger) 12%, transparent);
		border: var(--bw) solid color-mix(in srgb, var(--danger) 40%, transparent);
		border-radius: var(--r-md);
		color: var(--danger);
		font-size: var(--fs-sm);
		font-family: var(--font-mono);
		white-space: pre-wrap;
	}
</style>
