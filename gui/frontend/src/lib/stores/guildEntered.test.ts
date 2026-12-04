// DEV-489: 길드에 들어갔다고 알리기 — 같은 길드 안의 이동은 거르고, 홈에 나갔다 오면 다시 알린다.
import { describe, it, expect, vi, beforeEach } from 'vitest';

const post = vi.hoisted(() => vi.fn(async () => null));
vi.mock('$lib/api/client', () => ({ api: { post } }));

import { noteGuildEntered, resetGuildEnteredForTest } from './guildEntered';
import { isChildWindow } from './windowKind';

describe('noteGuildEntered (웹)', () => {
	beforeEach(() => {
		post.mockClear();
		resetGuildEnteredForTest();
		isChildWindow.set(false);
	});

	it('처음 한 번만 알리고, 홈에 나갔다 오면 다시', async () => {
		await noteGuildEntered('/');
		await noteGuildEntered('/quests');
		await noteGuildEntered('/rules');
		expect(post).toHaveBeenCalledTimes(1);
		expect(post).toHaveBeenCalledWith('/api/events/entered', { via: 'web' });
		await noteGuildEntered('/welcome');
		await noteGuildEntered('/');
		expect(post).toHaveBeenCalledTimes(2);
	});

	// admin: 플러그인이 길드에 들어감과 새로고침을 구분하지 못했다 — 새로고침은 들어간 것이 아니다.
	it('새로고침(모듈을 새로 읽음)은 다시 알리지 않는다', async () => {
		await noteGuildEntered('/quests/DEV-1');
		expect(post).toHaveBeenCalledTimes(1);
		vi.resetModules();
		const fresh = await import('./guildEntered');
		await fresh.noteGuildEntered('/quests/DEV-1');
		expect(post).toHaveBeenCalledTimes(1);
		// 홈에 나갔다 오는 것은 그대로 다시 들어간 것.
		await fresh.noteGuildEntered('/welcome');
		await fresh.noteGuildEntered('/');
		expect(post).toHaveBeenCalledTimes(2);
	});

	it('새 창으로 연 문서 창은 알리지 않는다', async () => {
		isChildWindow.set(true);
		await noteGuildEntered('/quests/DEV-1');
		expect(post).not.toHaveBeenCalled();
	});
});
