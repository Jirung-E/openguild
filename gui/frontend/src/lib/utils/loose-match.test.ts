import { describe, expect, it } from 'vitest';
import { looseIncludes, looseRanges, squeeze } from './loose-match';

describe('BUG-404 띄어쓰기를 무시한 찾기', () => {
	it('글이나 검색어 어느 쪽에 띄어쓰기가 있어도 찾는다', () => {
		expect(looseIncludes('알림 함을 연다', '알림함')).toBe(true);
		expect(looseIncludes('알림함을 연다', '알림 함')).toBe(true);
		expect(looseIncludes('알림\n함', '알림함')).toBe(true);
		expect(looseIncludes('Dark Theme', 'darktheme')).toBe(true);
		expect(looseIncludes('알림 카드', '알림함')).toBe(false);
		expect(looseIncludes('무엇이든', '  ')).toBe(false);
	});

	it('원문 위치로 되돌린다 — 사이의 띄어쓰기는 안, 앞뒤는 밖', () => {
		const t = '새 알림 함 열기';
		expect(looseRanges(t, '알림함').map(([a, b]) => t.slice(a, b))).toEqual(['알림 함']);
		expect(looseRanges('알림함', '알림 함')).toEqual([[0, 3]]);
	});

	it('겹치지 않게 / 겹치게', () => {
		expect(looseRanges('aaa', 'aa')).toEqual([[0, 2]]);
		expect(looseRanges('aaa', 'aa', true)).toEqual([
			[0, 2],
			[1, 3]
		]);
	});

	it('소문자화로 길이가 바뀌는 글자가 앞에 있어도 자리가 맞다', () => {
		const t = 'İx 알림 함';
		const [[a, b]] = looseRanges(t, '알림함');
		expect(t.slice(a, b)).toBe('알림 함');
		expect(squeeze(' A b ')).toBe('ab');
	});
});
