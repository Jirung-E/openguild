/**
 * API 호출 transport 추상화.
 *
 * 두 환경 지원:
 * - **브라우저 / web GUI**: HTTP (fetch). 현재 동작.
 * - **Tauri desktop** (DEV-001 ~ DEV-006 진입 후): invoke. Rust 측 핸들러 직접 호출.
 *
 * 본 모듈은 환경 감지 + 분기만. 상위 api 모듈 (quests / meta / admin) 의 호출 사이트는
 * `transport.get/post/...` 만 알면 됨.
 *
 * Tauri 측 구현은 DEV-004 에서 실제 invoke 핸들러와 함께 채움. 현재는 명확한 stub.
 */

import type { HttpMethod } from './types';
// DEV-113: 원격 서버 모드 — Tauri 환경에서도 사용자가 설정한 URL 이 있으면
// HTTP 로 우회.
import { getRemoteServerUrl } from '$lib/stores/remoteServer';
import { ASK_CLIENT_HEADER, askClientId } from './askClient';

/** transport 가 처리하는 한 호출의 명세. */
export interface ApiCall {
	method: HttpMethod;
	path: string;
	body?: unknown;
}

/** 백엔드 호출 추상 인터페이스. */
export interface Transport {
	readonly kind: 'http' | 'tauri';
	call<T>(req: ApiCall): Promise<T>;
}

/**
 * 환경 감지 — Tauri 글로벌이 있으면 Tauri, 그 외엔 HTTP.
 * Tauri 2.x 는 `__TAURI_INTERNALS__` 를 우선, 1.x 호환을 위해 `__TAURI__` 도 검사.
 */
export function detectEnvironment(): 'http' | 'tauri' {
	if (typeof window === 'undefined') {
		return 'http'; // SSR / Node 환경
	}
	const w = window as unknown as Record<string, unknown>;
	if ('__TAURI_INTERNALS__' in w || '__TAURI__' in w) {
		return 'tauri';
	}
	return 'http';
}

/**
 * BUG-255: **로컬** Tauri — 데스크톱이면서 원격 서버에 연결돼 있지 않은 상태.
 *
 * "Tauri 인가" 와 "로컬 파일 경로를 써도 되는가" 는 다른 질문이다. 데스크톱
 * 앱이 원격 길드에 접속해 있으면 `invoke` 는 여전히 **로컬** Store 를
 * 건드리므로, 보고 있는 길드와 쓰는 대상이 갈린다.
 *
 * `editor-attach.ts` 가 첨부 업로드용으로 같은 판별을 갖고 있었는데
 * (BUG-168), 캠페인 배너는 `detectEnvironment() === 'tauri'` 만 보고 있어
 * 원격 모드에서 엉뚱한 길드에 쓰고 있었다. 판별을 여기 하나로 모은다.
 */
export function isLocalTauri(): boolean {
	return detectEnvironment() === 'tauri' && !getRemoteServerUrl();
}

// ─────────────────────── HTTP transport ───────────────────────

/**
 * API base URL.
 *
 * 우선순위:
 *   1. `VITE_API_URL` env (build 시점). 설정 시 그 URL.
 *   2. 미설정 시 빈 문자열 → 상대경로 → 같은 origin 서버.
 *
 * 개발: `.env.development` 에서 `VITE_API_URL=http://localhost:3000`.
 * 프로덕션: 같은 도메인이면 미설정으로 OK. 별도 호스팅이면 build 시 지정.
 */
const DEFAULT_HTTP_BASE = (import.meta.env.VITE_API_URL as string | undefined) ?? '';

export class HttpTransport implements Transport {
	readonly kind = 'http' as const;

	// DEV-113: base 를 인자로 받을 수 있게 — 원격 서버 모드(Tauri + 사용자가
	// 입력한 URL)에서도 같은 클래스를 재사용. 기본값은 기존 VITE_API_URL.
	constructor(private base: string = DEFAULT_HTTP_BASE) {}

	/** DEV-321: XHR 로 직접 보내야 하는 경로(업로드 진행률)가 base 를 알아야 한다. */
	get baseUrl(): string {
		return this.base;
	}

	async call<T>(req: ApiCall): Promise<T> {
		const res = await fetch(`${this.base}${req.path}`, {
			method: req.method,
			// DEV-479: 이 창의 이름 — 서버 플러그인의 `ask()` 가 여기로 묻는다.
			headers: { 'Content-Type': 'application/json', [ASK_CLIENT_HEADER]: askClientId },
			body: req.body !== undefined ? JSON.stringify(req.body) : undefined
		});

		if (!res.ok) {
			const err = await res.json().catch(() => ({ error: res.statusText }));
			// DEV-435: 편집 충돌은 무엇이 부딪혔는지를 들고 간다.
			throw (
				editConflictFromHttp(res.status, err) ??
				new Error((err as { error?: string }).error ?? 'request failed')
			);
		}

		// 빈 본문 처리 — 204 또는 content-length 0.
		if (res.status === 204) return undefined as T;
		const contentLength = res.headers.get('content-length');
		if (contentLength === '0') return undefined as T;
		const text = await res.text();
		if (!text) return undefined as T;
		const data = JSON.parse(text) as unknown;
		// DEV-465: 플러그인이 대신 처리했다 — 본문은 만든 것이 아니라 `{"instead"}` 다.
		const instead = pluginInsteadFromHttp(res.status, data);
		if (instead) throw instead;
		return data as T;
	}
}

// ─────────────────────── Tauri transport (stub) ───────────────────────

/**
 * Tauri desktop 환경에서 사용. `@tauri-apps/api` 의 `invoke` 로 Rust 측 핸들러 호출.
 *
 * 라우팅 (DEV-004 확정):
 * HTTP path / method → Tauri invoke 명 + arg 매핑 — `routeToInvoke` 참조.
 * server 의 axum route 정의와 1:1 (cmd 명만 다름). 새 route 추가 시 양쪽 동시 갱신.
 *
 * 에러 처리:
 * - Tauri invoke 가 throw 한 문자열을 `Error` 로 감싸 던짐.
 * - frontend 상위 (api 모듈) 는 환경 무지하게 try/catch.
 */
import { invoke } from '@tauri-apps/api/core';
import { editConflictFromHttp, editConflictFromInvoke } from './editConflict';
import { pluginInsteadFromHttp, pluginInsteadFromInvoke } from './pluginInstead';

/**
 * BUG-211: `ListQuery`(core/src/models/quest.rs) 의 bool / 정수 필드.
 *
 * Tauri 경로는 args 를 JSON 으로 역직렬화하므로 타입이 정확해야 한다.
 * 여기 빠진 필드는 문자열로 넘어가 `invalid type: string "true", expected a
 * boolean` 으로 즉사한다 — **ListQuery 에 필드를 추가하면 여기도 갱신할 것.**
 */
