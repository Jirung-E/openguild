// BUG-282: **없는 것은 링크가 아니다.**
//
// `[[BOOK-999]]` 처럼 존재하지 않는 문서를 가리키는 크로스링크는 빨갛게 칠하고
// "존재하지 않는 …" 툴팁까지 띄우면서, 정작 **누르면 그대로 이동했다** — 지워진
// 도서관 문서를 누르면 `/library?id=…` 로 튕겨 나갔다. 색만 보고 "이건 처리됐다"
// 고 판단하기 쉬운 종류라, 두 축을 따로 단언한다:
//   ① 없는 것은 href 가 없다   ② 있는 것은 여전히 href 가 있다
//
// 셋째 시험은 [[BUG-173]] 회귀 방지다. 인덱스는 세션당 1회 적재라, GUI 를 켜둔
// 채 CLI 가 만든 문서를 가리키는 링크는 실재하는데도 빨강이었다. 나중에 인덱스가
// 채워지면 다시 링크가 되어야 하는데, href 를 끊는 이번 수정이 그 경로를 막으면
// 안 된다.

import { describe, it, expect, beforeEach, vi } from 'vitest';
import { render } from '@testing-library/svelte';
import { tick } from 'svelte';
import { get } from 'svelte/store';
import { commentJump, pageCommentDoc, pageCommentIds } from '$lib/stores/findQuery';
import MarkdownView from './MarkdownView.svelte';
import { questIndex, questIndexNs, type IndexedRef } from '$lib/stores/questIndex';

// 인덱스 적재는 네트워크를 탄다 — 시험은 스토어를 직접 채운다.
vi.mock('$lib/api/client', () => ({
	api: { get: vi.fn(async () => []) }
}));

// BUG-297: 어디로 갔는지 본다. 실제 라우팅은 시험 환경에 없다.
const gone: string[] = [];
vi.mock('$lib/utils/open-item', () => ({
	openInPage: (href: string) => gone.push(href),
	openInWindow: vi.fn()
}));

function seed(entries: Array<[string, IndexedRef]>) {
	questIndex.set(new Map(entries));
	questIndexNs.set(new Map(entries.map(([k, v]) => [`${v.kind}:${k}`, v])));
}

const BOOK: IndexedRef = { kind: 'book', title: '있는 문서' } as IndexedRef;

async function renderBody(source: string) {
	const { container } = render(MarkdownView, { source });
	await tick();
	await tick();
	return container;
}

describe('BUG-282 없는 크로스링크는 누를 수 없다', () => {
	beforeEach(() => {
		seed([['BOOK-001', BOOK]]);
	});

	it('없는 문서를 가리키면 href 가 없다', async () => {
		const c = await renderBody('본문 [[BOOK-999]] 끝');
		const a = c.querySelector('a.xlink');
		expect(a).not.toBeNull();
		expect(a!.classList.contains('missing')).toBe(true);
		expect(a!.hasAttribute('href')).toBe(false);
	});

	it('있는 문서는 여전히 href 를 갖는다', async () => {
		const c = await renderBody('본문 [[BOOK-001]] 끝');
		const a = c.querySelector('a.xlink');
		expect(a).not.toBeNull();
		expect(a!.classList.contains('missing')).toBe(false);
		expect(a!.getAttribute('href')).toBe('/library?id=BOOK-001');
	});

	// BUG-173 회귀 방지 — 늦게 적재된 인덱스가 링크를 되살려야 한다.
	it('인덱스가 나중에 채워지면 다시 링크가 된다', async () => {
		const c = await renderBody('본문 [[BOOK-777]] 끝');
		expect(c.querySelector('a.xlink')!.hasAttribute('href')).toBe(false);

		seed([
			['BOOK-001', BOOK],
			['BOOK-777', { kind: 'book', title: '늦게 온 문서' } as IndexedRef]
		]);
		await tick();
		await tick();

		const a = c.querySelector('a.xlink')!;
		expect(a.classList.contains('missing')).toBe(false);
		expect(a.getAttribute('href')).toBe('/library?id=BOOK-777');
	});
});

// BUG-297: 미리보기 팝업의 **[페이지로 이동]** 이 `/quests/undefined` 로 갔다.
//
// 팝업은 호출부(MarkdownView)의 `hoverTarget` 을 `{...}` 로 스프레드해 받는다.
// Svelte 5 에서 그 props 는 호출부 상태를 **그때그때 읽는** 것이라, 팝업을 닫는
// `onnavigate()` 가 `hoverTarget = null` 로 만드는 순간 `href` 도 `undefined` 가 된다.
// 그 뒤에 `openInPage(href)` 를 부르면 주소가 사라진 채로 이동한다.
describe('BUG-297 미리보기에서 페이지로 이동', () => {
	beforeEach(() => {
		seed([['BOOK-001', BOOK]]);
		gone.length = 0;
	});

	it('팝업을 닫은 뒤에도 원래 주소로 이동한다', async () => {
		const c = await renderBody('본문 [[BOOK-001]] 끝');
		const a = c.querySelector('a.xlink') as HTMLAnchorElement;
		expect(a.getAttribute('href')).toBe('/library?id=BOOK-001');

		// 호버 → 미리보기 팝업(열림까지 280ms 지연).
		// BUG-349: 고정 400ms 를 기다리면 기계가 바쁠 때(윈도우 전체 실행) 타이머가 밀려 놓쳤다 — 뜰 때까지 기다린다.
		a.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }));
		const findGo = () =>
			Array.from(document.querySelectorAll('button')).find((b) =>
				b.textContent?.includes('페이지로 이동')
			) as HTMLButtonElement | undefined;
		await vi.waitFor(() => expect(findGo(), '미리보기 팝업이 안 떴다').toBeTruthy(), {
			timeout: 3000
		});
		const go = findGo();

		go!.click();
		await tick();
		// 팝업을 닫으면서 props 가 사라져도 주소는 그대로여야 한다.
		expect(gone).toEqual(['/library?id=BOOK-001']);
	});
});

