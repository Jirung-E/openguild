/**
 * DEV-495: 길드 파일이 바뀐 것을 듣는다 — 새로고침 없이 댓글이 보이게.
 *
 * 누가 바꿨든(이 창 · 다른 창 · CLI · 에이전트) 코어가 파일을 보고 알린다(`core/src/watch.rs`).
 * - 이 기계의 앱: `watch_guild_changes` 를 한 번 부르고 앱 이벤트 `guild-changed` 를 듣는다.
 * - 웹 · 원격 앱: 서버의 `GET /api/changes`(SSE)를 연다. 끊기면 EventSource 가 스스로 다시 붙는다.
 *
 * 듣는 쪽이 하나라도 있을 때만 연결을 연다. 알림은 "다시 읽어라" 는 신호일 뿐 내용이 아니다.
 */
import { httpBase, isLocalTauri } from '$lib/api/transport';

export interface GuildChange {
	/** `resync` 는 몇 개를 놓쳤다는 뜻 — 보고 있는 것을 전부 다시 읽는다. */
	what: 'comments' | 'resync';
	kind?: 'quest' | 'campaign';
	id?: string;
}

type Listener = (c: GuildChange) => void;

const listeners = new Set<Listener>();
let close: (() => void) | null = null;
let opening = false;

function deliver(c: GuildChange) {
	for (const fn of [...listeners]) {
		try {
			fn(c);
		} catch {
			/* 한 듣는 쪽의 실수가 다른 쪽을 막지 않는다. */
		}
	}
}

async function open(): Promise<void> {
	if (close || opening) return;
	opening = true;
	try {
		if (isLocalTauri()) {
			const { listen } = await import('@tauri-apps/api/event');
			const { invoke } = await import('@tauri-apps/api/core');
			const stop = await listen<GuildChange>('guild-changed', (e) => deliver(e.payload));
			await invoke('watch_guild_changes');
			close = stop;
		} else if (typeof EventSource !== 'undefined') {
			const es = new EventSource(`${httpBase()}/api/changes`);
			es.addEventListener('change', (e) => {
				try {
					deliver(JSON.parse((e as MessageEvent<string>).data) as GuildChange);
				} catch {
					/* 모양이 틀린 것은 버린다. */
				}
			});
			es.addEventListener('resync', () => deliver({ what: 'resync' }));
			close = () => es.close();
		}
	} catch {
		/* 못 열면 예전처럼 다시 열 때 읽는다 — 덤이다. */
	} finally {
		opening = false;
	}
	// 여는 사이 모두 떠났다.
	if (listeners.size === 0) shut();
}

function shut() {
	close?.();
	close = null;
}

/** 바뀐 것을 듣는다. 돌려준 함수로 그만 듣는다. */
export function onGuildChange(fn: Listener): () => void {
	listeners.add(fn);
	void open();
	return () => {
		listeners.delete(fn);
		if (listeners.size === 0 && !opening) shut();
	};
}

/** 시험용 — 연결 없이 알림을 흘린다. */
export const __test_only = { deliver, reset: () => (listeners.clear(), shut()) };