/**
 * `ListQuery` 의 **bool 필드 전부**. HTTP 경로는 serde_urlencoded 가 `"true"` 를
 * bool 로 강제 변환하지만 Tauri 경로는 JSON 역직렬화라 문자열이 오면 그 자리에서
 * 실패한다(`invalid type: string "true", expected a boolean`).
 *
 * BUG-211 이 이 문제를 처음 잡았고, BUG-247 에서 **같은 방식으로 재발**했다 —
 * REQ-010 이 `search_comments` / `search_attachments` 를 추가하며 이 집합을
 * 갱신하지 않아 데스크톱에서만 퀘스트 목록 넓은 검색이 깨졌다. 주석만으로는
 * 두 번째 재발을 못 막았으므로, 이 집합이 `ListQuery` 와 어긋나면 깨지는
 * 테스트를 함께 뒀다(transport.test.ts).
 */
const LIST_QUERY_BOOLS = new Set([
	'title_only',
	'no_parent',
	'has_prereq',
	'no_prereq',
	'has_child',
	'no_child',
	'reverse',
	'slim',
	// REQ-010: 댓글 / 첨부 이름까지 훑는 넓은 검색.
	'search_comments',
	'search_attachments'
]);
const LIST_QUERY_NUMBERS = new Set(['limit', 'offset']);

/** 쿼리스트링 → `list_quests` 의 `query` args (bool / 정수 타입 복원). */
export function questListQueryToArgs(query: URLSearchParams): Record<string, unknown> {
	const q: Record<string, unknown> = {};
	for (const [k, v] of query.entries()) {
		if (LIST_QUERY_BOOLS.has(k)) {
			// serde_urlencoded 가 HTTP 경로에서 받아주는 표기와 맞춘다.
			q[k] = v === '' || v === '1' || v.toLowerCase() === 'true';
		} else if (LIST_QUERY_NUMBERS.has(k)) {
			const n = Number(v);
			// 숫자가 아니면 서버 쪽 에러 메시지를 그대로 보게 두는 편이 낫다.
			q[k] = Number.isFinite(n) ? n : v;
		} else {
			q[k] = v;
		}
	}
	return q;
}

/**
 * DEV-358: 조건부 GET — 서버 ETag 로 신선도를 확인하고, 안 바뀌었으면
 * **이미 파싱해 둔 값을 그대로 재사용**한다.
 *
 * 퀘스트 목록은 상세 → 목록 왕복마다 다시 받고 다시 파싱했다(531건 기준 해제
 * 275KB, 객체 500여 개). 전송량은 gzip 으로 36KB 였지만 **파싱과 객체 생성
 * 비용은 그대로**였고, 목록을 오가는 사용 패턴에서 이게 비용의 대부분이었다.
 *
 * 클라이언트가 무효화를 스스로 관리하지 않는 이유: 원격 모드에서 **다른
 * 클라이언트가 바꾼 변경**을 알 수 없어 "고쳤는데 목록에 안 보인다" 가 된다.
 * 여기서는 매번 서버에 묻고(조건부 요청), 서버가 304 를 줄 때만 재사용한다 —
 * 신선도 판정은 항상 서버 몫이다.
 *
 * Tauri(invoke) 경로는 HTTP 가 아니라 이 함수를 타지 않는다.
 */
const etagCache = new Map<string, { etag: string; data: unknown }>();

/** 테스트/디버그용 — 캐시 비우기. */
export function clearEtagCache(): void {
	etagCache.clear();
}

export async function getWithEtag<T>(path: string): Promise<T> {
	const t = resolveTransport();
	if (!(t instanceof HttpTransport)) {
		// Tauri invoke 경로 — 조건부 요청 개념이 없다.
		return t.call<T>({ method: 'GET', path });
	}
	const url = `${t.baseUrl}${path}`;
	const hit = etagCache.get(url);
	const res = await fetch(url, {
		method: 'GET',
		headers: hit
			? { 'If-None-Match': hit.etag, [ASK_CLIENT_HEADER]: askClientId }
			: { [ASK_CLIENT_HEADER]: askClientId },
		// 브라우저 HTTP 캐시가 우리 대신 304 를 삼켜버리면 위 분기가 죽는다.
		// 우리가 직접 조건부 요청을 관리하므로 브라우저 캐시는 끈다.
		cache: 'no-store'
	});
	if (res.status === 304 && hit) return hit.data as T;
	if (!res.ok) {
		const err = await res.json().catch(() => ({ error: res.statusText }));
		throw (
			editConflictFromHttp(res.status, err) ??
			new Error((err as { error?: string }).error ?? 'request failed')
		);
	}
	const data = (await res.json()) as T;
	const etag = res.headers.get('etag');
	if (etag) etagCache.set(url, { etag, data });
	else etagCache.delete(url);
	return data;
}

