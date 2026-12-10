import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { PluginInsteadError } from './pluginInstead';
import {
	detectEnvironment,
	HttpTransport,
	TauriTransport,
	transport,
	__test_only
} from './transport';
import { setRemoteServerUrl } from '$lib/stores/remoteServer';

vi.mock('@tauri-apps/api/core', () => ({
	invoke: vi.fn()
}));
import { invoke } from '@tauri-apps/api/core';
const mockInvoke = invoke as unknown as ReturnType<typeof vi.fn>;

describe('detectEnvironment', () => {
	afterEach(() => {
		const w = window as unknown as Record<string, unknown>;
		delete w.__TAURI__;
		delete w.__TAURI_INTERNALS__;
	});

	it('returns "http" when no Tauri globals present', () => {
		expect(detectEnvironment()).toBe('http');
	});

	it('returns "tauri" when __TAURI_INTERNALS__ is set (Tauri 2.x)', () => {
		(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
		expect(detectEnvironment()).toBe('tauri');
	});

	it('returns "tauri" when __TAURI__ is set (Tauri 1.x compat)', () => {
		(window as unknown as Record<string, unknown>).__TAURI__ = {};
		expect(detectEnvironment()).toBe('tauri');
	});
});

describe('HttpTransport', () => {
	beforeEach(() => {
		vi.unstubAllGlobals();
	});

	function mockFetch(status: number, body: unknown) {
		const text = body === undefined || body === null ? '' : JSON.stringify(body);
		vi.stubGlobal(
			'fetch',
			vi.fn().mockResolvedValue({
				ok: status >= 200 && status < 300,
				status,
				headers: new Headers({ 'content-type': 'application/json' }),
				text: () => Promise.resolve(text),
				json: () => Promise.resolve(body),
				statusText: 'Error'
			})
		);
	}

	it('kind 는 "http"', () => {
		expect(new HttpTransport().kind).toBe('http');
	});

	it('GET 응답 JSON 파싱', async () => {
		mockFetch(200, { hello: 'world' });
		const result = await new HttpTransport().call({ method: 'GET', path: '/api/x' });
		expect(result).toEqual({ hello: 'world' });
	});

	it('POST body 직렬화 + method 정확히', async () => {
		mockFetch(201, { id: 1 });
		await new HttpTransport().call({ method: 'POST', path: '/api/x', body: { foo: 'bar' } });
		const call = vi.mocked(fetch).mock.calls[0];
		const opts = call[1] as RequestInit;
		expect(opts.method).toBe('POST');
		expect(JSON.parse(opts.body as string)).toEqual({ foo: 'bar' });
	});

	it('error 응답은 throw', async () => {
		mockFetch(404, { error: 'not found' });
		await expect(new HttpTransport().call({ method: 'GET', path: '/api/missing' })).rejects.toThrow(
			'not found'
		);
	});

	it('DEV-465: 202 `{instead}` 는 대신 처리함으로 던진다', async () => {
		mockFetch(202, { instead: '세션을 엽니다' });
		const err = await new HttpTransport()
			.call({ method: 'POST', path: '/api/x', body: {} })
			.catch((e: unknown) => e);
		expect(err).toBeInstanceOf(PluginInsteadError);
		expect((err as Error).message).toBe('세션을 엽니다');
	});

	it('204 No Content 는 undefined', async () => {
		vi.stubGlobal(
			'fetch',
			vi.fn().mockResolvedValue({
				ok: true,
				status: 204,
				headers: new Headers(),
				text: () => Promise.resolve('')
			})
		);
		const result = await new HttpTransport().call({ method: 'DELETE', path: '/api/x' });
		expect(result).toBeUndefined();
	});
});

describe('TauriTransport', () => {
	beforeEach(() => {
		mockInvoke.mockReset();
	});

	it('kind 는 "tauri"', () => {
		expect(new TauriTransport().kind).toBe('tauri');
	});

	it('GET /api/quests → list_quests invoke', async () => {
		mockInvoke.mockResolvedValue([{ id: 1 }]);
		const result = await new TauriTransport().call({ method: 'GET', path: '/api/quests' });
		expect(mockInvoke).toHaveBeenCalledWith('list_quests', {});
		expect(result).toEqual([{ id: 1 }]);
	});

	// DEV-277: 예전엔 query string 을 통째로 버려 데스크탑에서만 정렬/필터가
	// 무시됐다(서버 모드는 Query<ListQuery> 로 그대로 받음).
	it('GET /api/quests?sort=updated → query 를 list_quests 로 전달', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({ method: 'GET', path: '/api/quests?sort=updated' });
		expect(mockInvoke).toHaveBeenCalledWith('list_quests', { query: { sort: 'updated' } });
	});

	// BUG-211: 예전엔 `limit: '5'` (문자열) 을 기대했는데, 그게 바로 버그였다.
	// Tauri args 는 JSON 으로 ListQuery 에 역직렬화되므로 정수/bool 은 타입이
	// 맞아야 한다 — 문자열이면 "invalid type: string ..., expected a boolean"
	// 으로 커맨드 자체가 실패한다(데스크톱에서 길드가 안 열렸다).
	it('GET /api/quests?sort=updated&limit=5 → 정수는 number 로 변환', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({
			method: 'GET',
			path: '/api/quests?sort=updated&limit=5'
		});
		expect(mockInvoke).toHaveBeenCalledWith('list_quests', {
			query: { sort: 'updated', limit: 5 }
		});
	});

	it('GET /api/quests?slim=true → bool 은 boolean 으로 변환 (BUG-211)', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({ method: 'GET', path: '/api/quests?slim=true' });
		expect(mockInvoke).toHaveBeenCalledWith('list_quests', { query: { slim: true } });
	});

	it('GET /api/quests/42 → get_quest with id', async () => {
		mockInvoke.mockResolvedValue({ id: 42 });
		await new TauriTransport().call({ method: 'GET', path: '/api/quests/42' });
		expect(mockInvoke).toHaveBeenCalledWith('get_quest', { id: 42 });
	});

	it('POST /api/quests → create_quest with body', async () => {
		mockInvoke.mockResolvedValue({ id: 7 });
		await new TauriTransport().call({
			method: 'POST',
			path: '/api/quests',
			body: { title: 'x', quest_type_id: 1, status_slug: 'open' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('create_quest', {
			body: { title: 'x', quest_type_id: 1, status_slug: 'open' }
		});
	});

	it('PATCH /api/quests/3/status → change_quest_status', async () => {
		mockInvoke.mockResolvedValue({ id: 3 });
		await new TauriTransport().call({
			method: 'PATCH',
			path: '/api/quests/3/status',
			body: { status_slug: 'in_progress' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('change_quest_status', {
			id: 3,
			body: { status_slug: 'in_progress' }
		});
	});

	it('DELETE /api/quests/5?cascade=6,7 → delete_quest with cascade', async () => {
		mockInvoke.mockResolvedValue(null);
		await new TauriTransport().call({ method: 'DELETE', path: '/api/quests/5?cascade=6,7' });
		expect(mockInvoke).toHaveBeenCalledWith('delete_quest', { id: 5, cascade: [6, 7] });
	});

	it('PUT /api/quests/1/position → update_quest_position', async () => {
		mockInvoke.mockResolvedValue({ quest_id: 1, x: 10, y: 20 });
		await new TauriTransport().call({
			method: 'PUT',
			path: '/api/quests/1/position',
			body: { x: 10, y: 20 }
		});
		expect(mockInvoke).toHaveBeenCalledWith('update_quest_position', {
			id: 1,
			body: { x: 10, y: 20 }
		});
	});

	it('GET /api/quest-positions → list_quest_positions', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({ method: 'GET', path: '/api/quest-positions' });
		expect(mockInvoke).toHaveBeenCalledWith('list_quest_positions', {});
	});

	// BUG-284: 같은 경로의 PUT 은 **일괄 저장**이다. 이 매핑이 빠지면 서버에서는
	// 되는데 데스크톱에서만 조용히 안 된다 — 이 저장소가 여러 번 겪은 배선 누락이다.
	// BUG-287: 같은 경로라도 POST 는 붙이기·떼기, PATCH/PUT 은 전체 교체다. 섞이면
	// 데스크톱에서만 남이 붙인 태그가 다시 지워진다.
	// DEV-397: 폴더 옮기기·이름 바꾸기는 같은 PATCH 다 — 배선이 빠지면 데스크톱에서만 조용히
	// 안 된다(이 저장소가 여러 번 겪은 누락).
	it('PATCH /api/library/folders → move_library_folder', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({
			method: 'PATCH',
			path: '/api/library/folders',
			body: { from: '설계', to: '보관/설계' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('move_library_folder', {
			from: '설계',
			to: '보관/설계'
		});
	});

	it('POST .../tags → edit_*_tags (붙이기·떼기)', async () => {
		mockInvoke.mockResolvedValue({});
		const edit = { add: ['a'], remove: ['b'] };
		await new TauriTransport().call({ method: 'POST', path: '/api/quests/7/tags', body: edit });
		expect(mockInvoke).toHaveBeenCalledWith('edit_quest_tags', { id: 7, edit });
		await new TauriTransport().call({
			method: 'POST',
			path: '/api/library/BOOK-003/tags',
			body: edit
		});
		expect(mockInvoke).toHaveBeenCalledWith('edit_book_tags', { bookId: 'BOOK-003', edit });
		await new TauriTransport().call({
			method: 'POST',
			path: '/api/rules/general/tags',
			body: edit
		});
		expect(mockInvoke).toHaveBeenCalledWith('edit_rule_tags', { slug: 'general', edit });
		await new TauriTransport().call({
			method: 'PATCH',
			path: '/api/quests/7/tags',
			body: { tags: ['x'] }
		});
		expect(mockInvoke).toHaveBeenCalledWith('set_quest_tags', { id: 7, tags: ['x'] });
	});

	it('PUT /api/quest-positions → update_quest_positions (일괄)', async () => {
		mockInvoke.mockResolvedValue({ written: 2 });
		const items = [
			{ quest_id: 1, x: 10, y: 20 },
			{ quest_id: 2, x: 30, y: 40 }
		];
		await new TauriTransport().call({ method: 'PUT', path: '/api/quest-positions', body: items });
		expect(mockInvoke).toHaveBeenCalledWith('update_quest_positions', { items });
	});

	it('GET /api/quests/by/DEV-001 → get_quest_by_slug', async () => {
		mockInvoke.mockResolvedValue({ id: 1 });
		await new TauriTransport().call({ method: 'GET', path: '/api/quests/by/DEV-001' });
		expect(mockInvoke).toHaveBeenCalledWith('get_quest_by_slug', { slug: 'DEV-001' });
	});

	it('GET /api/quests/2/candidates?relation=parent → list_quest_candidates', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({
			method: 'GET',
			path: '/api/quests/2/candidates?relation=parent'
		});
		expect(mockInvoke).toHaveBeenCalledWith('list_quest_candidates', {
			id: 2,
			relation: 'parent'
		});
	});

	// DEV-055: quest type 변경.
	it('PATCH /api/quests/42/type → change_quest_type', async () => {
		mockInvoke.mockResolvedValue({});
		await new TauriTransport().call({
			method: 'PATCH',
			path: '/api/quests/42/type',
			body: { new_type_prefix: 'BUG' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('change_quest_type', {
			id: 42,
			body: { new_type_prefix: 'BUG' }
		});
	});

	// DEV-443: 개인 형광펜 — 대상은 쿼리(공백 · 한글이 든 규칙 slug 도 그대로 풀려야 한다).
	it('형광펜 목록 · 칠하기 · 지우기 → list/add/remove_highlight', async () => {
		mockInvoke.mockResolvedValue([]);
		const t = encodeURIComponent('rule:코딩 규칙');
		await new TauriTransport().call({ method: 'GET', path: `/api/highlights?target=${t}` });
		expect(mockInvoke).toHaveBeenCalledWith('list_highlights', { target: 'rule:코딩 규칙' });
		const body = { part: 'body', exact: '글', prefix: '', suffix: '' };
		await new TauriTransport().call({ method: 'POST', path: `/api/highlights?target=${t}`, body });
		expect(mockInvoke).toHaveBeenCalledWith('add_highlight', { target: 'rule:코딩 규칙', body });
		const edit = { remove: ['a'], add: [body] };
		await new TauriTransport().call({
			method: 'POST',
			path: `/api/highlights/edit?target=${t}`,
			body: edit
		});
		expect(mockInvoke).toHaveBeenCalledWith('edit_highlights', {
			target: 'rule:코딩 규칙',
			body: edit
		});
		await new TauriTransport().call({ method: 'DELETE', path: `/api/highlights/abc1?target=${t}` });
		expect(mockInvoke).toHaveBeenCalledWith('remove_highlight', {
			target: 'rule:코딩 규칙',
			id: 'abc1'
		});
	});

	it('POST /api/admin/reindex → admin_reindex', async () => {
		mockInvoke.mockResolvedValue({});
		await new TauriTransport().call({ method: 'POST', path: '/api/admin/reindex' });
		expect(mockInvoke).toHaveBeenCalledWith('admin_reindex', {});
	});

	// DEV-014: admin meta — types / statuses.
	it('GET /api/admin/types → admin_list_types', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({ method: 'GET', path: '/api/admin/types' });
		expect(mockInvoke).toHaveBeenCalledWith('admin_list_types', {});
	});
	it('POST /api/admin/types → admin_create_type', async () => {
		mockInvoke.mockResolvedValue({});
		await new TauriTransport().call({
			method: 'POST',
			path: '/api/admin/types',
			body: { prefix: 'FOO', color: '#000' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('admin_create_type', {
			body: { prefix: 'FOO', color: '#000' }
		});
	});
	it('PATCH /api/admin/types/DEV → admin_update_type', async () => {
		mockInvoke.mockResolvedValue({});
		await new TauriTransport().call({
			method: 'PATCH',
			path: '/api/admin/types/DEV',
			body: { color: '#abc' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('admin_update_type', {
			prefix: 'DEV',
			body: { color: '#abc' }
		});
	});
	it('DELETE /api/admin/types/REQ → admin_delete_type', async () => {
		mockInvoke.mockResolvedValue(undefined);
		await new TauriTransport().call({ method: 'DELETE', path: '/api/admin/types/REQ' });
		expect(mockInvoke).toHaveBeenCalledWith('admin_delete_type', { prefix: 'REQ' });
	});
	it('GET /api/admin/statuses → admin_list_statuses', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({ method: 'GET', path: '/api/admin/statuses' });
		expect(mockInvoke).toHaveBeenCalledWith('admin_list_statuses', {});
	});
	it('PATCH /api/admin/statuses/open → admin_update_status', async () => {
		mockInvoke.mockResolvedValue({});
		await new TauriTransport().call({
			method: 'PATCH',
			path: '/api/admin/statuses/open',
			body: { name_ko: '게시' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('admin_update_status', {
			slug: 'open',
			body: { name_ko: '게시' }
		});
	});
	// BUG-018: update 가 prefix/slug rename 도 통합 — body 안에 new_prefix / new_slug.
	it('PATCH /api/admin/types/DEV (with new_prefix) → admin_update_type', async () => {
		mockInvoke.mockResolvedValue({});
		await new TauriTransport().call({
			method: 'PATCH',
			path: '/api/admin/types/DEV',
			body: { new_prefix: 'CORE', color: '#abc' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('admin_update_type', {
			prefix: 'DEV',
			body: { new_prefix: 'CORE', color: '#abc' }
		});
	});

	it('DELETE /api/admin/statuses/on_hold → admin_delete_status', async () => {
		mockInvoke.mockResolvedValue(undefined);
		await new TauriTransport().call({
			method: 'DELETE',
			path: '/api/admin/statuses/on_hold'
		});
		expect(mockInvoke).toHaveBeenCalledWith('admin_delete_status', { slug: 'on_hold' });
	});

	it('미매핑 path 는 명확한 에러', async () => {
		await expect(
			new TauriTransport().call({ method: 'GET', path: '/api/no-such-thing' })
		).rejects.toThrow(/매핑된 invoke 핸들러 없음/);
	});

	it('invoke 가 string 에러 throw → Error 로 감싸짐', async () => {
		mockInvoke.mockRejectedValue('quest not found');
		await expect(
			new TauriTransport().call({ method: 'GET', path: '/api/quests/999' })
		).rejects.toThrow('quest not found');
	});

	// DEV-152: 첨부 업로드 — 브라우저(server) 모드 지원 매핑.
	// DEV-324: 원본 파일명(name)도 함께 넘어가야 저장 파일명에 남는다.
	it('POST /api/attachments → save_attachment', async () => {
		mockInvoke.mockResolvedValue('attachments/abc.png');
		await new TauriTransport().call({
			method: 'POST',
			path: '/api/attachments',
			body: { data_base64: 'QUJD', ext: 'png', name: '스크린샷.png' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('save_attachment', {
			dataBase64: 'QUJD',
			ext: 'png',
			name: '스크린샷.png'
		});
	});

	it('이름 없는 첨부(붙여넣기)는 name=null 로 넘어간다', async () => {
		mockInvoke.mockResolvedValue('attachments/abc.png');
		await new TauriTransport().call({
			method: 'POST',
			path: '/api/attachments',
			body: { data_base64: 'QUJD', ext: 'png' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('save_attachment', {
			dataBase64: 'QUJD',
			ext: 'png',
			name: null
		});
	});

	it('POST /api/quests/by/DEV-001/attachments → add_quest_attachment', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({
			method: 'POST',
			path: '/api/quests/by/DEV-001/attachments',
			body: { path: 'attachments/abc.png', name: 'pic.png' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('add_quest_attachment', {
			slug: 'DEV-001',
			path: 'attachments/abc.png',
			name: 'pic.png'
		});
	});

	it('DELETE /api/quests/by/DEV-001/attachments?path=... → remove_quest_attachment', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({
			method: 'DELETE',
			path: '/api/quests/by/DEV-001/attachments?path=attachments%2Fabc.png'
		});
		expect(mockInvoke).toHaveBeenCalledWith('remove_quest_attachment', {
			slug: 'DEV-001',
			path: 'attachments/abc.png'
		});
	});

	it('POST /api/campaigns/C-001/attachments → add_campaign_attachment', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({
			method: 'POST',
			path: '/api/campaigns/C-001/attachments',
			body: { path: 'attachments/abc.png', name: 'pic.png' }
		});
		expect(mockInvoke).toHaveBeenCalledWith('add_campaign_attachment', {
			slug: 'C-001',
			path: 'attachments/abc.png',
			name: 'pic.png'
		});
	});

	it('DELETE /api/campaigns/C-001/attachments?path=... → remove_campaign_attachment', async () => {
		mockInvoke.mockResolvedValue([]);
		await new TauriTransport().call({
			method: 'DELETE',
			path: '/api/campaigns/C-001/attachments?path=attachments%2Fabc.png'
		});
		expect(mockInvoke).toHaveBeenCalledWith('remove_campaign_attachment', {
			slug: 'C-001',
			path: 'attachments/abc.png'
		});
	});

	it('DEV-489: 길드에 들어감은 앱 명령으로', () => {
		expect(
			__test_only.routeToInvoke({
				method: 'POST',
				path: '/api/events/entered',
				body: { via: 'app' }
			})
		).toEqual({ cmd: 'fire_guild_entered', args: { via: 'app' } });
	});

	it('routeToInvoke — 댓글 삭제의 ?replies=true 를 넘긴다 (DEV-497)', () => {
		const r = (path: string) => __test_only.routeToInvoke({ method: 'DELETE', path });
		expect(r('/api/quests/by/DEV-001/comments/3')).toEqual({
			cmd: 'delete_comment',
			args: { slug: 'DEV-001', id: 3, replies: false }
		});
		expect(r('/api/quests/by/DEV-001/comments/3?replies=true')).toEqual({
			cmd: 'delete_comment',
			args: { slug: 'DEV-001', id: 3, replies: true }
		});
		expect(r('/api/campaigns/C-001/comments/3?replies=true')).toEqual({
			cmd: 'delete_campaign_comment',
			args: { slug: 'C-001', id: 3, replies: true }
		});
	});

	it('routeToInvoke — meta 양쪽 매핑', () => {
		expect(__test_only.routeToInvoke({ method: 'GET', path: '/api/quest-types' })).toEqual({
			cmd: 'list_quest_types',
			args: {}
		});
		expect(__test_only.routeToInvoke({ method: 'GET', path: '/api/quest-statuses' })).toEqual({
			cmd: 'list_quest_statuses',
			args: {}
		});
	});

	it('routeToInvoke — 캠페인 · 도서관 목록의 쿼리 ?q= 를 코어로 넘긴다 (DEV-452)', () => {
		expect(
			__test_only.routeToInvoke({ method: 'GET', path: '/api/library?q=tag%3A%EC%84%A4%EA%B3%84' })
		).toEqual({ cmd: 'list_books', args: { q: 'tag:설계' } });
		expect(
			__test_only.routeToInvoke({
				method: 'GET',
				path: '/api/campaigns?status=active&q=end%3Aoverdue'
			})
		).toEqual({ cmd: 'list_campaigns', args: { status: 'active', q: 'end:overdue' } });
		expect(__test_only.routeToInvoke({ method: 'GET', path: '/api/campaigns' })).toEqual({
			cmd: 'list_campaigns',
			args: {}
		});
	});

	it('routeToInvoke — 도서관 CRUD 매핑 (DEV-217)', () => {
		expect(__test_only.routeToInvoke({ method: 'GET', path: '/api/library' })).toEqual({
			cmd: 'list_books',
			args: {}
		});
		expect(
			__test_only.routeToInvoke({
				method: 'POST',
				path: '/api/library',
				body: { title: '제목', body: '본문' }
			})
		).toEqual({ cmd: 'create_book', args: { title: '제목', body: '본문', path: '' } });
		expect(__test_only.routeToInvoke({ method: 'GET', path: '/api/library/BOOK-001' })).toEqual({
			cmd: 'get_book',
			args: { bookId: 'BOOK-001' }
		});
		expect(
			__test_only.routeToInvoke({
				method: 'PATCH',
				path: '/api/library/BOOK-001',
				body: { title: '새 제목' }
			})
		).toEqual({
			cmd: 'update_book',
			args: { bookId: 'BOOK-001', title: '새 제목', body: null, path: null, baseBody: null }
		});
		expect(__test_only.routeToInvoke({ method: 'DELETE', path: '/api/library/BOOK-001' })).toEqual({
			cmd: 'delete_book',
			args: { bookId: 'BOOK-001' }
		});
	});

	it('routeToInvoke — 도서관 폴더 매핑 (DEV-239)', () => {
		expect(__test_only.routeToInvoke({ method: 'GET', path: '/api/library/folders' })).toEqual({
			cmd: 'list_library_folders',
			args: {}
		});
		expect(
			__test_only.routeToInvoke({
				method: 'POST',
				path: '/api/library/folders',
				body: { path: '아키텍처' }
			})
		).toEqual({ cmd: 'create_library_folder', args: { path: '아키텍처' } });
		expect(
			__test_only.routeToInvoke({
				method: 'DELETE',
				path: '/api/library/folders?path=아키텍처'
			})
		).toEqual({ cmd: 'delete_library_folder', args: { path: '아키텍처' } });
	});

	it('routeToInvoke — 도서관 첨부 매핑 (DEV-237, book_id 뒤 sub-path 우선 매칭)', () => {
		expect(
			__test_only.routeToInvoke({
				method: 'POST',
				path: '/api/library/BOOK-001/attachments',
				body: { path: 'attachments/a.zip', name: 'a.zip' }
			})
		).toEqual({
			cmd: 'add_book_attachment',
			args: { bookId: 'BOOK-001', path: 'attachments/a.zip', name: 'a.zip' }
		});
		expect(
			__test_only.routeToInvoke({
				method: 'DELETE',
				path: '/api/library/BOOK-001/attachments?path=attachments/a.zip'
			})
		).toEqual({
			cmd: 'remove_book_attachment',
			args: { bookId: 'BOOK-001', path: 'attachments/a.zip' }
		});
		// sub-path 가 있는데 get_book(bookId 만 매칭하는 일반 블록)으로 새지 않는지.
		expect(__test_only.routeToInvoke({ method: 'GET', path: '/api/library/BOOK-001' })).toEqual({
			cmd: 'get_book',
			args: { bookId: 'BOOK-001' }
		});
	});

	it('routeToInvoke — 작업 기록 매핑 (DEV-167)', () => {
		expect(
			__test_only.routeToInvoke({
				method: 'GET',
				path: '/api/worklog?from=2026-07-01&to=2026-07-05'
			})
		).toEqual({ cmd: 'worklog_activities', args: { from: '2026-07-01', to: '2026-07-05' } });
		expect(
			__test_only.routeToInvoke({
				method: 'GET',
				path: '/api/worklog/summary?from=2026-04-13&to=2026-07-05'
			})
		).toEqual({ cmd: 'worklog_summary', args: { from: '2026-04-13', to: '2026-07-05' } });
		expect(
			__test_only.routeToInvoke({
				method: 'GET',
				path: '/api/worklog/notes?from=2026-07-01&to=2026-07-05'
			})
		).toEqual({ cmd: 'worklog_notes', args: { from: '2026-07-01', to: '2026-07-05' } });
		expect(
			__test_only.routeToInvoke({ method: 'GET', path: '/api/worklog/note/2026-07-05' })
		).toEqual({ cmd: 'worklog_note_get', args: { date: '2026-07-05' } });
		expect(
			__test_only.routeToInvoke({
				method: 'PUT',
				path: '/api/worklog/note/2026-07-05',
				body: { content: '노트' }
			})
		).toEqual({ cmd: 'worklog_note_set', args: { date: '2026-07-05', content: '노트' } });
	});

	it('routeToInvoke — 댓글 pin 토글 매핑 (DEV-234, quest/campaign 둘 다)', () => {
		expect(
			__test_only.routeToInvoke({
				method: 'POST',
				path: '/api/quests/by/DEV-001/comments/3/pinned'
			})
		).toEqual({ cmd: 'toggle_comment_pinned', args: { slug: 'DEV-001', id: 3 } });
		expect(
			__test_only.routeToInvoke({
				method: 'POST',
				path: '/api/campaigns/C-001/comments/3/pinned'
			})
		).toEqual({ cmd: 'toggle_campaign_comment_pinned', args: { slug: 'C-001', id: 3 } });
	});
});

// DEV-113 (MVP): 원격 서버 모드 — `transport` (동적 위임)이 Tauri 환경에서도
// remoteServer 가 설정돼 있으면 invoke 대신 그 URL 로 HTTP 호출하는지.
describe('transport (동적 위임, DEV-113 원격 모드)', () => {
	beforeEach(() => {
		mockInvoke.mockReset();
		setRemoteServerUrl(null); // 매 테스트 로컬(기본)로 리셋.
	});
	afterEach(() => {
		const w = window as unknown as Record<string, unknown>;
		delete w.__TAURI__;
		delete w.__TAURI_INTERNALS__;
		setRemoteServerUrl(null);
		vi.unstubAllGlobals();
	});

	it('Tauri 환경 + 원격 URL 미설정 → invoke 사용(기존 동작 그대로)', async () => {
		(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
		mockInvoke.mockResolvedValue([]);
		expect(transport.kind).toBe('tauri');
		await transport.call({ method: 'GET', path: '/api/quests' });
		expect(mockInvoke).toHaveBeenCalledWith('list_quests', {});
	});

	it('Tauri 환경 + 원격 URL 설정 → invoke 대신 그 URL 로 fetch', async () => {
		(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
		setRemoteServerUrl('http://192.168.1.10:3000');
		vi.stubGlobal(
			'fetch',
			vi.fn().mockResolvedValue({
				ok: true,
				status: 200,
				headers: new Headers({ 'content-type': 'application/json' }),
				text: () => Promise.resolve('[]')
			})
		);
		expect(transport.kind).toBe('http');
		await transport.call({ method: 'GET', path: '/api/quests' });
		expect(mockInvoke).not.toHaveBeenCalled();
		const call = vi.mocked(fetch).mock.calls[0];
		expect(call[0]).toBe('http://192.168.1.10:3000/api/quests');
	});

	it('브라우저 환경에선 원격 URL 설정과 무관하게 항상 HTTP(기존 동작)', async () => {
		// Tauri 글로벌 없음 → detectEnvironment()==='http'.
		setRemoteServerUrl('http://192.168.1.10:3000'); // 영향 없어야.
		vi.stubGlobal(
			'fetch',
			vi.fn().mockResolvedValue({
				ok: true,
				status: 200,
				headers: new Headers({ 'content-type': 'application/json' }),
				text: () => Promise.resolve('[]')
			})
		);
		expect(transport.kind).toBe('http');
		await transport.call({ method: 'GET', path: '/api/quests' });
		// 브라우저 모드는 remoteServerUrl 을 안 보고 기존 base(빈 문자열/VITE_API_URL) 사용.
		const call = vi.mocked(fetch).mock.calls[0];
		expect(call[0]).not.toContain('192.168.1.10');
	});
});

// ── BUG-247: 데스크톱 배선 누락 회귀 ──
//
// REQ-009 의 강화 검색이 core/server/cli 범위로만 구현돼, Tauri 경로가 통째로
// 빠져 있었다. 브라우저에서는 멀쩡하고 데스크톱 앱에서만 죽는 부류라 눈에
// 늦게 띈다.
describe('routeToInvoke — 강화 검색 (BUG-247)', () => {
	const route = (path: string) =>
		__test_only.routeToInvoke({ method: 'GET', path } as Parameters<
			typeof __test_only.routeToInvoke
		>[0]);

	it('/api/search 가 search_docs 로 매핑된다', () => {
		const r = route('/api/search?q=%EC%88%98%EB%8B%AC');
		expect(r).not.toBeNull();
		expect(r!.cmd).toBe('search_docs');
		expect(r!.args.q).toBe('수달');
	});

	it('REQ-040: /api/query/highlights 가 query_highlights 로', () => {
		const r = route('/api/query/highlights?q=title%3A%2Fa%2F&of=library');
		expect(r!.cmd).toBe('query_highlights');
		expect(r!.args).toEqual({ q: 'title:/a/', of: 'library' });
	});

	it('/api/comments 가 search_comments 로', () => {
		const r = route('/api/comments?q=author%3Aclaude');
		expect(r!.cmd).toBe('search_comments');
		expect(r!.args).toEqual({ q: 'author:claude' });
	});

	it('in / limit 을 넘긴다', () => {
		const r = route('/api/search?q=x&in=comment,attachment&limit=20');
		expect(r!.args.in).toBe('comment,attachment');
		// limit 은 숫자여야 한다 — 문자열이면 Tauri 쪽 역직렬화가 실패한다.
		expect(r!.args.limit).toBe(20);
	});

	it('in / limit 이 없으면 인자에 넣지 않는다 (커맨드의 Option 기본값 유지)', () => {
		const r = route('/api/search?q=x');
		expect('in' in r!.args).toBe(false);
		expect('limit' in r!.args).toBe(false);
	});
});

describe('LIST_QUERY_BOOLS 가 ListQuery 의 bool 필드와 일치 (BUG-211 / BUG-247)', () => {
	/**
	 * HTTP 경로는 serde_urlencoded 가 `"true"` 를 bool 로 강제 변환하지만 Tauri
	 * 경로는 JSON 역직렬화라 문자열이 오면 그 자리에서 실패한다. 그래서 이
	 * 집합은 Rust 쪽 `ListQuery` 의 bool 필드와 **정확히** 같아야 한다.
	 *
	 * BUG-211 이 이 문제를 잡고 주석까지 남겼는데도, REQ-010 이 필드를 추가하며
	 * 집합을 갱신하지 않아 BUG-247 로 재발했다. 주석이 아니라 테스트로 묶는다.
	 */
	it('두 목록이 정확히 같다', async () => {
		const { readFileSync } = await import('node:fs');
		const { fileURLToPath } = await import('node:url');
		const { dirname, resolve } = await import('node:path');
		const here = dirname(fileURLToPath(import.meta.url));
		// gui/frontend/src/lib/api → 저장소 루트
		const rust = readFileSync(resolve(here, '../../../../../core/src/models/quest.rs'), 'utf8');
		const start = rust.indexOf('pub struct ListQuery');
		expect(start).toBeGreaterThan(-1);
		const body = rust.slice(start, rust.indexOf('\n}', start));
		const rustBools = new Set([...body.matchAll(/pub\s+(\w+)\s*:\s*bool\s*,/g)].map((m) => m[1]));
		expect(rustBools.size).toBeGreaterThan(0);
		expect([...__test_only.LIST_QUERY_BOOLS].sort()).toEqual([...rustBools].sort());
	});
});

// ── DEV-368: invoke 무응답 방어 ──
describe('withInvokeTimeout', () => {
	beforeEach(() => vi.useFakeTimers());
	afterEach(() => vi.useRealTimers());

	it('제때 끝나면 그대로 통과시킨다', async () => {
		const p = __test_only.withInvokeTimeout(Promise.resolve('결과'), 'list_quests');
		await expect(p).resolves.toBe('결과');
	});

	it('거부도 그대로 전달한다', async () => {
		const p = __test_only.withInvokeTimeout(Promise.reject(new Error('원래 에러')), 'list_quests');
		await expect(p).rejects.toThrow('원래 에러');
	});

	/**
	 * 핵심: 패닉한 커맨드는 거부되지도 끝나지도 않는다(실측). 그대로 두면
	 * 호출한 화면이 로딩 상태로 굳는다.
	 */
	it('영영 응답하지 않으면 실패로 바꾼다', async () => {
		const never = new Promise(() => {});
		const p = __test_only.withInvokeTimeout(never, 'search_docs');
		const assertion = expect(p).rejects.toThrow(/search_docs.*응답하지 않았습니다/s);
		await vi.advanceTimersByTimeAsync(__test_only.INVOKE_TIMEOUT_MS + 10);
		await assertion;
	});

	/** 오래 걸리는 게 정상인 커맨드는 기다려 준다 — 잘라내면 그게 버그다. */
	it('제외 목록의 커맨드는 타임아웃하지 않는다', async () => {
		let done!: (v: string) => void;
		const slow = new Promise<string>((r) => (done = r));
		const p = __test_only.withInvokeTimeout(slow, 'admin_reindex');
		await vi.advanceTimersByTimeAsync(__test_only.INVOKE_TIMEOUT_MS * 3);
		done('오래 걸렸지만 성공');
		await expect(p).resolves.toBe('오래 걸렸지만 성공');
	});

	it('제외 목록에 대용량 첨부 / 재색인 / 백업이 들어 있다', () => {
		for (const cmd of ['save_attachment_from_path', 'admin_reindex', 'admin_restore']) {
			expect(__test_only.INVOKE_NO_TIMEOUT.has(cmd)).toBe(true);
		}
	});
});
