/**
 * DEV-140 / DEV-171: <textarea> 용 cross-link 자동완성 보조.
 *
 * 댓글 편집기는 CodeMirror 가 아니라 <textarea> 라 editor-links.ts 의 autocomplete
 * 가 안 먹는다. 여기서는 (1) 커서 직전 `XXX-NNN` 토큰의 prefix 로 실재 ID 후보
 * 목록을 만드는 순수 함수, (2) 토큰을 `[[ID]]` 로 치환하는 헬퍼, (3) textarea 안
 * caret 의 픽셀 좌표(mirror-div) 를 제공한다. 제안 팝업 UI 는 호출 측이 렌더.
 */
import {
	KIND_ALIASES,
	KIND_NAMESPACE,
	KIND_LABEL,
	parseCrossLinkToken,
	type IndexedRef,
	type Kind
} from '$lib/stores/questIndex';
import type { CommentEntry } from '$lib/api/comments';
import { wikiRank, byRankThenId } from './wiki-rank';

/** DEV-173: `[[` 바로 안(아직 안 닫힘)의 부분 slug — 규칙 포함 전체 인덱스 제안.
 *  규칙 slug 는 한글 등 비ASCII 가능 — 대괄호 제외 모든 문자 허용.
 *  DEV-220(사용자 결정): bare 토큰(XXX-NNN 그냥 타이핑) 트리거는 제거 —
 *  자동완성은 `[[` 컨텍스트에서만.
 *  BUG-156: 공백 포함 규칙 slug(`[[코딩 규칙]]`) 지원 — editor-links.ts 와
 *  동일하게 줄바꿈만 배제 + 64자 상한. */