/** path + method → (invoke 명, args). 매칭 실패 시 null. */
function routeToInvoke(req: ApiCall): { cmd: string; args: Record<string, unknown> } | null {
	const { method, path, body } = req;

	// query string 분리
	const qIdx = path.indexOf('?');
	const pathOnly = qIdx >= 0 ? path.slice(0, qIdx) : path;
	const query = qIdx >= 0 ? new URLSearchParams(path.slice(qIdx + 1)) : new URLSearchParams();
	const parts = pathOnly.replace(/^\/+/, '').split('/');
	// parts[0] === 'api'

	// ───── 검색 ─────
	// BUG-247: REQ-009 의 범위가 core/server/cli 라 이 배선이 빠져 있었다.
	// 그래서 데스크톱 앱에서는 도서관 첨부 검색(REQ-011)·검색 팔레트의 '넓게'
	// (REQ-012)가 "매핑된 invoke 핸들러 없음" 으로 통째로 죽어 있었다.
	if (method === 'GET' && pathOnly === '/api/search') {
		const args: Record<string, unknown> = { q: query.get('q') ?? '' };
		// `in` 은 Rust 예약어라 커맨드 쪽이 `r#in` — invoke 인자 이름은 `in` 이다.
		const inRaw = query.get('in');
		if (inRaw) args.in = inRaw;
		const limit = query.get('limit');
		if (limit) args.limit = Number(limit);
		return { cmd: 'search_docs', args };
	}

	// REQ-040: 쿼리 결과에 칠할 말.
	if (method === 'GET' && pathOnly === '/api/query/highlights') {
		return {
			cmd: 'query_highlights',
			args: { q: query.get('q') ?? '', of: query.get('of') ?? 'quest' }
		};
	}

	// 길드 전체 댓글 — 화면은 쿼리로만 묻는다.
	if (method === 'GET' && pathOnly === '/api/comments') {
		return { cmd: 'search_comments', args: { q: query.get('q') } };
	}

	// ───── 플러그인 (조회만) ─────
	// DEV-380: 읽기는 transport 를 그대로 탄다 — 그래야 브라우저는 서버에게,
	// 데스크톱은 로컬 Store 에게, 데스크톱+원격은 **원격 서버에게** 묻는다.
	// 즉 화면이 보고 있는 길드와 목록이 항상 같은 길드다(BUG-255 계열 회피).
	// 허용/철회는 여기 없다 — `api/plugins.ts` 가 invoke 를 직접 부르고,
	// 그 경로는 `isLocalTauri()` 로 막혀 있다.
	if (method === 'GET' && pathOnly === '/api/plugins') {
		return { cmd: 'plugin_status', args: {} };
	}

	// ───── meta ─────
	// DEV-016 (multi-file): 다중 길드 규칙.
	if (pathOnly === '/api/rules') {
		if (method === 'GET') return { cmd: 'list_rules', args: {} };
		if (method === 'POST') {
			const b = (body as { slug?: string; content?: string } | undefined) ?? {};
			return {
				cmd: 'create_rule',
				args: { slug: b.slug ?? '', content: b.content ?? '' }
			};
		}
	}
	// DEV-243: /api/rules/{slug}/tags — sub-path 라 일반 slug 블록보다 먼저 검사.
	if (parts[0] === 'api' && parts[1] === 'rules' && parts[2] && parts[3] === 'tags') {
		const slug = decodeURIComponent(parts[2]);
		if (method === 'PUT') {
			const tags = (body as { tags?: string[] } | undefined)?.tags ?? [];
			return { cmd: 'set_rule_tags', args: { slug, tags } };
		}
		if (method === 'POST') return { cmd: 'edit_rule_tags', args: { slug, edit: body ?? {} } };
	}
	// DEV-290: /api/rules/{slug}/history — sub-path 라 일반 slug 블록보다 먼저.
	if (parts[0] === 'api' && parts[1] === 'rules' && parts[2] && parts[3] === 'history') {
		const slug = decodeURIComponent(parts[2]);
		if (method === 'GET') return { cmd: 'rule_history', args: { slug } };
	}
	if (parts[0] === 'api' && parts[1] === 'rules' && parts[2] && !parts[3]) {
		const slug = decodeURIComponent(parts[2]);
		if (method === 'GET') return { cmd: 'get_rule', args: { slug } };
		if (method === 'PUT') {
			const b = (body as { content?: string; base_content?: string | null } | undefined) ?? {};
			// DEV-435: 편집을 시작할 때 본 본문 — 그사이 바뀐 것과 합치거나 같은 줄이면 충돌.
			return {
				cmd: 'set_rule',
				args: { slug, content: b.content ?? '', baseContent: b.base_content ?? null }
			};
		}
		if (method === 'PATCH') {
			const newSlug = (body as { new_slug?: string } | undefined)?.new_slug ?? '';
			return { cmd: 'rename_rule', args: { slug, newSlug } };
		}
		if (method === 'DELETE') {
			return { cmd: 'delete_rule', args: { slug } };
		}
	}
	// DEV-016 legacy 단일 — backward compat.
	if (pathOnly === '/api/rules-single') {
		if (method === 'GET') return { cmd: 'get_rules', args: {} };
		if (method === 'PUT') {
			const content = (body as { content?: string } | undefined)?.content ?? '';
			return { cmd: 'set_rules', args: { content } };
		}
	}

	// DEV-217: 도서관 — server routes/library.rs 와 1:1.
	if (pathOnly === '/api/library') {
		// DEV-452: 쿼리(`?q=`)는 코어가 거른다 — 서버와 같은 값.
		if (method === 'GET') {
			const q = query.get('q');
			return { cmd: 'list_books', args: q ? { q } : {} };
		}
		if (method === 'POST') {
			const b = (body as { title?: string; body?: string; path?: string } | undefined) ?? {};
			return {
				cmd: 'create_book',
				args: { title: b.title ?? '', body: b.body ?? '', path: b.path ?? '' }
			};
		}
	}
	// DEV-239: 도서관 폴더 — bookId 라우트와 겹치지 않도록 `folders` 정적 경로를 먼저 검사.
	if (pathOnly === '/api/library/folders') {
		if (method === 'GET') return { cmd: 'list_library_folders', args: {} };
		if (method === 'POST') {
			const b = (body as { path?: string } | undefined) ?? {};
			return { cmd: 'create_library_folder', args: { path: b.path ?? '' } };
		}
		// DEV-397: 옮기기·이름 바꾸기 — body: { from, to }.
		if (method === 'PATCH') {
			const b = (body as { from?: string; to?: string } | undefined) ?? {};
			return { cmd: 'move_library_folder', args: { from: b.from ?? '', to: b.to ?? '' } };
		}
		if (method === 'DELETE') {
			return { cmd: 'delete_library_folder', args: { path: query.get('path') ?? '' } };
		}
	}
	// DEV-243: /api/library/{bookId}/tags — sub-path 라 일반 bookId 블록보다 먼저 검사.
	if (parts[0] === 'api' && parts[1] === 'library' && parts[2] && parts[3] === 'tags') {
		const bookId = decodeURIComponent(parts[2]);
		if (method === 'PATCH') {
			const tags = (body as { tags?: string[] } | undefined)?.tags ?? [];
			return { cmd: 'set_book_tags', args: { bookId, tags } };
		}
		if (method === 'POST') return { cmd: 'edit_book_tags', args: { bookId, edit: body ?? {} } };
	}
	// DEV-290: /api/library/{bookId}/history — sub-path 라 일반 bookId 블록보다 먼저.
	if (parts[0] === 'api' && parts[1] === 'library' && parts[2] && parts[3] === 'history') {
		const bookId = decodeURIComponent(parts[2]);
		if (method === 'GET') return { cmd: 'library_history', args: { bookId } };
	}
	// DEV-237: /api/library/{bookId}/attachments — book_id 뒤에 sub-path 가 붙는
	// 첫 케이스라 아래 일반 bookId 블록보다 먼저 검사해야 한다(안 그러면
	// GET 등이 parts[3] 를 무시하고 get_book 으로 잘못 매칭됨).
	if (parts[0] === 'api' && parts[1] === 'library' && parts[2] && parts[3] === 'attachments') {
		const bookId = decodeURIComponent(parts[2]);
		if (method === 'POST') {
			const b = (body as { path?: string; name?: string } | undefined) ?? {};
			return {
				cmd: 'add_book_attachment',
				args: { bookId, path: b.path ?? '', name: b.name ?? '' }
			};
		}
		if (method === 'DELETE') {
			return {
				cmd: 'remove_book_attachment',
				args: { bookId, path: query.get('path') ?? '' }
			};
		}
	}
	if (parts[0] === 'api' && parts[1] === 'library' && parts[2] && !parts[3]) {
		const bookId = decodeURIComponent(parts[2]);
		if (method === 'GET') return { cmd: 'get_book', args: { bookId } };
		if (method === 'PATCH') {
			const b =
				(body as
					| {
							title?: string | null;
							body?: string | null;
							path?: string | null;
							base_body?: string | null;
					  }
					| undefined) ?? {};
			return {
				cmd: 'update_book',
				args: {
					bookId,
					title: b.title ?? null,
					body: b.body ?? null,
					path: b.path ?? null,
					// DEV-435
					baseBody: b.base_body ?? null
				}
			};
		}
		if (method === 'DELETE') {
			return { cmd: 'delete_book', args: { bookId } };
		}
	}

	// DEV-167: 작업 기록 — server routes/worklog.rs 와 1:1.
	if (method === 'GET' && pathOnly === '/api/worklog') {
		return {
			cmd: 'worklog_activities',
			args: { from: query.get('from') ?? '', to: query.get('to') ?? '' }
		};
	}
	if (method === 'GET' && pathOnly === '/api/worklog/summary') {
		return {
			cmd: 'worklog_summary',
			args: { from: query.get('from') ?? '', to: query.get('to') ?? '' }
		};
	}
	if (method === 'GET' && pathOnly === '/api/worklog/notes') {
		return {
			cmd: 'worklog_notes',
			args: { from: query.get('from') ?? '', to: query.get('to') ?? '' }
		};
	}
	if (parts[0] === 'api' && parts[1] === 'worklog' && parts[2] === 'note' && parts[3]) {
		const date = decodeURIComponent(parts[3]);
		if (method === 'GET') return { cmd: 'worklog_note_get', args: { date } };
		if (method === 'PUT') {
			const content = (body as { content?: string } | undefined)?.content ?? '';
			return { cmd: 'worklog_note_set', args: { date, content } };
		}
	}

	// REQ-008: `/api/backlinks/{kind}/{id}` — 이 문서를 참조하는 문서.
	{
		const m = pathOnly.match(/^\/api\/backlinks\/([^/]+)\/(.+)$/);
		if (method === 'GET' && m) {
			return {
				cmd: 'list_backlinks',
				args: { kind: decodeURIComponent(m[1]), id: decodeURIComponent(m[2]) }
			};
		}
	}
	if (method === 'GET' && pathOnly === '/api/quest-types') {
		return { cmd: 'list_quest_types', args: {} };
	}
	if (method === 'GET' && pathOnly === '/api/quest-statuses') {
		return { cmd: 'list_quest_statuses', args: {} };
	}

	// ───── list level ─────
	if (method === 'GET' && pathOnly === '/api/quests') {
		// DEV-277: 예전엔 query string 을 통째로 버려(args: {}) 데스크탑에서만
		// 정렬/필터 지정이 무시됐다 — 서버 모드는 Query<ListQuery> 로 그대로
		// 받는데 Tauri 만 달라지는 비대칭. list_quests 커맨드는 이미
		// `query: Option<ListQuery>` 를 받으므로 넘겨주기만 하면 된다.
		// 값이 하나도 없으면 None 과 동일하게 두어 기존 동작 유지.
		//
		// BUG-211: 다만 **타입을 맞춰서** 넘겨야 한다. HTTP 경로는
		// `Query<ListQuery>`(serde_urlencoded)라 `"true"` → bool, `"10"` → i64
		// 로 알아서 강제 변환되지만, Tauri 경로는 이 객체가 JSON 으로 그대로
		// 역직렬화되므로 문자열이 오면 그 자리에서 실패한다:
		//   invalid type: string "true", expected a boolean
		// slim(BUG-210) 때문에 처음 드러났지만 title_only / no_parent / reverse
		// 같은 기존 bool 필터도 데스크탑에선 똑같이 깨져 있었다.
		const q = questListQueryToArgs(query);
		return {
			cmd: 'list_quests',
			args: Object.keys(q).length > 0 ? { query: q } : {}
		};
	}
	if (method === 'POST' && pathOnly === '/api/quests') {
		return { cmd: 'create_quest', args: { body } };
	}
	// ───── DEV-478: 알림함 — 서버의 /api/notices 와 짝 ─────
	if (method === 'GET' && pathOnly === '/api/notices') {
		return { cmd: 'get_notices', args: {} };
	}
	if (method === 'POST' && pathOnly === '/api/notices/seen') {
		return { cmd: 'mark_notices_seen', args: { at: (body as { at: string }).at } };
	}
	// ───── DEV-489: 길드에 들어감 — 서버의 /api/events/entered 와 짝 ─────
	if (method === 'POST' && pathOnly === '/api/events/entered') {
		return { cmd: 'fire_guild_entered', args: { via: (body as { via: string }).via } };
	}
	// ───── DEV-479: 플러그인 확인 창 — 서버의 /api/plugin-asks 와 짝 ─────
	if (method === 'GET' && pathOnly === '/api/plugin-asks') {
		const known = (query.get('known') ?? '')
			.split(',')
			.map((s) => Number(s))
			.filter((n) => Number.isInteger(n) && n > 0);
		return { cmd: 'wait_plugin_asks', args: { known } };
	}
	{
		const m = pathOnly.match(/^\/api\/plugin-asks\/(\d+)$/);
		if (method === 'POST' && m) {
			return {
				cmd: 'answer_plugin_ask',
				args: { id: Number(m[1]), yes: (body as { yes: boolean }).yes }
			};
		}
	}
	if (method === 'POST' && pathOnly === '/api/notices/clear') {
		return { cmd: 'clear_notices', args: {} };
	}
	if (method === 'POST' && pathOnly === '/api/notices/dismiss') {
		const b = body as { at: string; text: string };
		return { cmd: 'dismiss_notice', args: { at: b.at, text: b.text } };
	}
	// ───── DEV-443: 개인 형광펜 — 서버의 /api/highlights 와 짝 ─────
	if (pathOnly === '/api/highlights') {
		const target = query.get('target') ?? '';
		if (method === 'GET') return { cmd: 'list_highlights', args: { target } };
		if (method === 'POST') return { cmd: 'add_highlight', args: { target, body } };
	}
	// BUG-412 · DEV-499: 지우기와 칠하기를 한 번에.
	if (method === 'POST' && pathOnly === '/api/highlights/edit') {
		return { cmd: 'edit_highlights', args: { target: query.get('target') ?? '', body } };
	}
	if (method === 'DELETE' && parts[1] === 'highlights' && parts.length === 3) {
		return {
			cmd: 'remove_highlight',
			args: { target: query.get('target') ?? '', id: decodeURIComponent(parts[2]) }
		};
	}
	if (method === 'GET' && pathOnly === '/api/quest-positions') {
		return { cmd: 'list_quest_positions', args: {} };
	}
	// BUG-284: 여러 위치를 한 번에 — 서버의 PUT /api/quest-positions 와 짝.
	if (method === 'PUT' && pathOnly === '/api/quest-positions') {
		return { cmd: 'update_quest_positions', args: { items: body } };
	}
	if (method === 'GET' && pathOnly === '/api/quest-dependencies') {
		return { cmd: 'list_quest_dependencies', args: {} };
	}
	if (method === 'GET' && pathOnly === '/api/deleted-quests') {
		return { cmd: 'list_deleted_quests', args: {} };
	}

	// ───── /api/quests/by/{slug} ─────
	if (parts[0] === 'api' && parts[1] === 'quests' && parts[2] === 'by' && parts[3]) {
		const slug = decodeURIComponent(parts[3]);
		// DEV-094: /api/quests/by/{slug}/comments — entry 단위 CRUD.
		if (parts[4] === 'comments') {
			// /comments (목록 / 추가)
			if (!parts[5]) {
				if (method === 'GET') return { cmd: 'list_comments', args: { slug } };
				if (method === 'POST') {
					const b =
						(body as
							| {
									author?: string;
									body?: string;
									parent_id?: number | null;
							  }
							| undefined) ?? {};
					return {
						cmd: 'add_comment',
						args: {
							slug,
							author: b.author ?? '',
							body: b.body ?? '',
							// Tauri 의 parent_id 인자 — Option<u64>. null / undefined 둘 다 None.
							parentId: b.parent_id ?? null
						}
					};
				}
			}
			// /comments/{id}/reactions (DEV-108: 이모지 토글)
			if (parts[5] && /^\d+$/.test(parts[5]) && parts[6] === 'reactions' && method === 'POST') {
				const id = Number(parts[5]);
				const rb = (body as { emoji?: string; author?: string } | undefined) ?? {};
				return {
					cmd: 'toggle_comment_reaction',
					args: { slug, id, emoji: rb.emoji ?? '', author: rb.author ?? '' }
				};
			}
			// /comments/{id}/discussion (DEV-142: 토론 플래그 토글)
			if (parts[5] && /^\d+$/.test(parts[5]) && parts[6] === 'discussion' && method === 'POST') {
				return { cmd: 'toggle_comment_discussion', args: { slug, id: Number(parts[5]) } };
			}
			// /comments/{id}/resolved (DEV-142: 토론 resolve 토글)
			if (parts[5] && /^\d+$/.test(parts[5]) && parts[6] === 'resolved' && method === 'POST') {
				return { cmd: 'toggle_comment_resolved', args: { slug, id: Number(parts[5]) } };
			}
			// /comments/{id}/pinned (DEV-234: 상단 고정 토글)
			if (parts[5] && /^\d+$/.test(parts[5]) && parts[6] === 'pinned' && method === 'POST') {
				return { cmd: 'toggle_comment_pinned', args: { slug, id: Number(parts[5]) } };
			}
			// /comments/{id} (수정 / 삭제)
			if (parts[5] && /^\d+$/.test(parts[5]) && !parts[6]) {
				const id = Number(parts[5]);
				if (method === 'PATCH') {
					const b = (body as { body?: string; base_body?: string | null } | undefined) ?? {};
					// DEV-435: 편집을 시작할 때 본 글.
					return {
						cmd: 'update_comment',
						args: { slug, id, body: b.body ?? '', baseBody: b.base_body ?? null }
					};
				}
				if (method === 'DELETE') {
					// DEV-497: ?replies=true — 답글까지.
					return {
						cmd: 'delete_comment',
						args: { slug, id, replies: query.get('replies') === 'true' }
					};
				}
			}
		}
		if (parts[4] === 'memo') {
			if (method === 'GET') return { cmd: 'get_memo', args: { slug } };
			if (method === 'PUT') {
				const content = (body as { content?: string } | undefined)?.content ?? '';
				return { cmd: 'set_memo', args: { slug, content } };
			}
		}
		// DEV-152: .../attachments → add(sidecar 등록) / remove.
		if (parts[4] === 'attachments') {
			if (method === 'POST') {
				const b = (body as { path?: string; name?: string } | undefined) ?? {};
				return {
					cmd: 'add_quest_attachment',
					args: { slug, path: b.path ?? '', name: b.name ?? '' }
				};
			}
			if (method === 'DELETE') {
				return {
					cmd: 'remove_quest_attachment',
					args: { slug, path: query.get('path') ?? '' }
				};
			}
		}
		// 기본 — quest detail by slug.
		if (method === 'GET' && !parts[4]) {
			return { cmd: 'get_quest_by_slug', args: { slug } };
		}
	}

	// ───── /api/quests/{id}/... ─────
	if (parts[0] === 'api' && parts[1] === 'quests' && parts[2] && /^\d+$/.test(parts[2])) {
		const id = Number(parts[2]);
		const sub = parts[3];
		if (!sub) {
			if (method === 'GET') return { cmd: 'get_quest', args: { id } };
			if (method === 'PATCH') return { cmd: 'update_quest', args: { id, body } };
			if (method === 'DELETE') {
				const cascadeStr = query.get('cascade');
				const cascade = cascadeStr
					? cascadeStr
							.split(',')
							.map((s) => Number(s.trim()))
							.filter((n) => Number.isFinite(n))
					: undefined;
				return { cmd: 'delete_quest', args: { id, cascade } };
			}
		}
		if (sub === 'status' && method === 'PATCH') {
			return { cmd: 'change_quest_status', args: { id, body } };
		}
		if (sub === 'parent' && method === 'PATCH') {
			return { cmd: 'change_quest_parent', args: { id, body } };
		}
		// DEV-076 / BUG-031: 희망 / 필수 기한 설정 / 해제.
		if (sub === 'due' && method === 'PATCH') {
			return { cmd: 'set_quest_due_dates', args: { id, body } };
		}
		// DEV-068: tag 전체 교체. body: { tags: string[] }.
		if (sub === 'tags' && method === 'PATCH') {
			const tags = (body as { tags?: string[] } | undefined)?.tags ?? [];
			return { cmd: 'set_quest_tags', args: { id, tags } };
		}
		// BUG-287: 붙이기·떼기. body: { add?, remove? }.
		if (sub === 'tags' && method === 'POST') {
			return { cmd: 'edit_quest_tags', args: { id, edit: body ?? {} } };
		}
		// DEV-055: quest type 변경 (slug 가 바뀜, 다른 quest 파일들도 cascade).
		if (sub === 'type' && method === 'PATCH') {
			return { cmd: 'change_quest_type', args: { id, body } };
		}
		if (sub === 'restore' && method === 'PATCH') {
			return { cmd: 'restore_quest', args: { id } };
		}
		if (sub === 'candidates' && method === 'GET') {
			return { cmd: 'list_quest_candidates', args: { id, relation: query.get('relation') ?? '' } };
		}
		if (sub === 'prerequisites' && method === 'POST') {
			return { cmd: 'add_prerequisite', args: { id, body } };
		}
		if (sub === 'prerequisites' && parts[4] && /^\d+$/.test(parts[4]) && method === 'DELETE') {
			return { cmd: 'remove_prerequisite', args: { id, prereqId: Number(parts[4]) } };
		}
		if (sub === 'position' && method === 'PUT') {
			return { cmd: 'update_quest_position', args: { id, body } };
		}
		if (sub === 'history' && method === 'GET') {
			return { cmd: 'list_quest_history', args: { id } };
		}
		// DEV-011: quest 가 속한 캠페인 목록.
		if (sub === 'campaigns' && method === 'GET') {
			return { cmd: 'list_campaigns_for_quest', args: { questId: id } };
		}
	}

	// ───── admin ─────
	if (method === 'POST' && pathOnly === '/api/admin/snapshot') {
		return { cmd: 'admin_create_snapshot', args: {} };
	}
	if (method === 'GET' && pathOnly === '/api/admin/snapshots') {
		return { cmd: 'admin_list_snapshots', args: {} };
	}
	// DEV-175: DELETE /api/admin/snapshots/{ts}
	if (
		method === 'DELETE' &&
		parts[0] === 'api' &&
		parts[1] === 'admin' &&
		parts[2] === 'snapshots' &&
		parts[3]
	) {
		return { cmd: 'admin_delete_snapshot', args: { ts: decodeURIComponent(parts[3]) } };
	}
	if (method === 'POST' && pathOnly === '/api/admin/restore') {
		return { cmd: 'admin_restore', args: { args: body ?? {} } };
	}
	if (method === 'GET' && pathOnly === '/api/admin/drift') {
		return { cmd: 'admin_check_drift', args: {} };
	}
	if (method === 'POST' && pathOnly === '/api/admin/reindex') {
		return { cmd: 'admin_reindex', args: {} };
	}
	// DEV-162: 런타임 정비.
	if (method === 'POST' && pathOnly === '/api/admin/vacuum') {
		return { cmd: 'admin_vacuum', args: {} };
	}
	if (method === 'GET' && pathOnly === '/api/admin/journal') {
		const c = query.get('count');
		return { cmd: 'admin_journal_tail', args: c != null ? { count: Number(c) } : {} };
	}

	// ───── admin meta (DEV-014) — types ─────
	if (method === 'GET' && pathOnly === '/api/admin/types') {
		return { cmd: 'admin_list_types', args: {} };
	}
	if (method === 'POST' && pathOnly === '/api/admin/types') {
		return { cmd: 'admin_create_type', args: { body } };
	}
	if (parts[0] === 'api' && parts[1] === 'admin' && parts[2] === 'types' && parts[3]) {
		const prefix = decodeURIComponent(parts[3]);
		// BUG-018: rename 은 update 안으로 통합 (body.new_prefix). 별도 sub-resource 제거.
		if (method === 'PATCH') return { cmd: 'admin_update_type', args: { prefix, body } };
		if (method === 'DELETE') return { cmd: 'admin_delete_type', args: { prefix } };
	}
	// ───── admin meta (DEV-014) — statuses ─────
	if (method === 'GET' && pathOnly === '/api/admin/statuses') {
		return { cmd: 'admin_list_statuses', args: {} };
	}
	if (method === 'POST' && pathOnly === '/api/admin/statuses') {
		return { cmd: 'admin_create_status', args: { body } };
	}
	if (parts[0] === 'api' && parts[1] === 'admin' && parts[2] === 'statuses' && parts[3]) {
		const slug = decodeURIComponent(parts[3]);
		// BUG-018: rename 은 update 안으로 통합 (body.new_slug).
		if (method === 'PATCH') return { cmd: 'admin_update_status', args: { slug, body } };
		if (method === 'DELETE') return { cmd: 'admin_delete_status', args: { slug } };
	}
	// DEV-068: tag defs.
	if (method === 'GET' && pathOnly === '/api/tag-defs') {
		return { cmd: 'admin_list_tag_defs', args: {} };
	}
	if (method === 'POST' && pathOnly === '/api/tag-defs') {
		return { cmd: 'admin_upsert_tag_def', args: { body } };
	}
	if (parts[0] === 'api' && parts[1] === 'tag-defs' && parts[2]) {
		const slug = decodeURIComponent(parts[2]);
		if (method === 'DELETE') return { cmd: 'admin_delete_tag_def', args: { slug } };
	}

	// ───── DEV-152: 첨부 업로드(bytes 저장) — slug 와 무관, 단일 endpoint. ─────
	// HTTP body 는 snake_case(server Deserialize 와 1:1) — invoke args 는 Tauri
	// 컨벤션대로 camelCase 로 변환.
	if (method === 'POST' && pathOnly === '/api/attachments') {
		const b = (body as { data_base64?: string; ext?: string; name?: string } | undefined) ?? {};
		return {
			cmd: 'save_attachment',
			// DEV-324: name(원본 파일명)도 넘긴다 — 저장 파일명에 남는다.
			args: { dataBase64: b.data_base64 ?? '', ext: b.ext ?? '', name: b.name ?? null }
		};
	}

	// ───── campaigns (DEV-011) ─────
	// summaries — list 보다 먼저 매칭 (slug 자리에 'summaries' 가 옴).
	// 목록 화면용 전체 summary — `/active` 보다 **먼저** 검사할 필요는 없지만
	// 정적 경로끼리라 순서 무관.
	if (method === 'GET' && pathOnly === '/api/campaigns/summaries') {
		return { cmd: 'list_campaign_all_summaries', args: {} };
	}
	if (method === 'GET' && pathOnly === '/api/campaigns/summaries/active') {
		return { cmd: 'list_campaign_active_summaries', args: {} };
	}
	if (method === 'GET' && pathOnly === '/api/campaigns/summaries/upcoming') {
		const daysStr = query.get('days');
		const days = daysStr ? Number(daysStr) : undefined;
		return {
			cmd: 'list_campaign_upcoming_summaries',
			args: days !== undefined ? { days } : {}
		};
	}
	if (method === 'GET' && pathOnly === '/api/campaigns') {
		const status = query.get('status');
		// DEV-452: 쿼리(`?q=`)도 그대로 — 코어가 거른다.
		const q = query.get('q');
		return {
			cmd: 'list_campaigns',
			args: { ...(status ? { status } : {}), ...(q ? { q } : {}) }
		};
	}
	if (method === 'POST' && pathOnly === '/api/campaigns') {
		return { cmd: 'create_campaign', args: { body } };
	}
	if (parts[0] === 'api' && parts[1] === 'campaigns' && parts[2] && parts[2] !== 'summaries') {
		const slug = decodeURIComponent(parts[2]);
		const sub = parts[3];
		if (!sub) {
			if (method === 'GET') return { cmd: 'get_campaign', args: { slug } };
			if (method === 'PATCH') return { cmd: 'update_campaign', args: { slug, body } };
			if (method === 'DELETE') return { cmd: 'delete_campaign', args: { slug } };
		}
		// DEV-226: 캠페인 변경 이력.
		if (sub === 'history' && method === 'GET') {
			return { cmd: 'campaign_history', args: { slug } };
		}
		// .../quests  → link / unlink
		if (sub === 'quests') {
			if (method === 'POST') return { cmd: 'campaign_link_quest', args: { slug, body } };
			if (parts[4] && method === 'DELETE') {
				return {
					cmd: 'campaign_unlink_quest',
					args: { slug, questSlug: decodeURIComponent(parts[4]) }
				};
			}
		}
		// DEV-100: .../comments / .../memo — quest 댓글과 동일 형식.
		if (sub === 'comments') {
			if (!parts[4]) {
				if (method === 'GET') return { cmd: 'list_campaign_comments', args: { slug } };
				if (method === 'POST') {
					const b =
						(body as { author?: string; body?: string; parent_id?: number | null } | undefined) ??
						{};
					return {
						cmd: 'add_campaign_comment',
						args: {
							slug,
							author: b.author ?? '',
							body: b.body ?? '',
							parentId: b.parent_id ?? null
						}
					};
				}
			}
			if (parts[4] && /^\d+$/.test(parts[4]) && parts[5] === 'reactions' && method === 'POST') {
				const id = Number(parts[4]);
				const rb = (body as { emoji?: string; author?: string } | undefined) ?? {};
				return {
					cmd: 'toggle_campaign_comment_reaction',
					args: { slug, id, emoji: rb.emoji ?? '', author: rb.author ?? '' }
				};
			}
			// DEV-234: /comments/{id}/pinned — 상단 고정 토글.
			if (parts[4] && /^\d+$/.test(parts[4]) && parts[5] === 'pinned' && method === 'POST') {
				return {
					cmd: 'toggle_campaign_comment_pinned',
					args: { slug, id: Number(parts[4]) }
				};
			}
			if (parts[4] && /^\d+$/.test(parts[4]) && !parts[5]) {
				const id = Number(parts[4]);
				if (method === 'PATCH') {
					const b = (body as { body?: string; base_body?: string | null } | undefined) ?? {};
					// DEV-435: 편집을 시작할 때 본 글.
					return {
						cmd: 'update_campaign_comment',
						args: { slug, id, body: b.body ?? '', baseBody: b.base_body ?? null }
					};
				}
				if (method === 'DELETE')
					return {
						cmd: 'delete_campaign_comment',
						args: { slug, id, replies: query.get('replies') === 'true' }
					};
			}
		}
		if (sub === 'memo') {
			if (method === 'GET') return { cmd: 'get_campaign_memo', args: { slug } };
			if (method === 'PUT') {
				const content = (body as { content?: string } | undefined)?.content ?? '';
				return { cmd: 'set_campaign_memo', args: { slug, content } };
			}
		}
		// DEV-152: .../attachments → add(sidecar 등록) / remove.
		if (sub === 'attachments') {
			if (method === 'POST') {
				const b = (body as { path?: string; name?: string } | undefined) ?? {};
				return {
					cmd: 'add_campaign_attachment',
					args: { slug, path: b.path ?? '', name: b.name ?? '' }
				};
			}
			if (method === 'DELETE') {
				return {
					cmd: 'remove_campaign_attachment',
					args: { slug, path: query.get('path') ?? '' }
				};
			}
		}
		// .../checklist  → add / set / rm
		if (sub === 'checklist') {
			if (!parts[4] && method === 'POST') {
				return { cmd: 'campaign_checklist_add', args: { slug, body } };
			}
			if (parts[4] && /^\d+$/.test(parts[4])) {
				const index = Number(parts[4]);
				if (method === 'PATCH') {
					// body: { checked: bool }
					const b = (body as { checked?: boolean } | undefined) ?? {};
					return {
						cmd: 'campaign_checklist_set',
						args: { slug, index, checked: b.checked ?? false }
					};
				}
				if (method === 'DELETE') {
					return { cmd: 'campaign_checklist_rm', args: { slug, index } };
				}
			}
		}
	}

	return null;
}

