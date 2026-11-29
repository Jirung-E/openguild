// BUG-268: 찾기 창을 닫아도 강조가 남는다(admin 보고 — 노란색·파란색 둘 다).
//
// jsdom 에는 CSS Custom Highlight API 가 없다. 없으면 `supportsHighlightApi()`
// 가 false 라 `canHighlight` 가 꺼지고 **칠하지도 지우지도 않는다** — 그
// 상태로 테스트하면 아무것도 검증하지 못한다. 그래서 컴포넌트가 초기화되기
// **전에** 대역을 세운다(`canHighlight` 는 초기화 시점에 한 번 계산된다).
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/svelte';

/** `CSS.highlights` 대역 — set/delete 호출을 그대로 기록한다. */
class FakeRegistry {
	map = new Map<string, unknown>();
	calls: string[] = [];
	set(name: string, h: unknown) {
		this.calls.push(`set:${name}`);
		this.map.set(name, h);
		return this;
	}
	delete(name: string) {
		this.calls.push(`delete:${name}`);
		return this.map.delete(name);
	}
	get(name: string) {
		return this.map.get(name);
	}
}

let registry: FakeRegistry;

beforeEach(() => {
	registry = new FakeRegistry();
	// eslint-disable-next-line @typescript-eslint/no-explicit-any
	(globalThis as any).CSS = { highlights: registry };
	// eslint-disable-next-line @typescript-eslint/no-explicit-any
	(globalThis as any).Highlight = class {
		ranges: unknown[];
		cleared = false;
		constructor(...ranges: unknown[]) {
			this.ranges = ranges;
		}
		clear() {
			this.cleared = true;
			this.ranges = [];
		}
	};
	document.body.innerHTML = '<main><p>hello world hello</p></main>';
	// jsdom 의 Range 에는 없다 — 없으면 이동 경로가 조용히 건너뛰어져
	// "칠했는지" 만 보게 된다. 대역을 세워 실제 경로를 타게 한다.
	if (!('getBoundingClientRect' in Range.prototype)) {
		(Range.prototype as unknown as { getBoundingClientRect: () => DOMRect }).getBoundingClientRect =
			() => ({ top: 0, bottom: 0, left: 0, right: 0, width: 0, height: 0 }) as DOMRect;
	}
});

afterEach(() => {
	// eslint-disable-next-line @typescript-eslint/no-explicit-any
	delete (globalThis as any).CSS;
	// eslint-disable-next-line @typescript-eslint/no-explicit-any
	delete (globalThis as any).Highlight;
	vi.clearAllMocks();
});

/** 대역을 세운 뒤에 import 해야 모듈 평가 시점 판정이 대역을 본다. */
async function mount(onclose = () => {}) {
	const FindBar = (await import('./FindBar.svelte')).default;
	const root = document.querySelector('main') as HTMLElement;
	return render(FindBar, { props: { root, onclose } });
}

async function search(text: string) {
	const input = screen.getByRole('textbox');
	await fireEvent.input(input, { target: { value: text } });
}

