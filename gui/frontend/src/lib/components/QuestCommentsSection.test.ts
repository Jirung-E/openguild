// BUG-178: '토론만'(DEV-213) 필터를 켠 상태에서 '전체 접기'(DEV-190) 가 먹지 않던 회귀.
//
// 원인은 렌더 조건에 `!discussionOnly &&` 가 붙어 있어서 필터가 켜져 있으면 접힘
// 상태(collapsedRoots)를 아예 무시한 것. 필터(무엇을 보여줄지)와 접기(사용자가
// 누른 동작)는 다른 축이므로 필터가 접기를 덮어써선 안 된다.

import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render } from '@testing-library/svelte';
import { readable } from 'svelte/store';
import QuestCommentsSection from './QuestCommentsSection.svelte';
import { commentsApi } from '$lib/api/comments';
import type { CommentEntry } from '$lib/api/comments';
import { findQuery } from '$lib/stores/findQuery';

vi.mock('$app/stores', () => ({
	page: readable({ url: new URL('http://localhost/quests/DEV-001') })
}));

vi.mock('$lib/api/comments', () => {
	const stub = {
		listComments: vi.fn(),
		addComment: vi.fn(),
		updateComment: vi.fn(),
		deleteComment: vi.fn(),
		toggleReaction: vi.fn(),
		toggleDiscussion: vi.fn(),
		toggleResolved: vi.fn(),
		togglePinned: vi.fn(),
		getMemo: vi.fn().mockResolvedValue({ content: null }),
		setMemo: vi.fn()
	};
	return { commentsApi: stub, campaignCommentsApi: stub };
});

function entry(id: number, over: Partial<CommentEntry> = {}): CommentEntry {
	return {
		id,
		ts: '2026-07-30T10:00:00+09:00',
		author: 'admin',
		body: `본문 ${id}`,
		parent_id: null,
		...over
	};
}

// 토론 root(#1) + 그 답글(#2), 일반 root(#3) + 그 답글(#4).
const entries: CommentEntry[] = [
	entry(1, { discussion: true, resolved: false }),
	entry(2, { parent_id: 1 }),
	entry(3),
	entry(4, { parent_id: 3 })
];

/** 렌더 후 목록이 그려질 때까지 기다린다 (listComments 는 async). */
async function renderSection() {
	const view = render(QuestCommentsSection, { props: { slug: 'DEV-001' } });
	await vi.waitFor(() => {
		if (!view.container.querySelector('.entry-list')) throw new Error('목록 미렌더');
	});
	return view;
}

const replyCount = (c: HTMLElement) => c.querySelectorAll('.entry.reply').length;
const threadCount = (c: HTMLElement) => c.querySelectorAll('.thread').length;

describe('QuestCommentsSection — 토론만 + 전체 접기 (BUG-178)', () => {
	beforeEach(() => {
		localStorage.clear();
		vi.mocked(commentsApi.listComments).mockResolvedValue({ entries });
	});

	it('일반 모드에서 전체 접기를 누르면 답글이 접힌다', async () => {
		const { container } = await renderSection();
		expect(replyCount(container)).toBe(2);

		container.querySelector<HTMLButtonElement>('.collapse-all-btn')!.click();
		await vi.waitFor(() => expect(replyCount(container)).toBe(0));
		expect(threadCount(container)).toBe(0);
	});

	it("'토론만' 을 켠 상태에서도 전체 접기가 답글을 접는다", async () => {
		const { container } = await renderSection();

		// 토론 댓글이 1건 있으므로 필터 버튼이 노출된다 (quest scope 전용).
		const filter = container.querySelector<HTMLButtonElement>('.disc-filter-btn');
		expect(filter).not.toBeNull();
		filter!.click();
		// 토론 root(#1) 만 남고, 그 답글(#2) 은 아직 펼쳐진 상태.
		await vi.waitFor(() => expect(replyCount(container)).toBe(1));

		container.querySelector<HTMLButtonElement>('.collapse-all-btn')!.click();
		await vi.waitFor(() => expect(replyCount(container)).toBe(0));
		expect(threadCount(container)).toBe(0);
	});

	it("'토론만' 을 켜기 전에 접어둔 상태가 필터를 켜도 유지된다", async () => {
		const { container } = await renderSection();

		container.querySelector<HTMLButtonElement>('.collapse-all-btn')!.click();
		await vi.waitFor(() => expect(replyCount(container)).toBe(0));

		// 필터를 켠다고 접힘이 풀려서는 안 된다 (BUG-178 의 반대 방향).
		container.querySelector<HTMLButtonElement>('.disc-filter-btn')!.click();
		await vi.waitFor(() => {
			expect(container.querySelectorAll('.entry-card').length).toBe(1);
		});
		expect(replyCount(container)).toBe(0);
	});
});

