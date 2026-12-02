// BUG-410: 번호만 아는 곳(검색 결과 · 작업 기록)에서 퀘스트 번호 칩을 타입 색으로 칠하는 저장소.
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { get } from 'svelte/store';

const getQuestTypes = vi.fn();
vi.mock('$lib/api/meta', () => ({ metaApi: { getQuestTypes: () => getQuestTypes() } }));

import { questTypeColors, refreshQuestTypeColors, typeColorOf } from './questTypeColors';

describe('BUG-410 퀘스트 타입 색', () => {
	beforeEach(() => {
		getQuestTypes.mockReset();
		questTypeColors.set(new Map());
	});

	it('번호의 앞부분으로 타입 색을 찾는다 — 모르는 타입 · 번호가 아닌 것은 없음', () => {
		const colors = new Map([
			['BUG', 'red'],
			['MY-T', 'teal']
		]);
		expect(typeColorOf(colors, 'BUG-012')).toBe('red');
		// 타입 앞부분에 '-' 가 있어도 마지막 '-' 앞까지가 타입이다.
		expect(typeColorOf(colors, 'MY-T-003')).toBe('teal');
		expect(typeColorOf(colors, 'DEV-001')).toBeUndefined();
		expect(typeColorOf(colors, 'zoo')).toBeUndefined();
	});

	it('같은 때 여러 번 불러도 한 번만 묻고, 다시 열면 새로 받는다(관리에서 색이 바뀔 수 있다)', async () => {
		getQuestTypes.mockResolvedValue([{ id: 1, prefix: 'BUG', color: 'red', description: null }]);
		await Promise.all([refreshQuestTypeColors(), refreshQuestTypeColors()]);
		expect(getQuestTypes).toHaveBeenCalledTimes(1);
		expect(get(questTypeColors).get('BUG')).toBe('red');

		getQuestTypes.mockResolvedValue([{ id: 1, prefix: 'BUG', color: 'orange', description: null }]);
		await refreshQuestTypeColors();
		expect(getQuestTypes).toHaveBeenCalledTimes(2);
		expect(get(questTypeColors).get('BUG')).toBe('orange');
	});

	it('받지 못하면 그대로 둔다 — 칩은 기본 색', async () => {
		questTypeColors.set(new Map([['BUG', 'red']]));
		getQuestTypes.mockRejectedValue(new Error('down'));
		await refreshQuestTypeColors();
		expect(get(questTypeColors).get('BUG')).toBe('red');
	});
});