/**
 * DEV-368: invoke 무응답 방어.
 *
 * Tauri 커맨드가 **패닉하면 invoke 가 거부되지도, 끝나지도 않는다**(실측:
 * 5초 타임아웃을 걸어야 비로소 빠져나온다). 앱과 다른 커맨드는 멀쩡한데
 * 그 promise 만 영영 pending 이라 **호출한 화면이 로딩 상태로 굳는다** —
 * 강화 검색이라면 `wideLoading` 이 영영 true 라 토글만 깜빡이고 결과도
 * 에러 배너도 없다.
 *
 * 근본 대책은 커맨드 실행부에서 unwind 를 잡는 것인데 커맨드가 100개에
 * 가까워 범위가 크다. 여기서는 **화면이 굳는 것**을 막는다 — 대기가 한계를
 * 넘으면 실패로 바꿔 호출부의 기존 에러 처리에 태운다.
 */
const INVOKE_TIMEOUT_MS = 60_000;

/**
 * 시간이 오래 걸리는 게 **정상**인 커맨드 — 타임아웃 제외.
 * 대용량 첨부 복사·재색인·백업/복원은 파일 크기와 길드 규모에 비례한다.
 */
const INVOKE_NO_TIMEOUT = new Set([
	'save_attachment',
	'save_attachment_from_path',
	'add_quest_attachment',
	'add_book_attachment',
	'add_campaign_attachment',
	'copy_guild_file',
	'admin_reindex',
	'admin_vacuum',
	'admin_restore',
	'admin_create_snapshot',
	'open_guild',
	'create_guild'
]);

