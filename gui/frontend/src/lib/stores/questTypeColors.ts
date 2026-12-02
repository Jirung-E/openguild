// BUG-410: 퀘스트 번호 칩의 타입 색(DEV 파랑 · BUG 빨강 …)을 번호만 아는 곳에서도 칠하게.
//
// 팔레트 · 목록 · 보드는 퀘스트를 통째로 받아 `type_color` 가 딸려 오지만, 검색 결과 화면과 작업 기록은 번호와
// 제목만 받는다. 그래서 퀘스트 칩이 모두 기본 파랑(accent)으로 나와 같은 번호가 화면마다 다른 색이었다(admin).
// 타입 목록(prefix → 색)을 받아 두고 번호의 앞부분으로 찾는다.
//
// 관리에서 타입 색을 바꿀 수 있으니 영원히 들고 있지 않는다 — 쓰는 화면이 열릴 때마다 `refreshQuestTypeColors()`
// 로 새로 받는다(같은 때 여러 번 불러도 한 번만 묻는다).

import { writable } from 'svelte/store';
import { metaApi } from '$lib/api/meta';

/** prefix → 색. 아직 못 받았거나 실패하면 비어 있다 — 칩은 기본 색으로 남는다. */
export const questTypeColors = writable<ReadonlyMap<string, string>>(new Map());

let inFlight: Promise<void> | null = null;

export function refreshQuestTypeColors(): Promise<void> {
	inFlight ??= metaApi
		.getQuestTypes()
		.then((types) => questTypeColors.set(new Map(types.map((ty) => [ty.prefix, ty.color]))))
		.catch(() => {})
		.finally(() => (inFlight = null));
	return inFlight;
}

/** `BUG-012` → BUG 타입의 색. 모르는 타입이거나 번호 모양이 아니면 undefined. */
export function typeColorOf(
	colors: ReadonlyMap<string, string>,
	questId: string
): string | undefined {
	const dash = questId.lastIndexOf('-');
	return dash > 0 ? colors.get(questId.slice(0, dash)) : undefined;
}
