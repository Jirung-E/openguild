// DEV-495: 듣는 쪽마다 받고, 그만 들으면 안 받는다. 한 쪽이 던져도 다른 쪽은 받는다.
import { describe, it, expect, vi, afterEach } from 'vitest';
import { onGuildChange, __test_only } from './guildChanges';

afterEach(() => __test_only.reset());

describe('guildChanges', () => {
	it('듣는 쪽 모두에게 가고, 그만 들은 쪽은 빠진다', () => {
		const a = vi.fn();
		const b = vi.fn(() => {
			throw new Error('실수');
		});
		const stopA = onGuildChange(a);
		onGuildChange(b);
		const c = { what: 'comments', kind: 'quest', id: 'DEV-001' } as const;
		__test_only.deliver(c);
		expect(a).toHaveBeenCalledWith(c);
		expect(b).toHaveBeenCalledTimes(1);
		stopA();
		__test_only.deliver(c);
		expect(a).toHaveBeenCalledTimes(1);
		expect(b).toHaveBeenCalledTimes(2);
	});

	it('웹이면 서버의 /api/changes 를 하나만 연다', async () => {
		const opened: string[] = [];
		class FakeES {
			constructor(url: string) {
				opened.push(url);
			}
			addEventListener() {}
			close() {}
		}
		vi.stubGlobal('EventSource', FakeES);
		const s1 = onGuildChange(() => {});
		const s2 = onGuildChange(() => {});
		await vi.waitFor(() => expect(opened).toEqual(['/api/changes']));
		s1();
		s2();
		vi.unstubAllGlobals();
	});
});
