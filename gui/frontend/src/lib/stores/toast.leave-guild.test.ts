// BUG-411: 웰컴으로 나가면 그 길드의 알림을 내린다 — 길드와 상관없는 알림은 남긴다.
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { get } from 'svelte/store';

const inboxApi = vi.hoisted(() => ({
	get: vi.fn(async () => ({
		notices: [{ kind: 'notify', plugin: 'p', text: '길드 알림', at: '2026-12-04T00:00:00Z' }],
		unread: 1,
		unread_problems: 0
	})),
	markSeen: vi.fn(async () => ({}))
}));
vi.mock('$lib/api/notices', () => ({ noticesApi: inboxApi }));

import {
	leaveGuildNotices,
	notifications,
	showPluginNotice,
	showPluginProblem,
	showToast,
	upsertNotif
} from './toast';
import { inboxItems, inboxOpen, refreshInbox, resetInboxForTest } from './inbox';

describe('BUG-411 길드를 나가면 그 길드 알림을 내린다', () => {
	beforeEach(() => {
		notifications.set([]);
		resetInboxForTest();
		inboxApi.markSeen.mockClear();
	});

	it('플러그인 알림 · 실패 · 문서로 가는 알림 · 길드 DB 알림은 내리고, 길드와 상관없는 알림은 남긴다', () => {
		showPluginNotice('p', '새 퀘스트', { open: 'DEV-1' });
		showPluginProblem('플러그인 p 가 실패했다');
		showToast('저장했지만 링크', 'info', 0, '/quests/DEV-2');
		showToast('길드를 열 수 없음', 'error', 0);
		upsertNotif({ id: 'update', kind: 'update' });
		upsertNotif({
			id: 'schema',
			kind: 'schema',
			binaryVersion: '1',
			aheadVersions: [2],
			latestKnown: null
		});
		leaveGuildNotices();
		const left = get(notifications).map((n) => (n.kind === 'toast' ? n.message : n.kind));
		expect(left).toEqual(['길드를 열 수 없음', 'update']);
	});

	it('알림함은 닫고 길드 알림을 비운다 — 나간 길드의 읽음은 건드리지 않는다', async () => {
		await refreshInbox();
		showToast('앱 알림', 'error', 0);
		inboxOpen.set(true);
		expect(get(inboxItems).some((i) => i.text === '길드 알림')).toBe(true);
		leaveGuildNotices();
		expect(get(inboxOpen)).toBe(false);
		expect(get(inboxItems).map((i) => i.text)).toEqual(['앱 알림']);
		expect(inboxApi.markSeen).not.toHaveBeenCalled();
	});
});
