/**
 * DEV-502: `[[#3` · `[[DEV-001#3` 자동완성에 쓰는 문서별 댓글 목록.
 *
 * 치는 동안 그 문서의 댓글을 읽어 두고(2초에 한 번까지), 자동완성은 읽어 둔 것으로 바로 만든다.
 */
import { campaignCommentsApi, commentsApi, type CommentEntry } from '$lib/api/comments';
import type { CommentDoc } from '$lib/utils/textarea-wikilink';

const FRESHEN_MS = 2_000;
const cache = new Map<string, CommentEntry[]>();
const lastAt = new Map<string, number>();

const keyOf = (d: CommentDoc) => `${d.kind}:${d.id.toUpperCase()}`;

/** 읽어 둔 댓글 — 아직 없으면 undefined. */
export function cachedComments(d: CommentDoc): CommentEntry[] | undefined {
	return cache.get(keyOf(d));
}

/** 그 문서의 댓글을 다시 읽는다. 2초 안에 또 부르면 null. 못 읽으면 읽어 둔 것을 그대로 둔다. */
export function freshenComments(d: CommentDoc): Promise<void> | null {
	const key = keyOf(d);
	const now = Date.now();
	if (now - (lastAt.get(key) ?? 0) < FRESHEN_MS) return null;
	lastAt.set(key, now);
	const api = d.kind === 'campaign' ? campaignCommentsApi : commentsApi;
	return api
		.listComments(d.id)
		.then((r) => void cache.set(key, r.entries ?? []))
		.catch(() => {});
}

/** 시험용. */
export const __test_only = { reset: () => (cache.clear(), lastAt.clear()) };
