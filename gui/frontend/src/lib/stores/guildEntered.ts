// DEV-489: 길드에 들어갔다고 알린다 — 플러그인 이벤트 `guild.entered`.
//
// 앱은 길드를 열 때 · 다른 길드로 바꿀 때 · 원격 서버에 붙을 때, 웹 화면은 처음 열 때 한 번. 같은 길드 안에서
// 화면을 옮기는 것은 들어간 것이 아니다. 홈(웰컴)에 나갔다가 다시 들어가면 다시 들어간 것이다. 새 창으로 연
// 문서 창은 알리지 않는다(같은 길드에 이미 들어가 있다).
//
// 같은 길(`/api/events/entered`)이 로컬 길드면 앱 명령으로(`scope: gui` 플러그인), 원격 · 웹이면 서버로
// (`scope: server` 플러그인 — 그 알림은 이 창으로 온다, DEV-490) 간다.
import { get } from 'svelte/store';
import { api } from '$lib/api/client';
import { detectEnvironment } from '$lib/api/transport';
import { currentGuildId } from './guildIdentity';
import { isChildWindow } from './windowKind';

/** 마지막으로 알린 길드. 홈에 나가면 비운다. */
let last: string | null = null;

/** 화면을 옮긴 뒤 부른다 — 길드가 바뀌었으면(또는 처음이면) 알린다. */
export async function noteGuildEntered(pathname: string): Promise<void> {
	if (get(isChildWindow)) return;
	if (pathname === '/welcome') {
		last = null;
		return;
	}
	const env = detectEnvironment();
	let key: string;
	if (env === 'tauri') {
		const id = await currentGuildId();
		if (!id) return;
		key = id.kind === 'remote' ? `remote:${id.url}` : `local:${id.path}`;
	} else {
		key = 'web';
	}
	if (key === last) return;
	last = key;
	try {
		await api.post('/api/events/entered', { via: env === 'tauri' ? 'app' : 'web' });
	} catch {
		/* 옛 서버(경로 없음) — 플러그인 이벤트는 덤이다. */
	}
}

/** 시험용. */
export function resetGuildEnteredForTest(): void {
	last = null;
}