const BEFORE_CURSOR_WIKI = /\[\[([^[\]\n\r]{0,64})$/;

/** caret 앞의 닫히지 않은 `[[` 안 글 — `[[` 밖이면 null. */
export function wikiPartial(value: string, caret: number): string | null {
	return BEFORE_CURSOR_WIKI.exec(value.slice(0, caret))?.[1] ?? null;
}

/** caret 이 아직 닫히지 않은 `[[` 안에 있는지 — 후보가 없어도(새 문서) 참. */
export function inWikiContext(value: string, caret: number): boolean {
	return wikiPartial(value, caret) !== null;
}

/** 댓글이 달리는 문서 — `quest` · `campaign`. */
export interface CommentDoc {
	kind: 'quest' | 'campaign';
	id: string;
}

/** `[[#3` · `[[DEV-001#3` 처럼 댓글 번호를 치는 중일 때 — 어느 문서인지(모르면 null), 친 번호, 넣을 앞부분. */
export interface CommentQuery {
	doc: CommentDoc | null;
	digits: string;
	prefix: string;
}

/**
 * DEV-502: `[[` 안 글이 댓글 번호를 치는 중인지 본다. `#` 앞이 비면 `here`(이 문서, `quest:dev-001` 모양),
 * 아니면 그 문서다 — 퀘스트 · 캠페인일 때만. 규칙 이름에는 `#` 이 들어갈 수 있어 그때는 null(보통 후보).
 */
export function commentQuery(
	partial: string,
	index: Map<string, IndexedRef>,
	here: string | null
): CommentQuery | null {
	const m = /^([^#]*)#(\d*)$/.exec(partial);
	if (!m) return null;
	const [, docPart, digits] = m;
	if (docPart === '') {
		const h = here ? /^(quest|campaign):(.+)$/i.exec(here) : null;
		const doc = h
			? { kind: h[1].toLowerCase() as CommentDoc['kind'], id: h[2].toUpperCase() }
			: null;
		return { doc, digits, prefix: '#' };
	}
	const { kind, id } = parseCrossLinkToken(docPart);
	const ref = index.get(id.toUpperCase());
	const k = kind ?? ref?.kind;
	if ((k !== 'quest' && k !== 'campaign') || !ref || ref.kind !== k) return null;
	const doc = { kind: k, id: id.toUpperCase() };
	return { doc, digits, prefix: `${KIND_NAMESPACE[k]}:${doc.id}#` };
}

/** 댓글 첫 줄 — 마크다운 머리 기호를 떼고 60자까지. */
function firstLine(body: string): string {
	const line = body.split('\n').find((l) => l.trim() !== '') ?? '';
	const plain = line.replace(/^\s*(#{1,6}\s+|>\s*|[-*+]\s+|\d+\.\s+)/, '').trim();
	return plain.length > 60 ? `${plain.slice(0, 60)}…` : plain;
}

/** 친 번호로 시작하는 댓글 후보 — 번호 순. */
export function commentItems(q: CommentQuery, entries: CommentEntry[]): WikiItem[] {
	return entries
		.filter((e) => String(e.id).startsWith(q.digits))
		.sort((a, b) => a.id - b.id)
		.map((e) => ({
			id: `${q.prefix}${e.id}`,
			title: [e.author, firstLine(e.body)].filter(Boolean).join(' · '),
			kind: q.doc!.kind,
			exists: true,
			insert: `${q.prefix}${e.id}`
		}));
}

export interface WikiItem {
	id: string;
	title: string | null;
	kind: 'quest' | 'campaign' | 'rule' | 'book' | null;
	/** 실재 ID 인지 (false = '새 링크' 후보, 렌더 시 빨강). */
	exists: boolean;
	/** 삽입 텍스트 (규칙 = 원본 대소문자 slug). 미지정 시 id. */
	insert?: string;
	/**
	 * DEV-219 후속(admin 보고): `[[q` 처럼 콜론 없이 타이핑 중일 때 나오는
	 * "네임스페이스 자체" 후보(`quest:` 등) — 선택하면 `[[quest:` 까지만
	 * 삽입하고(`]]` 로 안 닫음) 그 뒤 실제 ID 를 이어 타이핑하게 한다.
	 * 일반 ID 후보(closed link 삽입)와 apply 방식이 달라 구분 필요.
	 */
	nsPrefix?: boolean;
}

export interface WikiMatch {
	/** 치환 대상 토큰 범위 [from, to). */
	from: number;
	to: number;
	items: WikiItem[];
	/** DEV-173: `[[` 컨텍스트 매칭 여부 — 치환 범위가 `[[` 를 포함. */
	wikiContext?: boolean;
}

/** caret 직전 ID 토큰의 prefix 로 실재 ID 후보 목록 생성. 없으면 null. */
export function wikiMatch(
	value: string,
	caret: number,
	index: Map<string, IndexedRef>,
	comments?: { here: string | null; lookup: (d: CommentDoc) => CommentEntry[] | undefined }
): WikiMatch | null {
	const before = value.slice(0, caret);

	// DEV-173: `[[` 컨텍스트 — 규칙 포함 전체 인덱스에서 prefix 매칭.
	// 치환 범위는 `[[` 부터 (applyWikiLink 가 `[[id]]` 로 통째 치환).
	const w = BEFORE_CURSOR_WIKI.exec(before);
	if (w) {
		const partial = w[1];
		// DEV-502: `[[#3` · `[[DEV-001#3` 은 댓글 번호다 — 그 문서의 댓글을 권한다(제목에 `#3` 이 든 문서가 아니라).
		const cq = commentQuery(partial, index, comments?.here ?? null);
		if (cq) {
			const list = cq.doc ? comments?.lookup(cq.doc) : undefined;
			const items = list ? commentItems(cq, list) : [];
			if (items.length === 0) return null;
			return { from: caret - partial.length - 2, to: caret, items, wikiContext: true };
		}
		// DEV-223: 빈 `[[` 에서도 전체 후보 표시 (사용자 결정).
		// DEV-219: `[[rules:` 처럼 kind 접두를 이미 타이핑했으면 그 종류로만 필터.
		const ci = partial.indexOf(':');
		const typedPrefix = ci > 0 ? partial.slice(0, ci).toLowerCase() : null;
		const kindFilter = typedPrefix ? KIND_ALIASES[typedPrefix] : undefined;
		const query = kindFilter ? partial.slice(ci + 1) : partial;
		const items: WikiItem[] = [];
		// DEV-219 후속(admin 보고): `[[q` 처럼 콜론 없이 타이핑 중이면 실제 ID
		// 뿐 아니라 "네임스페이스 자체"(`quest:` 등)도 후보로 보여준다.
		if (!kindFilter) {
			const lower = partial.toLowerCase();
			const seenKinds = new Set<Kind>();
			for (const [alias, kind] of Object.entries(KIND_ALIASES)) {
				if (seenKinds.has(kind)) continue;
				const canonical = KIND_NAMESPACE[kind];
				if (!canonical.startsWith(lower) && !alias.startsWith(lower)) continue;
				seenKinds.add(kind);
				items.push({
					id: `${canonical}:`,
					title: `${KIND_LABEL[kind]}만 보기`,
					kind,
					exists: true,
					insert: `${canonical}:`,
					nsPrefix: true
				});
			}
		}
		// DEV-418: 번호뿐 아니라 **제목으로도** 찾는다(중간 글자도). 무엇으로 맞았는지는
		// 순서로 드러난다 — 번호로 맞은 것이 위에 온다.
		const ranked: Array<{ rank: number; id: string; item: WikiItem }> = [];
		for (const [id, ref] of index) {
			if (kindFilter && ref.kind !== kindFilter) continue;
			const rank = wikiRank(id, ref, query);
			if (rank === null) continue;
			ranked.push({
				rank,
				id,
				item: {
					id,
					title: ref.title,
					kind: ref.kind,
					exists: true,
					// DEV-219(admin 결정): 자동완성은 항상 `kind:` 접두를 붙여 삽입.
					insert: `${KIND_NAMESPACE[ref.kind]}:${ref.kind === 'rule' ? (ref.slug ?? id.toLowerCase()) : id}`
				}
			});
		}
		ranked.sort(byRankThenId);
		items.push(...ranked.map((r) => r.item));
		// 네임스페이스 후보(`quest:` 등)는 위에서 먼저 넣으므로 그대로 맨 위에 남는다.
		if (items.length === 0) return null;
		return { from: caret - partial.length - 2, to: caret, items, wikiContext: true };
	}

	return null;
}

/** textarea 의 [from,to] 토큰을 `[[ID]]` 로 치환.
 *  DEV-171 후속: execCommand('insertText') 로 삽입해 브라우저 undo 스택 보존
 *  (Ctrl+Z 동작). setRangeText 는 undo 히스토리를 끊어 자동완성 입력이 되돌려지지
 *  않던 문제. execCommand 실패 시에만 setRangeText 로 fallback. */
export function applyWikiLink(ta: HTMLTextAreaElement, from: number, to: number, id: string): void {
	// DEV-223: 치환 범위 바로 뒤에 이미 `]]` 가 있으면(닫힌 위키링크 안에서 재완성
	// 등) 함께 삼켜 [[id]]]] 중복을 방지.
	const to2 = ta.value.slice(to, to + 2) === ']]' ? to + 2 : to;
	const text = `[[${id}]]`;
	ta.focus();
	ta.setSelectionRange(from, to2);
	// execCommand('insertText') 는 선택 영역을 치환하며 input 이벤트도 자동 발화.
	if (document.execCommand && document.execCommand('insertText', false, text)) {
		return;
	}
	// fallback (undo 끊김).
	ta.setRangeText(text, from, to2, 'end');
	ta.dispatchEvent(new Event('input', { bubbles: true }));
}

/**
 * DEV-219 후속: `[[` 부터 caret 까지를 `[[{prefix}` 로 치환 — `]]` 는 안 닫는다
 * (네임스페이스 접두만 완성하고 실제 ID 를 이어 타이핑하게). `applyWikiLink`
 * 와 달리 항상 열린 상태로 남긴다. execCommand 가 동기적으로 input 이벤트를
 * 발화하므로, 호출 직후 caller 의 oninput 핸들러(wikiMatch 재실행)가 이미
 * 다음(그 kind 로 필터된) 후보로 팝업을 갱신해준다 — 호출부는 wiki state 를
 * 따로 건드리지 않아야 함.
 */
export function applyWikiPrefix(
	ta: HTMLTextAreaElement,
	from: number,
	to: number,
	prefix: string
): void {
	const text = `[[${prefix}`;
	ta.focus();
	ta.setSelectionRange(from, to);
	if (document.execCommand && document.execCommand('insertText', false, text)) {
		return;
	}
	ta.setRangeText(text, from, to, 'end');
	ta.dispatchEvent(new Event('input', { bubbles: true }));
}

// mirror-div 로 복제할 스타일 (caret 좌표 계산용).
const MIRROR_PROPS = [
	'boxSizing',
	'width',
	'borderTopWidth',
	'borderRightWidth',
	'borderBottomWidth',
	'borderLeftWidth',
	'borderStyle',
	'paddingTop',
	'paddingRight',
	'paddingBottom',
	'paddingLeft',
	'fontStyle',
	'fontVariant',
	'fontWeight',
	'fontStretch',
	'fontSize',
	'lineHeight',
	'fontFamily',
	'textAlign',
	'textTransform',
	'textIndent',
	'letterSpacing',
	'wordSpacing',
	'tabSize',
	'whiteSpace',
	'wordWrap',
	'wordBreak'
] as const;

/**
 * textarea 안 `pos` 의 caret 좌표(텍스트영역 border-box 기준 left/top) + 줄 높이.
 * mirror div 에 동일 스타일 + caret 까지의 텍스트를 넣어 측정.
 */
export function caretXY(
	ta: HTMLTextAreaElement,
	pos: number
): { left: number; top: number; height: number } {
	const cs = window.getComputedStyle(ta);
	const div = document.createElement('div');
	const s = div.style;
	s.position = 'absolute';
	s.visibility = 'hidden';
	s.whiteSpace = 'pre-wrap';
	s.overflow = 'hidden';
	for (const p of MIRROR_PROPS) {
		s[p as never] = cs[p as never];
	}
	// 높이는 내용에 맞게 — width 만 textarea 와 동일.
	s.height = 'auto';
	div.textContent = ta.value.slice(0, pos);
	const span = document.createElement('span');
	span.textContent = ta.value.slice(pos) || '.';
	div.appendChild(span);
	document.body.appendChild(div);
	const left = span.offsetLeft + parseFloat(cs.borderLeftWidth);
	const top = span.offsetTop + parseFloat(cs.borderTopWidth);
	const height = parseFloat(cs.lineHeight) || parseFloat(cs.fontSize) * 1.4;
	document.body.removeChild(div);
	return { left, top, height };
}