describe('BUG-382 페이지 내 검색어가 든 접힌 댓글은 잠시 펼친다', () => {
	beforeEach(() => {
		localStorage.clear();
		findQuery.set('');
		vi.mocked(commentsApi.listComments).mockResolvedValue({
			entries: [entry(1), entry(2, { parent_id: 1, body: '답글 바늘' }), entry(3)]
		});
	});

	const bodies = (c: HTMLElement) => c.querySelectorAll('.entry-body').length;

	it('전체 접기 뒤 검색어가 든 답글과 그 스레드만 펼치고, 검색을 닫으면 다시 접는다', async () => {
		const { container } = await renderSection();
		container.querySelector<HTMLButtonElement>('.collapse-all-btn')!.click();
		await vi.waitFor(() => expect(bodies(container)).toBe(0));

		findQuery.set('바늘');
		await vi.waitFor(() => expect(replyCount(container)).toBe(1));
		expect(bodies(container)).toBe(1);
		expect(container.querySelector('.entry-body')!.textContent).toContain('답글 바늘');

		findQuery.set('');
		await vi.waitFor(() => expect(bodies(container)).toBe(0));
		expect(replyCount(container)).toBe(0);
	});

	it('댓글 영역을 통째로 접어도 검색어가 든 댓글이 있으면 펼친다', async () => {
		const { container } = await renderSection();
		container.querySelector<HTMLButtonElement>('.section-toggle')!.click();
		await vi.waitFor(() => expect(container.querySelector('.entry-list')).toBeNull());

		findQuery.set('없는 글');
		await new Promise((r) => setTimeout(r, 20));
		expect(container.querySelector('.entry-list')).toBeNull();

		findQuery.set('바늘');
		await vi.waitFor(() => expect(container.querySelector('.entry-list')).not.toBeNull());
	});
});

describe('QuestCommentsSection — 편집 버튼 포커스 (DEV-475)', () => {
	beforeEach(() => {
		localStorage.clear();
		vi.mocked(commentsApi.listComments).mockResolvedValue({ entries: [entry(1)] });
	});

	it('편집을 누르면 입력칸에 포커스가 가고 글 끝에서 이어 쓴다', async () => {
		const { container } = await renderSection();
		const edit = [...container.querySelectorAll<HTMLButtonElement>('.link-btn')].find((b) =>
			/편집|Edit/.test(b.textContent ?? '')
		)!;
		edit.click();
		await vi.waitFor(() => expect(container.querySelector('.entry textarea')).not.toBeNull());
		const ta = container.querySelector<HTMLTextAreaElement>('.entry textarea')!;
		expect(document.activeElement).toBe(ta);
		expect(ta.value).toBe('본문 1');
		expect(ta.selectionStart).toBe(ta.value.length);
	});
});

