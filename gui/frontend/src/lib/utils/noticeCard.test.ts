// DEV-478: 알림 카드 — 토스트와 알림함 줄이 같은 카드가 되고, 알림함을 열면 떠 있는 카드는 제자리에 남는다.
import { describe, it, expect } from 'vitest';
import type { InboxItem } from '$lib/stores/inbox';
import type { ToastNotif } from '$lib/stores/toast';
import { cardOfItem, cardOfSchema, stackCards, targetOf } from './noticeCard';

const item = (over: Partial<InboxItem>): InboxItem => ({
	key: 'k',
	at: '2026-11-07T10:00:00.000+09:00',
	source: 'plugin',
	text: '',
	error: false,
	unread: false,
	count: 1,
	...over
});
const toast = (over: Partial<ToastNotif>): ToastNotif => ({
	id: 'toast-1',
	kind: 'toast',
	message: '',
	variant: 'info',
	count: 1,
	...over
});

describe('알림 카드', () => {
	it('실패 문장을 보낸 플러그인 · 줄 · 이유로 나눈다', () => {
		const c = cardOfItem(
			item({ source: 'problem', text: "플러그인 'hand' 생성 — `backup()` 는 권한에 없습니다" })
		);
		expect([c.tone, c.kind, c.who, c.failedLine, c.body]).toEqual([
			'problem',
			'problem',
			'hand',
			'생성',
			'`backup()` 는 권한에 없습니다'
		]);
		// 줄 이름이 아니라 문장이면 그대로 제목.
		const s = cardOfItem(
			item({ source: 'problem', text: "플러그인 'p' 시간 기록을 못 적었습니다 — 디스크" })
		);
		expect([s.title, s.failedLine]).toEqual(['시간 기록을 못 적었습니다', undefined]);
	});

	it('첫 줄은 제목, 나머지는 본문, 갈 곳은 번호로', () => {
		const c = cardOfItem(
			item({ plugin: 'daily', text: '오늘의 알림\n세 건', href: '/quests/DEV-1?comment=2' })
		);
		expect([c.who, c.title, c.body, c.target]).toEqual(['daily', '오늘의 알림', '세 건', 'DEV-1']);
		expect(targetOf('/library?id=BOOK-2')).toBe('BOOK-2');
		expect(targetOf('/campaigns/C-3')).toBe('C-3');
		expect(targetOf(undefined)).toBeUndefined();
	});

	it('닫혀 있으면 떠 있는 토스트만, 열면 지나간 줄이 시각 순으로 끼고 떠 있는 것은 같은 key', () => {
		const items = [
			item({
				key: 'b',
				at: '2026-11-07T10:00:02.000+09:00',
				plugin: 'p',
				text: '둘',
				unread: true
			}),
			item({ key: 'a', at: '2026-11-07T10:00:01.000+09:00', plugin: 'p', text: '하나' }),
			item({
				key: 'app',
				at: '2026-11-07T10:00:03.000+09:00',
				source: 'app',
				text: '저장 실패',
				error: true
			})
		];
		const shown = [
			toast({
				id: 'toast-9',
				plugin: 'p',
				text: '둘',
				message: 'p: 둘',
				at: '2026-11-07T01:00:02.100Z'
			})
		];
		const closed = stackCards(shown, items, false);
		expect(closed.map((c) => [c.key, c.unread])).toEqual([['toast-9', true]]);
		const open = stackCards(shown, items, true);
		expect(open.map((c) => c.key)).toEqual(['i-a', 'toast-9', 'i-app']);
		expect(open[2].tone).toBe('problem');
	});

	it('앱 토스트는 알림함 key 로 짝짓고, 성공 알림은 짝 없이 그대로 남는다', () => {
		const items = [item({ key: 'app-1', source: 'app', text: '복사 실패', error: true })];
		const shown = [
			toast({ id: 't1', message: '복사 실패', variant: 'error', inboxKey: 'app-1' }),
			toast({ id: 't2', message: '저장됨', variant: 'success', at: '2026-11-07T01:00:05.000Z' })
		];
		const open = stackCards(shown, items, true);
		expect(open.map((c) => c.key)).toEqual(['t1', 't2']);
		expect(open[0].item?.key).toBe('app-1');
		expect(open[1].item).toBeUndefined();
	});
});

describe('알림함을 연 채 토스트가 사라져도', () => {
	it('같은 알림은 같은 key 로 남는다', () => {
		const items = [item({ key: 'a', plugin: 'p', text: '하나' })];
		const seen = new Map<string, string>();
		const t = toast({ id: 'toast-3', plugin: 'p', text: '하나', message: 'p: 하나' });
		expect(stackCards([t], items, true, seen).map((c) => c.key)).toEqual(['toast-3']);
		expect(stackCards([], items, true, seen).map((c) => c.key)).toEqual(['toast-3']);
	});
});

describe('플러그인이 고른 아이콘', () => {
	it('icon: created 면 무엇이 생긴 카드', () => {
		expect(cardOfItem(item({ plugin: 'p', text: '새 퀘스트', icon: 'created' })).tone).toBe(
			'created'
		);
		expect(cardOfItem(item({ plugin: 'p', text: '그냥' })).tone).toBe('notify');
		const t = toast({ plugin: 'p', text: '새 퀘스트', message: 'p: 새 퀘스트', icon: 'created' });
		expect(stackCards([t], [], false)[0].tone).toBe('created');
	});
});