function withInvokeTimeout<T>(p: Promise<T>, cmd: string): Promise<T> {
	if (INVOKE_NO_TIMEOUT.has(cmd)) return p;
	return new Promise<T>((resolve, reject) => {
		const timer = setTimeout(() => {
			reject(
				new Error(
					`'${cmd}' 가 ${INVOKE_TIMEOUT_MS / 1000}초 동안 응답하지 않았습니다. ` +
						`(커맨드가 패닉했을 수 있습니다 — 앱 로그를 확인해 주세요.)`
				)
			);
		}, INVOKE_TIMEOUT_MS);
		p.then(
			(v) => {
				clearTimeout(timer);
				resolve(v);
			},
			(e) => {
				clearTimeout(timer);
				reject(e);
			}
		);
	});
}

export class TauriTransport implements Transport {
	readonly kind = 'tauri' as const;

	async call<T>(req: ApiCall): Promise<T> {
		const mapped = routeToInvoke(req);
		if (!mapped) {
			throw new Error(
				`TauriTransport: ${req.method} ${req.path} 에 매핑된 invoke 핸들러 없음. ` +
					`transport.ts 의 routeToInvoke 와 gui/src/commands.rs 둘 다 갱신 필요.`
			);
		}
		try {
			// invoke 가 unit (`()`) 반환 시 null. T 로 그대로 캐스팅.
			const result = await withInvokeTimeout(invoke<T>(mapped.cmd, mapped.args), mapped.cmd);
			return result as T;
		} catch (e) {
			// Tauri 가 throw 한 메시지는 보통 string. Error 로 감싸기.
			const msg = typeof e === 'string' ? e : ((e as { message?: string }).message ?? String(e));
			// DEV-435: 편집 충돌 — 서버의 409 와 같은 모양으로 푼다.
			// DEV-465: 플러그인이 대신 처리했다 — 서버의 202 와 같은 것으로 푼다.
			throw editConflictFromInvoke(msg) ?? pluginInsteadFromInvoke(msg) ?? new Error(msg);
		}
	}
}