// BUG-338: **미리보기 안에서 또 미리보기가 뜨지 않는다.**
//
// 미리보기 팝업과 검색 팔레트의 미리보기 칸은 본문을 `linkPreview={false}` 로 그린다.
// 그 안의 크로스링크에 마우스를 올려도 팝업이 겹쳐 뜨면 안 되고, 링크는 그대로 눌려야 한다.
describe('BUG-338 미리보기 안의 크로스링크', () => {
	beforeEach(() => {
		seed([['BOOK-001', BOOK]]);
		document.body.innerHTML = '';
	});

	async function hoverAndCount(linkPreview: boolean) {
		const { container } = render(MarkdownView, { source: '본문 [[BOOK-001]] 끝', linkPreview });
		await tick();
		await tick();
		const a = container.querySelector('a.xlink') as HTMLAnchorElement;
		a.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }));
		if (linkPreview) {
			// BUG-349: 뜨는 쪽은 뜰 때까지 기다린다(고정 대기는 바쁜 기계에서 놓친다).
			await vi.waitFor(() => expect(document.querySelectorAll('.lp').length).toBeGreaterThan(0), {
				timeout: 3000
			});
		} else {
			// 안 뜨는 쪽은 뜰 시간(280ms)을 넉넉히 넘겨 본다.
			await new Promise((r) => setTimeout(r, 400));
			await tick();
			await tick();
		}
		return {
			popups: document.querySelectorAll('.lp').length,
			href: a.getAttribute('href')
		};
	}

	it('끄면 호버해도 팝업이 안 뜬다 — 링크는 그대로', async () => {
		const r = await hoverAndCount(false);
		expect(r.popups).toBe(0);
		expect(r.href).toBe('/library?id=BOOK-001');
	});

	it('기본값(본문)은 여전히 뜬다', async () => {
		const r = await hoverAndCount(true);
		expect(r.popups).toBe(1);
	});
});

// DEV-502: 댓글로 가는 링크.
describe('DEV-502 댓글 링크', () => {
	beforeEach(() => {
		seed([['DEV-001', { kind: 'quest', title: '하나' } as IndexedRef]]);
		pageCommentIds.set(new Set());
		pageCommentDoc.set(null);
		commentJump.set(null);
	});

	async function link(source: string, here?: string) {
		const { container } = render(MarkdownView, { source, here });
		await tick();
		await tick();
		return container.querySelector('a.xlink') as HTMLAnchorElement;
	}

	it('문서까지 적으면 그 문서의 댓글 주소', async () => {
		const a = await link('[[dev-001#3]]');
		expect(a.textContent).toBe('DEV-001#3');
		expect(a.getAttribute('href')).toBe('/quests/DEV-001?comment=3');
	});

	it('`[[#3]]` 은 실린 문서의 댓글 — 어느 문서인지 모르면 링크가 아니다', async () => {
		const a = await link('[[#3]]', 'quest:DEV-001');
		expect(a.textContent).toBe('#3');
		expect(a.getAttribute('href')).toBe('/quests/DEV-001?comment=3');
		expect((await link('[[#3]]')).hasAttribute('href')).toBe(false);
		expect((await link('[[#3]]', 'rule:규칙')).hasAttribute('href')).toBe(false);
	});

	it('지금 보는 문서에 없는 번호는 링크가 아니고, 댓글이 생기면 살아난다', async () => {
		const a = await link('[[#3]]', 'quest:DEV-001');
		pageCommentDoc.set('quest:dev-001');
		pageCommentIds.set(new Set([1]));
		await tick();
		expect(a.classList.contains('missing')).toBe(true);
		expect(a.hasAttribute('href')).toBe(false);
		pageCommentIds.set(new Set([1, 3]));
		await tick();
		expect(a.hasAttribute('href')).toBe(true);
	});

	it('지금 보는 문서면 페이지를 다시 열지 않고 그 댓글로 간다', async () => {
		pageCommentDoc.set('quest:dev-001');
		pageCommentIds.set(new Set([3]));
		const a = await link('[[DEV-001#3]]');
		const ev = new MouseEvent('click', { bubbles: true, cancelable: true });
		a.dispatchEvent(ev);
		expect(ev.defaultPrevented).toBe(true);
		expect(get(commentJump)).toEqual({ id: 3 });
	});
});
