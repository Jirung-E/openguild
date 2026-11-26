// BUG-404: 띄어쓰기를 무시하고 찾기.
//
// 한국어는 띄어쓰기가 사람마다 다르다 — "알림함" 과 "알림 함" 은 같은 말이다. 그래서 글 찾기는 검색어와 글
// **양쪽에서 띄어쓰기(공백 · 탭 · 줄바꿈 등)를 빼고** 맞춘다. 대소문자도 무시한다. 찾은 자리는 원문 위치로
// 되돌려 칠한다. 코어(`core/src/loose.rs`)와 같은 규칙이다.

const GAP = /\s/u;

/** 띄어쓰기를 빼고 소문자로. */
export function squeeze(s: string): string {
	return s.replace(/\s+/gu, '').toLowerCase();
}

/** `hay` 에 `needle` 이 띄어쓰기를 무시하고 들어 있나. 띄어쓰기뿐인 검색어는 아무것도 찾지 않는다. */
export function looseIncludes(hay: string, needle: string): boolean {
	const n = squeeze(needle);
	return n.length > 0 && squeeze(hay).includes(n);
}

/**
 * 맞은 곳들 — 원문의 `[시작, 끝)` (UTF-16 위치). 끝은 맞은 마지막 글자 바로 뒤라, 사이의 띄어쓰기는 안에
 * 들고 앞뒤 띄어쓰기는 빠진다.
 *
 * `overlap` 이면 겹치는 것도 센다(칠하기 — 어차피 합친다). 아니면 겹치지 않게 다음 것을 찾는다(찾기의
 * 다음/이전이 같은 자리를 맴돌지 않게).
 */
export function looseRanges(hay: string, needle: string, overlap = false): Array<[number, number]> {
	const n = squeeze(needle);
	if (!n) return [];
	// 줄인 글의 UTF-16 한 칸마다 원문의 [시작, 끝). 소문자화가 길이를 바꾸는 글자('İ')도 칸마다 적는다.
	let squeezed = '';
	const from: number[] = [];
	const to: number[] = [];
	let i = 0;
	for (const ch of hay) {
		const end = i + ch.length;
		if (!GAP.test(ch)) {
			const lc = ch.toLowerCase();
			squeezed += lc;
			for (let k = 0; k < lc.length; k++) {
				from.push(i);
				to.push(end);
			}
		}
		i = end;
	}
	const out: Array<[number, number]> = [];
	let at = 0;
	for (;;) {
		const p = squeezed.indexOf(n, at);
		if (p < 0) break;
		out.push([from[p], to[p + n.length - 1]]);
		at = overlap ? p + 1 : p + n.length;
	}
	return out;
}