/** 테스트용 export — routeToInvoke 매핑이 server route 와 일치하는지 검증. */
export const __test_only = {
	routeToInvoke,
	LIST_QUERY_BOOLS,
	INVOKE_TIMEOUT_MS,
	INVOKE_NO_TIMEOUT,
	withInvokeTimeout
};

// ─────────────────────── default ───────────────────────

const tauriTransportInstance = new TauriTransport();
const defaultHttpTransportInstance = new HttpTransport();

/**
 * DEV-113 (MVP): 매 호출마다 현재 모드를 평가 — Tauri 환경이라도 원격 서버
 * URL(remoteServer.ts, 사용자가 설정)이 있으면 그 URL 로 HTTP 호출(invoke 대신).
 * 인증 없음(범위 밖, DEV-021) — 신뢰된 네트워크에서만 사용 권장. 브라우저
 * 모드는 항상 기존 HttpTransport(VITE_API_URL/same-origin), 영향 없음.
 */
function resolveTransport(): Transport {
	if (detectEnvironment() === 'tauri') {
		// 동적 import 가 아니라 평범한 import — 순환 의존 없음(remoteServer.ts 는
		// transport.ts 를 모름). SSR/테스트 환경에서도 안전하도록 try.
		const remote = getRemoteServerUrlSafe();
		if (remote) return new HttpTransport(remote);
		return tauriTransportInstance;
	}
	return defaultHttpTransportInstance;
}