describe('FindBar — 강조 정리', () => {
	it('칠하기 자체가 동작한다 — 이게 false 면 아래 테스트가 의미 없다', async () => {
		await mount();
		await search('hello');
		expect(registry.calls.some((c) => c === 'set:og-find')).toBe(true);
	});

	it('✕ 로 닫으면 두 강조가 모두 지워진다', async () => {
		await mount();
		await search('hello');
		registry.calls.length = 0;
		await fireEvent.click(screen.getByRole('button', { name: /닫기|close/i }));
		expect(registry.calls).toContain('delete:og-find');
		expect(registry.calls).toContain('delete:og-find-current');
		expect(registry.map.has('og-find')).toBe(false);
		expect(registry.map.has('og-find-current')).toBe(false);
	});

	it('Escape 로 닫아도 지워진다', async () => {
		await mount();
		await search('hello');
		registry.calls.length = 0;
		await fireEvent.keyDown(screen.getByRole('search'), { key: 'Escape' });
		expect(registry.map.has('og-find')).toBe(false);
		expect(registry.map.has('og-find-current')).toBe(false);
	});

	// BUG-385: 본문을 눌러 포커스가 찾기 칸을 떠나도 Esc 로 닫혀야 한다.
	it('찾기 칸 밖에서 누른 Escape 로도 닫힌다', async () => {
		const onclose = vi.fn();
		await mount(onclose);
		await search('hello');
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		expect(onclose).toHaveBeenCalledTimes(1);
		expect(registry.map.has('og-find')).toBe(false);
	});

	it('찾기 칸 안의 Escape 는 한 번만 닫는다', async () => {
		const onclose = vi.fn();
		await mount(onclose);
		await fireEvent.keyDown(screen.getByRole('search'), { key: 'Escape' });
		expect(onclose).toHaveBeenCalledTimes(1);
	});

	it('모달이 떠 있으면 그 Escape 는 모달 몫이다 — 찾기는 그대로', async () => {
		const onclose = vi.fn();
		await mount(onclose);
		const dlg = document.createElement('div');
		dlg.setAttribute('role', 'dialog');
		document.body.appendChild(dlg);
		await fireEvent.keyDown(dlg, { key: 'Escape' });
		dlg.remove();
		expect(onclose).not.toHaveBeenCalled();
	});

	it('이미 처리한 Escape 는 건드리지 않는다', async () => {
		const onclose = vi.fn();
		await mount(onclose);
		const box = document.querySelector('main') as HTMLElement;
		const stop = (e: KeyboardEvent) => e.preventDefault();
		box.addEventListener('keydown', stop);
		await fireEvent.keyDown(box, { key: 'Escape' });
		box.removeEventListener('keydown', stop);
		expect(onclose).not.toHaveBeenCalled();
	});

	// BUG-268: 레지스트리에서 빼는 것만으로는 화면이 안 지워지는 환경이 있다
	// (WebKit 계열의 무효화 문제로 보인다). Highlight 자체를 비워야 그 자리가
	// 확실히 다시 그려진다. **비우기가 delete 보다 먼저** 나가야 한다 —
	// 뺀 뒤에 비우면 그리기와 무관해진다.
	it('지울 때 Highlight 를 비우고, 비우기가 delete 보다 먼저다', async () => {
		await mount();
		await search('hello');
		const all = registry.get('og-find') as { cleared: boolean };
		const cur = registry.get('og-find-current') as { cleared: boolean };
		expect(all).toBeTruthy();
		expect(cur).toBeTruthy();
		registry.calls.length = 0;
		await fireEvent.click(screen.getByRole('button', { name: /닫기|close/i }));
		expect(all.cleared).toBe(true);
		expect(cur.cleared).toBe(true);
	});

	// BUG-268 재확인: 닫기만이 아니라 **질의를 바꿀 때도** 옛 강조가 남았다.
	// set() 으로 덮어쓰는 것만으로는 옛 Range 자리가 다시 그려지지 않는 환경이
	// 있다. 새로 칠하기 **전에** 옛 Highlight 를 비워야 한다.
	it('질의를 바꾸면 옛 Highlight 를 비우고 다시 칠한다', async () => {
		await mount();
		await search('hello');
		const first = registry.get('og-find') as { cleared: boolean };
		expect(first).toBeTruthy();
		await search('world');
		expect(first.cleared).toBe(true);
		// 새 강조는 다시 등록돼 있어야 한다 — 비우기만 하고 끝나면 안 된다.
		expect(registry.map.has('og-find')).toBe(true);
		expect(registry.get('og-find')).not.toBe(first);
	});

	it('일치가 없는 질의로 바꿔도 옛 강조가 남지 않는다', async () => {
		await mount();
		await search('hello');
		const first = registry.get('og-find') as { cleared: boolean };
		await search('zzzz-없는말');
		expect(first.cleared).toBe(true);
	});

	it('컴포넌트가 사라져도 지워진다 — 페이지 이동 경로', async () => {
		const { unmount } = await mount();
		await search('hello');
		unmount();
		expect(registry.map.has('og-find')).toBe(false);
		expect(registry.map.has('og-find-current')).toBe(false);
	});
});

