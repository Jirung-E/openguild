// BUG-410: 작업 기록의 문서 칩 — 퀘스트 번호 칩만 타입 색, 종류 칩과 다른 종류는 종류 색 그대로.
import { describe, it, expect, afterEach } from 'vitest';
import { render, cleanup } from '@testing-library/svelte';
import DocKindPills from './DocKindPills.svelte';
import { questTypeColors } from '$lib/stores/questTypeColors';

afterEach(() => {
	cleanup();
	questTypeColors.set(new Map());
});

describe('BUG-410 문서 칩의 퀘스트 번호는 타입 색', () => {
	it('BUG 번호는 BUG 색, 캠페인 번호와 종류 칩은 손대지 않는다', () => {
		questTypeColors.set(new Map([['BUG', 'rgb(200, 0, 0)']]));
		const { container } = render(DocKindPills, { props: { kind: 'quest', id: 'BUG-007' } });
		const slug = container.querySelector<HTMLElement>('.pslug')!;
		expect(slug.style.getPropertyValue('--c')).toBe('rgb(200, 0, 0)');
		expect(container.querySelector<HTMLElement>('.pills')!.style.getPropertyValue('--kind-c')).toBe(
			''
		);
		cleanup();
		const c2 = render(DocKindPills, { props: { kind: 'campaign', id: 'C-001' } }).container;
		expect(c2.querySelector<HTMLElement>('.pslug')!.style.getPropertyValue('--c')).toBe('');
	});

	it('색을 아직 못 받았으면 기본(종류) 색', () => {
		const { container } = render(DocKindPills, { props: { kind: 'quest', id: 'BUG-007' } });
		expect(container.querySelector<HTMLElement>('.pslug')!.style.getPropertyValue('--c')).toBe('');
	});
});