describe('BUG-395 댓글을 읽지 못하면 개수를 보이지 않는다', () => {
	it('읽기 실패 문구는 보이고, 제목 옆에 0 이 나오지 않는다', async () => {
		vi.mocked(commentsApi.listComments).mockRejectedValue(
			new Error('DEV-001 파일을 읽지 못했습니다 — 다른 프로그램이 파일을 쓰고 있습니다')
		);
		const view = render(QuestCommentsSection, { props: { slug: 'DEV-001' } });
		await vi.waitFor(() => {
			if (!view.container.querySelector('.state.err')) throw new Error('오류 미렌더');
		});
		expect(view.container.querySelector('.state.err')?.textContent).toContain('읽지 못했습니다');
		expect(view.container.querySelector('.count')).toBeNull();
	});
});

// DEV-493(admin): 답글의 답글이 달린 답글도 접는다 — root 의 접기와 같은 ▶ "답글 n".
describe('DEV-493 답글 단위 접기', () => {
	// root #1 > 답글 #2 > 답글의 답글 #3 · #4(#3 에 단 것 — 2단에 펼쳐진다), 답글 #5(밑에 없음).
	const tree: CommentEntry[] = [
		entry(1),
		entry(2, { parent_id: 1 }),
		entry(3, { parent_id: 2, body: '깊은 바늘' }),
		entry(4, { parent_id: 3, discussion: true, resolved: false }),
		entry(5, { parent_id: 1 })
	];
	beforeEach(() => {
		localStorage.clear();
		findQuery.set('');
		vi.mocked(commentsApi.listComments).mockResolvedValue({ entries: tree });
	});

	const l2Count = (c: HTMLElement) => c.querySelectorAll('.reply-list.l2 .entry.reply').length;

	it('밑에 답글이 있는 답글에만 접기가 있다', async () => {
		const { container } = await renderSection();
		// root #1 · 답글 #2 — 둘. 밑에 없는 #5 와 2단 #3 · #4 에는 없다.
		expect(container.querySelectorAll('.tri-btn').length).toBe(2);
		expect(container.querySelectorAll('.reply-count')[1].textContent).toContain('2');
	});

	it('답글을 접으면 그 밑 2단만 숨고, 접힌 2단에 미해결 토론이 있으면 표시한다', async () => {
		const { container } = await renderSection();
		expect(l2Count(container)).toBe(2);
		container.querySelectorAll<HTMLButtonElement>('.tri-btn')[1].click();
		await vi.waitFor(() => expect(l2Count(container)).toBe(0));
		// #2 · #5 는 그대로 보인다.
		expect(container.querySelectorAll('.entry.reply').length).toBe(2);
		expect(container.querySelectorAll('.disc-flag.unresolved').length).toBeGreaterThan(0);
	});

	it('전체 접기를 펼친 뒤 root 만 펼쳐도 답글 단위로 접힌 채다', async () => {
		const { container } = await renderSection();
		container.querySelector<HTMLButtonElement>('.collapse-all-btn')!.click();
		await vi.waitFor(() => expect(container.querySelectorAll('.entry.reply').length).toBe(0));
		container.querySelectorAll<HTMLButtonElement>('.tri-btn')[0].click();
		await vi.waitFor(() => expect(container.querySelectorAll('.entry.reply').length).toBe(2));
		expect(l2Count(container)).toBe(0);
	});

	it('접은 상태를 기억한다', async () => {
		const first = await renderSection();
		first.container.querySelectorAll<HTMLButtonElement>('.tri-btn')[1].click();
		await vi.waitFor(() => expect(l2Count(first.container)).toBe(0));
		first.unmount();
		const { container } = await renderSection();
		await vi.waitFor(() => expect(container.querySelectorAll('.entry.reply').length).toBe(2));
		expect(l2Count(container)).toBe(0);
	});

	it('페이지 안 찾기에 걸린 2단 답글은 잠깐 펼친다', async () => {
		const { container } = await renderSection();
		container.querySelectorAll<HTMLButtonElement>('.tri-btn')[1].click();
		await vi.waitFor(() => expect(l2Count(container)).toBe(0));
		findQuery.set('깊은바늘');
		await vi.waitFor(() => expect(l2Count(container)).toBe(2));
		findQuery.set('');
		await vi.waitFor(() => expect(l2Count(container)).toBe(0));
	});
});
