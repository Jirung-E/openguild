// BUG-410: 검색 단추의 "› 지금 문서 번호" 칩 — 퀘스트면 타입 색, 다른 종류는 종류 색 그대로.
import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, cleanup } from '@testing-library/svelte';
import { readable } from 'svelte/store';

let path = '/quests/BUG-007';
vi.mock('$app/stores', () => ({
	page: {
		subscribe: (fn: (v: unknown) => void) =>
			readable({ url: new URL('http://x' + path) }).subscribe(fn)
	}
}));
vi.mock('$lib/api/meta', () => ({
	metaApi: {
		getQuestTypes: () =>
			Promise.resolve([{ id: 2, prefix: 'BUG', color: 'rgb(200, 0, 0)', description: null }])
	}
}));

import PillDocLabel from './PillDocLabel.svelte';
import { questTypeColors } from '$lib/stores/questTypeColors';

afterEach(() => {
	cleanup();
	questTypeColors.set(new Map());
});

describe('BUG-410 검색 단추의 문서 번호 칩은 타입 색', () => {
	it('퀘스트 문서면 타입 색을 받아 칠한다', async () => {
		path = '/quests/BUG-007';
		const { container } = render(PillDocLabel);
		const pd = container.querySelector<HTMLElement>('.pill-doc')!;
		await vi.waitFor(() => expect(pd.style.getPropertyValue('--kc')).toBe('rgb(200, 0, 0)'));
		expect(pd.textContent).toContain('BUG-007');
	});

	it('캠페인은 종류 색 그대로', async () => {
		path = '/campaigns/C-001';
		const { container } = render(PillDocLabel);
		const pd = container.querySelector<HTMLElement>('.pill-doc')!;
		expect(pd.style.getPropertyValue('--kc')).toBe('');
	});
});
