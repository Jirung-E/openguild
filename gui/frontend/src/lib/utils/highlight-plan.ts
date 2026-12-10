// BUG-412: 형광펜을 **어떻게 고쳐 적을지** 정한다 — 글자 위치만 다루고 DOM 은 모른다(시험하기 쉽게).
//
// 같은 글자에 형광펜이 겹쳐 쌓이면 여러 번 칠하고 여러 번 지워야 없어진다. 그래서 칠할 때 이미 칠한 곳과
// 겹치거나 맞닿으면 **하나로 합친다** — 옛것들을 지우고 합친 것을 칠한다. 지우기와 칠하기는 한 번에 보낸다
// (`highlightsApi.edit`).

import { quoteAt, type Quote } from './text-quote';

/** 글에서 자리를 찾은 형광펜. */
export interface Placed {
	id: string;
	s: number;
	e: number;
}

/** 지울 것과 칠할 것. */
export interface Plan {
	remove: string[];
	add: Quote[];
}

/** 겹치거나 맞닿는가. */
const touches = (a: number, b: number, s: number, e: number) => a <= e && b >= s;

/**
 * [s, e) 를 칠한다면 — 닿는 형광펜을 모두 합친다(합쳐 넓어지면 새로 닿는 것도). 이미 칠한 곳 하나 안에
 * 다 들어 있으면 바꿀 것이 없어 `null`.
 */
export function planAdd(text: string, s: number, e: number, marks: readonly Placed[]): Plan | null {
	const taken = new Set<string>();
	let grew = true;
	while (grew) {
		grew = false;
		for (const m of marks) {
			if (taken.has(m.id) || !touches(m.s, m.e, s, e)) continue;
			taken.add(m.id);
			s = Math.min(s, m.s);
			e = Math.max(e, m.e);
			grew = true;
		}
	}
	const inside = marks.filter((m) => taken.has(m.id));
	if (inside.length === 1 && inside[0].s === s && inside[0].e === e) return null;
	return { remove: [...taken], add: [quoteAt(text, s, e)] };
}

/**
 * DEV-499: [s, e) 만 지운다면 — 걸친 형광펜을 지우고, 고른 곳 앞뒤로 남는 부분을 다시 칠한다. 남는 부분끼리
 * 겹치면(예전에 겹쳐 둔 것) 하나로 합치고, 끝의 공백은 칠하지 않는다. 걸친 것이 없으면 `null`.
 */
export function planErase(
	text: string,
	s: number,
	e: number,
	marks: readonly Placed[]
): Plan | null {
	const hit = marks.filter((m) => m.s < e && m.e > s);
	if (hit.length === 0) return null;
	const left: Array<[number, number]> = [];
	for (const m of hit) {
		if (m.s < s) left.push([m.s, s]);
		if (m.e > e) left.push([e, m.e]);
	}
	left.sort((a, b) => a[0] - b[0]);
	const merged: Array<[number, number]> = [];
	for (const r of left) {
		const last = merged[merged.length - 1];
		if (last && r[0] <= last[1]) last[1] = Math.max(last[1], r[1]);
		else merged.push([...r]);
	}
	const add = [];
	for (let [a, b] of merged) {
		while (a < b && !text[a].trim()) a++;
		while (b > a && !text[b - 1].trim()) b--;
		if (a < b) add.push(quoteAt(text, a, b));
	}
	return { remove: hit.map((m) => m.id), add };
}

/** [s, e) 에 칠한 글자가 있는가 · 안 칠한 글자가 있는가(공백은 빼고). */
export function coverage(
	text: string,
	s: number,
	e: number,
	marks: readonly Placed[]
): { painted: boolean; unpainted: boolean } {
	let painted = false;
	let unpainted = false;
	for (let i = s; i < e && !(painted && unpainted); i++) {
		if (!text[i]?.trim()) continue;
		if (marks.some((m) => m.s <= i && i < m.e)) painted = true;
		else unpainted = true;
	}
	return { painted, unpainted };
}

/** 누른 글자 위치에 든 형광펜 — 예전에 겹쳐 둔 것까지 모두(한 번에 지우게). */
export function marksAt(at: number, marks: readonly Placed[]): string[] {
	return marks.filter((m) => m.s <= at && at < m.e).map((m) => m.id);
}
