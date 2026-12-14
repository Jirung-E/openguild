// BUG-382: 페이지 내 검색(FindBar)의 지금 검색어 — 접혀서 화면에 없는 글을 가진 쪽이 본다.
//
// 찾기는 화면 글자(DOM)만 읽는다. 접힌 댓글은 내용이 아예 그려지지 않아 못 찾았다. 그래서 검색어를 여기
// 두고, 접힌 내용을 가진 컴포넌트(댓글 영역)가 **검색어가 든 것만 잠시 펼친다** — 저장해 둔 접기 상태는
// 그대로이고, 찾기를 닫으면(빈 값) 다시 접힌다. 펼쳐져 DOM 이 바뀌면 찾기 바가 다시 찾는다.
import { writable } from 'svelte/store';
import { looseIncludes } from '$lib/utils/loose-match';

export const findQuery = writable('');

/** 찾기 바와 같은 기준(대소문자 · 띄어쓰기 무시, 부분 일치 — BUG-404)으로 글에 검색어가 있는지. 빈 검색어는 false. */
export function hasFindText(text: string, query: string): boolean {
	return looseIncludes(text, query);
}

// ── DEV-488: `#번호` 로 댓글로 바로 가기 ──
// 댓글 번호(`#12`)는 접기 단추 글자라 찾기가 건너뛴다(BUG-386). 그래서 검색어가 `#번호` 뿐이면 찾기 바가
// "댓글 #12로 가기" 를 띄우고, 댓글 영역이 그 댓글을 펼쳐 그리로 간다. 찾기 바는 어떤 댓글이 있는지 모르니
// 댓글 영역이 지금 가진 번호를 여기 알린다(댓글이 없는 페이지면 비어 있다).

/** 검색어가 `#번호` 뿐이면 그 번호. 앞뒤 · `#` 뒤 띄어쓰기는 괜찮다. */
export function commentNumberOf(query: string): number | null {
	const m = /^\s*#\s*(\d{1,9})\s*$/.exec(query);
	return m ? Number(m[1]) : null;
}

/** 지금 페이지의 댓글 번호들 — 댓글 영역이 채우고, 사라질 때 비운다. */
export const pageCommentIds = writable<ReadonlySet<number>>(new Set());

/**
 * DEV-502: 위 번호들이 어느 문서의 것인지 — `quest:DEV-001` 모양. 댓글을 다 읽은 뒤에만 채운다. 본문의 댓글
 * 링크가 "지금 보는 문서인가" 와 "없는 번호인가" 를 이걸로 가린다.
 */
export const pageCommentDoc = writable<string | null>(null);

/** 그 댓글로 가 달라는 요청. 같은 번호로 다시 가도 알 수 있게 매번 새 객체다. */
export const commentJump = writable<{ id: number } | null>(null);
