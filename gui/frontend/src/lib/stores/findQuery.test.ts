// BUG-382 · BUG-404: 접힌 댓글을 펼칠지 — 찾기 바와 같은 기준이어야 펼친 뒤 찾기 바가 찾는다.
import { describe, it, expect } from 'vitest';
import { hasFindText } from './findQuery';

describe('hasFindText', () => {
	it('대소문자 · 띄어쓰기를 가리지 않는다', () => {
		expect(hasFindText('새 알림 함을 연다', '알림함')).toBe(true);
		expect(hasFindText('알림함을 연다', '알림 함')).toBe(true);
		expect(hasFindText('Dark Theme', 'darktheme')).toBe(true);
		expect(hasFindText('알림 카드', '알림함')).toBe(false);
		expect(hasFindText('무엇이든', '')).toBe(false);
	});
});

describe('commentNumberOf — DEV-488', () => {
	it('`#번호` 뿐일 때만 번호', async () => {
		const { commentNumberOf } = await import('./findQuery');
		expect(commentNumberOf('#12')).toBe(12);
		expect(commentNumberOf('  # 7 ')).toBe(7);
		expect(commentNumberOf('12')).toBeNull();
		expect(commentNumberOf('#12 글')).toBeNull();
		expect(commentNumberOf('#')).toBeNull();
	});
});
