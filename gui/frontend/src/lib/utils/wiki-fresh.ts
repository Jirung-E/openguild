/**
 * `[[` 자동완성의 후보 만들기와 다시 읽기를 입력칸들이 함께 쓴다.
 *
 * - BUG-413: 앱을 켜 둔 사이 새로 만든 문서도 뜨게 — `[[` 안이면 문서 목록을 다시 읽는다.
 * - DEV-502: `[[#3` · `[[DEV-001#3` 이면 그 문서의 댓글을 다시 읽는다.
 * 다시 읽기는 2초에 한 번까지다. 돌려준 Promise 가 끝나면 호출부가 후보를 다시 만든다.
 *
 * `here` 는 지금 글이 실릴 문서(`quest:dev-001` 모양)다 — `[[#3` 의 "이 문서". 모르면 null.
 */
import { get } from 'svelte/store';
import { questIndex, freshenIndex } from '$lib/stores/questIndex';
import { cachedComments, freshenComments } from '$lib/stores/commentIndex';
import { commentQuery, wikiMatch, wikiPartial, type WikiMatch } from './textarea-wikilink';

export function wikiAt(value: string, caret: number, here: string | null): WikiMatch | null {
	return wikiMatch(value, caret, get(questIndex), { here, lookup: cachedComments });
}

export function freshenWiki(
	value: string,
	caret: number,
	here: string | null
): Promise<void> | null {
	const partial = wikiPartial(value, caret);
	if (partial === null) return null;
	const cq = commentQuery(partial, get(questIndex), here);
	if (cq) return cq.doc ? freshenComments(cq.doc) : null;
	return freshenIndex();
}