function getRemoteServerUrlSafe(): string | null {
	try {
		return getRemoteServerUrl();
	} catch {
		return null;
	}
}

/** DEV-495: HTTP 로 부를 때의 서버 주소 — 원격 모드면 그 서버, 아니면 같은 출처(`VITE_API_URL`). */
export function httpBase(): string {
	return getRemoteServerUrlSafe() ?? DEFAULT_HTTP_BASE;
}

/** 모듈 로드 시점이 아니라 매 호출 시점에 모드를 재평가하는 위임 객체. */
export const transport: Transport = {
	get kind() {
		return resolveTransport().kind;
	},
	call<T>(req: ApiCall): Promise<T> {
		return resolveTransport().call<T>(req);
	}
};

/**
 * DEV-321: 업로드 **진행률을 관측할 수 있는** POST.
 *
 * `fetch` 는 업로드 진행을 알려주지 않는다(스트리밍 응답은 되지만 요청 본문은
 * 관측 불가) — 그래서 이 한 경로만 `XMLHttpRequest` 로 보낸다. `upload.onprogress`
 * 는 실제 전송된 바이트를 준다.
 *
 * Tauri invoke 경로(로컬 데스크탑)는 진행을 알 방법이 없으므로 기존 호출로
 * 넘긴다 — `onProgress` 가 한 번도 안 불릴 수 있고, 호출부는 그걸 "불확정"
 * 으로 다뤄야 한다. (로컬 데스크탑의 파일 선택은 경로 기반이라 이 경로를 타지
 * 않는다. 붙여넣기/드래그&드랍만 해당.)
 */