describe('같은 밀리초에 온 알림', () => {
	it('알림함에 적힌 순서(오래된 것 위)로 놓인다', () => {
		const at = '2026-11-07T10:00:00.000+09:00';
		// 알림함 목록은 최근 것이 먼저 — 셋 → 둘 → 하나 순으로 적혔다.
		const items = ['셋', '둘', '하나'].map((text, k) =>
			item({ key: `k${k}`, at, plugin: 'p', text })
		);
		expect(stackCards([], items, true).map((c) => c.title)).toEqual(['하나', '둘', '셋']);
	});
});

describe('같은 글이 잇달아 와 토스트 하나(×N)로 묶여도', () => {
	it('알림함을 열면 카드 key 가 겹치지 않는다(BUG-401)', () => {
		const seen = new Map<string, string>();
		const t = (count: number) =>
			toast({ id: 'toast-1', plugin: 'p', text: '할 일', message: 'p: 할 일', count });
		const lines = [0, 1, 2].map((k) =>
			item({ key: `g${k}`, at: `2026-11-19T12:0${k}:00.000+09:00`, plugin: 'p', text: '할 일' })
		);
		// 한 줄씩 와서 그때마다 가장 최근 줄과 짝짓는다 — 지나간 줄 셋이 모두 toast-1 을 기억한다.
		for (let n = 1; n <= 3; n++) stackCards([t(n)], lines.slice(0, n).reverse(), false, seen);
		const keys = stackCards([t(3)], [...lines].reverse(), true, seen).map((c) => c.key);
		expect(keys).toHaveLength(3);
		expect(new Set(keys).size).toBe(3);
		expect(keys).toContain('toast-1');
	});

	it('맨 아래 카드를 지우면 남은 카드는 key 가 그대로다 — 위 줄이 지운 카드의 key 를 물려받지 않는다(BUG-414)', () => {
		const seen = new Map<string, string>();
		const t = (count: number) =>
			toast({ id: 'toast-1', plugin: 'p', text: '할 일', message: 'p: 할 일', count });
		const lines = [0, 1, 2].map((k) =>
			item({ key: `g${k}`, at: `2026-11-19T12:0${k}:00.000+09:00`, plugin: 'p', text: '할 일' })
		);
		for (let n = 1; n <= 3; n++) stackCards([t(n)], lines.slice(0, n).reverse(), false, seen);
		const before = stackCards([t(3)], [...lines].reverse(), true, seen).map((c) => c.key);
		expect(before.at(-1)).toBe('toast-1');
		// 맨 아래(toast-1 · g2)를 지웠다 — 토스트도 줄도 없다.
		const after = stackCards([], lines.slice(0, 2).reverse(), true, seen).map((c) => c.key);
		expect(after).toEqual(before.slice(0, -1));
	});
});

describe('카드 안의 할 일 — DEV-486', () => {
	it('떠 있는 알림 · 알림함의 줄 모두 action 을 넘긴다', () => {
		const line = item({ key: 'app-1', source: 'app', text: '새 버전', action: 'update' });
		const t = toast({ id: 'toast-9', message: '새 버전', inboxKey: 'app-1', action: 'update' });
		expect(stackCards([t], [line], false)[0].action).toBe('update');
		expect(stackCards([], [line], true)[0].action).toBe('update');
		expect(stackCards([], [item({ key: 'x', text: '보통' })], true)[0].action).toBeUndefined();
		// 업데이트 알림은 초록(ok) — 떠 있는 것 · 알림함의 줄 · "최신입니다"(할 일 없음) 모두.
		expect(stackCards([t], [line], false)[0].tone).toBe('ok');
		expect(stackCards([], [line], true)[0].tone).toBe('ok');
		expect(
			stackCards(
				[toast({ id: 'toast-8', message: '최신', variant: 'success', tone: 'ok' })],
				[],
				false
			)[0].tone
		).toBe('ok');
		expect(stackCards([], [item({ key: 'x', text: '보통' })], true)[0].tone).toBe('notify');
	});
});

describe('길드 DB 가 앱보다 새로울 때의 경고', () => {
	it('같은 알림 카드로 — 주황 경고, 안에 최신 버전 받기, 버전은 본문에', () => {
		const c = cardOfSchema({
			id: 'schema',
			kind: 'schema',
			binaryVersion: '0.6.0',
			aheadVersions: [42, 43],
			latestKnown: 41
		});
		expect(c.tone).toBe('warn');
		expect(c.kind).toBe('warning');
		expect(c.action).toBe('schema');
		expect(c.body).toContain('v0.6.0');
		expect(c.body).toContain('migration 43 (+1 more)');
		expect(c.body).toContain('migration 41 까지 인식');
	});
});

describe('플러그인 실패 토스트 — BUG-407', () => {
	it('알림함 줄과 같은 실패 카드이고, 열면 그 줄과 짝지어 한 장으로 남는다', () => {
		const text = "플러그인 'hand' 생성 — `backup()` 는 권한에 없습니다";
		const t = toast({ message: text, variant: 'error', problem: true });
		const [shown] = stackCards([t], [], false);
		expect([shown.tone, shown.kind, shown.who, shown.failedLine]).toEqual([
			'problem',
			'problem',
			'hand',
			'생성'
		]);
		const open = stackCards([t], [item({ key: 'p', source: 'problem', text })], true);
		expect(open.map((c) => c.key)).toEqual(['toast-1']);
		expect(open[0].item?.key).toBe('p');
	});
});
