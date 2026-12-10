// DEV-500: 형광펜을 칠하는 방식 — 이 기기에만 기억한다(localStorage).
//
// - `popup`: 글을 고르면 고른 곳 옆에 팝업(처음부터 있던 방식, 기본).
// - `fixed`: 글을 고르면 팝업 — 화면 오른쪽 위에 고정. 글을 가리지 않는다.
// - `context`: 글을 고른 뒤 고른 곳을 우클릭하면 팝업. 터치는 고른 뒤 고른 곳을 누른다.
// - `rdrag`: 우클릭으로 끌면 바로 칠한다(팝업 없음). 다 칠한 곳을 끌면 그만큼 지운다. 터치에서는 못 쓴다.

import { writable } from 'svelte/store';

export type HighlightMode = 'popup' | 'fixed' | 'context' | 'rdrag';
export const HIGHLIGHT_MODES: HighlightMode[] = ['popup', 'fixed', 'context', 'rdrag'];

const KEY = 'openguild.highlightMode';

function load(): HighlightMode {
	try {
		const v = localStorage.getItem(KEY);
		return HIGHLIGHT_MODES.includes(v as HighlightMode) ? (v as HighlightMode) : 'popup';
	} catch {
		return 'popup';
	}
}

export const highlightMode = writable<HighlightMode>(load());

export function setHighlightMode(mode: HighlightMode) {
	highlightMode.set(mode);
	try {
		localStorage.setItem(KEY, mode);
	} catch {
		/* 무시 — 못 적어도 이번 판에서는 동작한다. */
	}
}