describe('BUG-381 FindBar — 내용이 바뀌어 다시 찾을 때는 스크롤하지 않는다', () => {
	it('질의를 넣으면 찾은 곳으로 가고, 그 뒤 DOM 이 바뀌어도 다시 끌고 가지 않는다', async () => {
		// 찾은 곳이 화면 아래에 있다 — 이동 경로를 탄다.
		const below = { top: 5000, bottom: 5020, left: 0, right: 10, width: 10, height: 20 } as DOMRect;
		const rect = vi.spyOn(Range.prototype, 'getBoundingClientRect').mockReturnValue(below);
		const scroll = vi.fn();
		Element.prototype.scrollIntoView = scroll;
		await mount();
		await search('hello');
		expect(scroll).toHaveBeenCalledTimes(1);

		// 사용자가 스크롤하는 동안 화면 일부가 다시 그려진다.
		document.querySelector('main')!.appendChild(document.createElement('div'));
		await new Promise((r) => setTimeout(r, 300));
		expect(scroll).toHaveBeenCalledTimes(1);

		// 다음으로 넘기면 다시 간다.
		await fireEvent.keyDown(screen.getByRole('search'), { key: 'Enter' });
		expect(scroll).toHaveBeenCalledTimes(2);
		rect.mockRestore();
	});
});

describe('BUG-382 FindBar — 검색어를 알리고, 펼쳐져 처음 찾으면 그리로 간다', () => {
	it('입력하면 findQuery 에 싣고 닫으면 비운다', async () => {
		const { findQuery } = await import('$lib/stores/findQuery');
		const { get } = await import('svelte/store');
		await mount();
		await search('hello');
		expect(get(findQuery)).toBe('hello');
		await fireEvent.click(screen.getByRole('button', { name: /닫기|close/i }));
		expect(get(findQuery)).toBe('');
	});

	it('보이는 곳에 없던 글이 펼쳐져 나타나면 그리로 스크롤한다', async () => {
		const below = { top: 5000, bottom: 5020, left: 0, right: 10, width: 10, height: 20 } as DOMRect;
		const rect = vi.spyOn(Range.prototype, 'getBoundingClientRect').mockReturnValue(below);
		const scroll = vi.fn();
		Element.prototype.scrollIntoView = scroll;
		await mount();
		await search('needle');
		expect(scroll).not.toHaveBeenCalled();

		// 접힌 댓글이 펼쳐진 것처럼 — 찾는 글이 DOM 에 새로 생긴다.
		const p = document.createElement('p');
		p.textContent = 'a needle here';
		document.querySelector('main')!.appendChild(p);
		await new Promise((r) => setTimeout(r, 300));
		expect(scroll).toHaveBeenCalledTimes(1);
		rect.mockRestore();
	});
});

describe('DEV-467 FindBar — initial 로 열면 곧바로 찾는다', () => {
	it('검색어가 입력칸에 들어가고 일치 수가 나온다', async () => {
		const FindBar = (await import('./FindBar.svelte')).default;
		const root = document.querySelector('main') as HTMLElement;
		render(FindBar, { props: { root, onclose: () => {}, initial: 'hello' } });
		expect((screen.getByRole('textbox') as HTMLInputElement).value).toBe('hello');
		await vi.waitFor(() => expect(screen.getByText('1/2')).toBeTruthy());
	});
});

describe('FindBar — #번호로 댓글로 가기 (DEV-488)', () => {
	it('그 댓글이 있으면 단추가 뜨고 Enter 가 그리로 가 달라고 한다', async () => {
		const { pageCommentIds, commentJump } = await import('$lib/stores/findQuery');
		const { get } = await import('svelte/store');
		pageCommentIds.set(new Set([3, 12]));
		await mount();
		await search('# 12');
		expect(screen.getByRole('button', { name: /#12/ })).toBeTruthy();
		await fireEvent.keyDown(screen.getByRole('search'), { key: 'Enter' });
		expect(get(commentJump)).toEqual({ id: 12 });
		commentJump.set(null);
		// 없는 번호 · 번호가 아닌 글이면 단추가 없다.
		await search('#99');
		expect(screen.queryByRole('button', { name: /#99/ })).toBeNull();
		await search('#12 abc');
		expect(screen.queryByRole('button', { name: /#12/ })).toBeNull();
		pageCommentIds.set(new Set());
	});
});
