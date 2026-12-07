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

	// 탭마다 SSE 를 열면 http:// 연결 6개 한도에 걸려 7번째 탭이 멈춘다 — 대표 탭 하나만 연다.
	describe('탭끼리 나눠 쓰기', () => {
		type Handler = (e: { data: string }) => void;
		let streams: { url: string; on: Record<string, Handler>; closed: boolean }[];
		let channels: {
			name: string;
			sent: unknown[];
			closed: boolean;
			onmessage: ((e: { data: unknown }) => void) | null;
		}[];

		function stubWeb(grant: boolean) {
			streams = [];
			channels = [];
			vi.stubGlobal(
				'EventSource',
				class {
					s = { url: '', on: {} as Record<string, Handler>, closed: false };
					constructor(url: string) {
						this.s.url = url;
						streams.push(this.s);
					}
					addEventListener(k: string, f: Handler) {
						this.s.on[k] = f;
					}
					close() {
						this.s.closed = true;
					}
				}
			);
			vi.stubGlobal(
				'BroadcastChannel',
				class {
					c = {
						name: '',
						sent: [] as unknown[],
						closed: false,
						onmessage: null as ((e: { data: unknown }) => void) | null
					};
					constructor(name: string) {
						this.c.name = name;
						channels.push(this.c);
					}
					set onmessage(f: (e: { data: unknown }) => void) {
						this.c.onmessage = f;
					}
					postMessage(m: unknown) {
						this.c.sent.push(m);
					}
					close() {
						this.c.closed = true;
					}
				}
			);
			const held = { released: false };
			vi.stubGlobal('navigator', {
				locks: {
					request: (_n: string, opts: { signal: AbortSignal }, cb: () => Promise<void>) =>
						grant
							? cb().then(() => {
									held.released = true;
								})
							: new Promise((_, reject) =>
									opts.signal.addEventListener('abort', () => reject(new Error('abort')))
								)
				}
			});
			return held;
		}

		afterEach(() => vi.unstubAllGlobals());

		it('대표 탭은 연결을 하나 열고, 받은 것을 이 탭과 다른 탭에 함께 준다', async () => {
			const held = stubWeb(true);
			const got = vi.fn();
			const stop = onGuildChange(got);
			await vi.waitFor(() => expect(streams).toHaveLength(1));
			expect(got).toHaveBeenCalledWith({ what: 'resync' });
			streams[0].on.change({ data: '{"what":"comments","kind":"quest","id":"DEV-001"}' });
			const c = { what: 'comments', kind: 'quest', id: 'DEV-001' };
			expect(got).toHaveBeenLastCalledWith(c);
			expect(channels[0].sent).toContainEqual(c);
			stop();
			expect(streams[0].closed).toBe(true);
			expect(channels[0].closed).toBe(true);
			await vi.waitFor(() => expect(held.released).toBe(true));
		});

		it('대표가 아닌 탭은 연결을 열지 않고 나눠 받은 것만 듣는다', async () => {
			stubWeb(false);
			const got = vi.fn();
			const stop = onGuildChange(got);
			await vi.waitFor(() => expect(channels).toHaveLength(1));
			const c = { what: 'comments', kind: 'quest', id: 'DEV-002' };
			channels[0].onmessage?.({ data: c });
			expect(got).toHaveBeenCalledWith(c);
			expect(streams).toHaveLength(0);
			stop();
			expect(channels[0].closed).toBe(true);
		});
	});
});