export async function postWithUploadProgress<T>(
	path: string,
	body: unknown,
	onProgress?: (sent: number, total: number) => void,
	// DEV-323: 업로드 취소 — abort 되면 요청을 즉시 끊는다. 서버는 body 를 다
	// 받지 못하므로 첨부가 저장되지 않는다(조각 파일도 안 생긴다).
	signal?: AbortSignal
): Promise<T> {
	const t = resolveTransport();
	if (!(t instanceof HttpTransport) || typeof XMLHttpRequest === 'undefined') {
		return t.call<T>({ method: 'POST', path, body });
	}
	if (signal?.aborted) return Promise.reject(new DOMException('aborted', 'AbortError'));
	const url = `${t.baseUrl}${path}`;
	// DEV-337: Blob/File 이면 **원문 그대로** 보낸다(스트리밍 업로드). JSON 이면
	// 기존처럼 직렬화. base64 왕복이 없어 메모리도 전송량도 줄어든다.
	const raw = body instanceof Blob;
	const payload = raw ? (body as Blob) : JSON.stringify(body);
	return new Promise<T>((resolve, reject) => {
		const xhr = new XMLHttpRequest();
		xhr.open('POST', url, true);
		xhr.setRequestHeader('Content-Type', raw ? 'application/octet-stream' : 'application/json');
		xhr.setRequestHeader(ASK_CLIENT_HEADER, askClientId);
		xhr.upload.onprogress = (e) => {
			// lengthComputable 이 false 면 총량을 모른다 — 보고하지 않는다
			// (0 을 total 로 넘기면 호출부에서 0 나눗셈/NaN 이 된다).
			if (e.lengthComputable) onProgress?.(e.loaded, e.total);
		};
		xhr.onload = () => {
			const text = xhr.responseText;
			if (xhr.status < 200 || xhr.status >= 300) {
				let msg = xhr.statusText || 'request failed';
				try {
					msg = (JSON.parse(text) as { error?: string }).error ?? msg;
				} catch {
					/* 본문이 JSON 이 아니면 statusText 유지 */
				}
				reject(new Error(msg));
				return;
			}
			if (xhr.status === 204 || !text) {
				resolve(undefined as T);
				return;
			}
			try {
				resolve(JSON.parse(text) as T);
			} catch {
				reject(new Error('invalid JSON response'));
			}
		};
		xhr.onerror = () => reject(new Error('network error'));
		// DEV-323: 취소는 실패와 구분되어야 한다 — 호출부가 조용히 정리하도록
		// AbortError 로 던진다(에러 배너를 띄우지 않게).
		xhr.onabort = () => reject(new DOMException('aborted', 'AbortError'));
		signal?.addEventListener('abort', () => xhr.abort(), { once: true });
		xhr.send(payload);
	});
}
