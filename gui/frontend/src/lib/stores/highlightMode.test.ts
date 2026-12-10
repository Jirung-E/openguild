// DEV-500: 형광펜 칠하는 방식 — 기억하고, 모르는 값이면 기본(팝업)으로.
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { get } from 'svelte/store';

beforeEach(() => {
	localStorage.clear();
	vi.resetModules();
});

describe('DEV-500 highlightMode', () => {
	it('기본은 popup, 고른 값을 기억한다', async () => {
		const m = await import('./highlightMode');
		expect(get(m.highlightMode)).toBe('popup');
		m.setHighlightMode('rdrag');
		expect(localStorage.getItem('openguild.highlightMode')).toBe('rdrag');
		vi.resetModules();
		expect(get((await import('./highlightMode')).highlightMode)).toBe('rdrag');
	});
	it('모르는 값이면 popup', async () => {
		localStorage.setItem('openguild.highlightMode', 'zzz');
		expect(get((await import('./highlightMode')).highlightMode)).toBe('popup');
	});
});
