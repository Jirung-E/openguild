// DEV-259: 앱의 모든 알림을 우하단 단일 스택으로 통합.
//
// 예전엔 toast(showToast) / UpdateBanner / SchemaAheadBanner 가 각자
// position:fixed 로 같은 우하단에 따로 떠서 겹쳤다. 이제 하나의
// `notifications` 배열(도착순)로 관리하고, NotificationHost(ToastHost)가 한
// 컬럼으로 렌더한다 — 새 알림은 배열 끝에 append → 컬럼 맨 아래(코너)에 뜨고
// 기존 알림은 위로 밀린다. persistent 알림(update/schema)은 안정적 id 로
// upsert 해 상태가 바뀌어도 새로 쌓지 않고 제자리에서 갱신.
//
// 사용(하위호환 유지): import { showToast } from '$lib/stores/toast';

import { get, writable } from 'svelte/store';
import {
	forgetGuildInbox,
	noticeHref,
	recordAppNotice,
	refreshInbox,
	type NoticeAction
} from './inbox';
import { isChildWindow, readLabel } from './windowKind';

export type ToastVariant = 'error' | 'success' | 'info';
export type NotifKind = 'toast' | 'update' | 'schema';

interface NotifBase {
	id: string;
	kind: NotifKind;
}
export interface ToastNotif extends NotifBase {
	kind: 'toast';
	message: string;
	variant: ToastVariant;
	/** 누르면 갈 앱 안 주소. 없으면 눌러도 닫히기만 한다. */
	href?: string;
	/** DEV-266: 중복 억제 — 같은 message+variant 재발생 시 새 카드 대신 이
	 *  값이 올라간다(카드에 ×N 뱃지). */
	count: number;
	/** DEV-478: 뜬 시각(ISO) — 알림함을 열면 지나간 알림과 이 시각 순으로 섞인다. */
	at?: string;
	/** DEV-478: 플러그인 알림이면 보낸 플러그인과 그 글(`message` 는 `플러그인: 글`). */
	plugin?: string;
	text?: string;
	/** 플러그인이 고른 아이콘. */
	icon?: 'created';
	/** DEV-478: 알림함의 같은 알림(앱 알림의 key). 성공 알림은 알림함에 없어 비어 있다. */
	inboxKey?: string;
	/** DEV-486: 카드 안에서 할 일(새 버전 — 릴리스 노트 · 설치 단추). */
	action?: NoticeAction;
	/** DEV-486: 업데이트 알림의 초록 — 할 일이 없는 "최신 버전입니다" 도 새 버전 알림과 같은 색. */
	tone?: 'ok';
	/** BUG-407: 플러그인이 돌다 실패했다 — `message` 는 코어의 실패 문장 그대로(알림함 줄과 같은 글). */
	problem?: boolean;
}
export interface UpdateNotif extends NotifBase {
	kind: 'update';
}
export interface SchemaNotif extends NotifBase {
	kind: 'schema';
	binaryVersion: string;
	aheadVersions: number[];
	latestKnown: number | null;
}
export type Notif = ToastNotif | UpdateNotif | SchemaNotif;

export const notifications = writable<Notif[]>([]);

/** 같은 id 면 제자리에서 교체(도착 순서 유지), 없으면 끝에 추가(=우하단 코너). */
export function upsertNotif(n: Notif) {
	notifications.update((list) => {
		const i = list.findIndex((x) => x.id === n.id);
		if (i >= 0) {
			const copy = [...list];
			copy[i] = n;
			return copy;
		}
		return [...list, n];
	});
}

// DEV-266: 토스트별 자동 소멸 타이머 — 중복 억제 시 수명 리셋에 필요.
const toastTimers = new Map<string, ReturnType<typeof setTimeout>>();

export function dismissNotif(id: string) {
	const timer = toastTimers.get(id);
	if (timer) {
		clearTimeout(timer);
		toastTimers.delete(id);
	}
	notifications.update((list) => list.filter((x) => x.id !== id));
}

let toastSeq = 1;

/** BUG-411: 이 카드는 지금 길드의 일인가 — 플러그인 알림 · 실패, 문서로 가는 알림, 길드 DB 버전 알림. */
function isGuildNotif(n: Notif): boolean {
	if (n.kind === 'schema') return true;
	if (n.kind !== 'toast') return false;
	return !!(n.plugin || n.problem || n.href);
}

/**
 * BUG-411: 길드를 나갔다(웰컴) — 그 길드의 알림을 내린다. 웰컴은 어느 길드에도 있지 않은 곳이라 남아 있으면 어느
 * 길드 일인지 헷갈린다(admin). 길드와 상관없는 알림(새 버전, "길드를 열 수 없음" 같은 앱 알림)은 남긴다 — 웰컴으로
 * 온 까닭을 알려 주는 알림일 수 있다. 알림함은 닫고 길드 알림을 비운다.
 */
export function leaveGuildNotices(): void {
	for (const n of get(notifications)) if (isGuildNotif(n)) dismissNotif(n.id);
	forgetGuildInbox();
}

/**
 * 텍스트 토스트 표시. durationMs<=0 이면 자동 소멸 안 함. 반환: notif id.
 *
 * DEV-266 중복 억제: 같은 message+variant 의 토스트가 이미 떠 있으면 새
 * 카드를 쌓는 대신 그 카드의 count 를 올리고(×N 뱃지) 수명을 리셋한다 —
 * 루프에서 같은 에러가 연발할 때 스택이 같은 문구로 도배되는 것 방지.
 * 갈 곳(`href`)이 다르면 글이 같아도 다른 알림이다.
 */
export function showToast(
	message: string,
	variant: ToastVariant = 'info',
	durationMs = 4000,
	href?: string
): string {
	// DEV-478: 사라져도 알림함에서 다시 본다. "저장됨" 같은 성공 알림은 남기지 않는다.
	const inboxKey =
		variant !== 'success' ? recordAppNotice(message, variant === 'error', href) : undefined;
	if (inboxKey) void forwardAppNotice(message, variant === 'error', href);
	return pushToast(message, variant, durationMs, href, { inboxKey });
}

/** DEV-486: "최신 버전입니다" — 성공 알림(알림함에 안 남음)이되 업데이트 알림과 같은 초록. */
export function showUpToDate(message: string): string {
	return pushToast(message, 'success', 4000, undefined, { tone: 'ok' });
}

/** 토스트만 띄운다 — 알림함에는 안 남긴다(길드 알림은 코어가 이미 적었다). */
function pushToast(
	message: string,
	variant: ToastVariant,
	durationMs: number,
	href?: string,
	extra: Pick<
		ToastNotif,
		'plugin' | 'text' | 'inboxKey' | 'icon' | 'action' | 'tone' | 'problem'
	> = {}
): string {
	let id: string | null = null;
	const at = new Date().toISOString();
	notifications.update((list) => {
		const i = list.findIndex(
			(x) => x.kind === 'toast' && x.message === message && x.variant === variant && x.href === href
		);
		if (i < 0) return list;
		id = list[i].id;
		const copy = [...list];
		const prev = copy[i] as ToastNotif;
		copy[i] = { ...prev, ...extra, at, count: prev.count + 1 };
		return copy;
	});
	if (id === null) {
		id = `toast-${toastSeq++}`;
		upsertNotif({ id, kind: 'toast', message, variant, href, count: 1, at, ...extra });
	}
	const old = toastTimers.get(id);
	if (old) clearTimeout(old);
	if (durationMs > 0) {
		const fixedId = id;
		toastTimers.set(
			fixedId,
			setTimeout(() => dismissNotif(fixedId), durationMs)
		);
	}
	return id;
}

/** DEV-486: 새 버전 알림 — 알림함의 줄. 같은 버전은 한 줄만 남긴다. */
let updateNotice: { version: string; key: string } | null = null;

/**
 * DEV-486: 새 버전이 있다 — 닫을 때까지 남는 알림으로 띄우고 알림함에도 남긴다. 카드 안에 릴리스 노트 · 설치
 * 단추가 있다(`action: 'update'`). 같은 버전을 다시 확인해도 알림함에 줄을 더 쌓지 않고, 이미 떠 있으면 그대로 둔다.
 */
export function showUpdateNotice(version: string, message: string): void {
	if (updateNotice?.version !== version) {
		updateNotice = { version, key: recordAppNotice(message, false, undefined, 'update') };
	}
	// 앞 버전의 알림이 떠 있으면 거둔다(알림함의 줄은 남는다).
	let showing = false;
	for (const n of get(notifications)) {
		if (n.kind !== 'toast' || n.action !== 'update') continue;
		if (n.message === message) showing = true;
		else dismissNotif(n.id);
	}
	if (showing) return;
	pushToast(message, 'info', 0, undefined, { inboxKey: updateNotice.key, action: 'update' });
}

/** 플러그인 `notify` 의 옵션. 값은 코어가 부를 때 검사했다. */
export interface PluginNoticeOptions {
	seconds?: number;
	open?: string;
	comment?: number;
	icon?: 'created';
}

// DEV-478: 알림함과 같이 쓴다 — 거기로 옮겼다.
export { noticeHref };

/** 플러그인이 보낸 알림을 띄운다. `seconds` 가 0 이면 닫을 때까지, 없으면 기본 시간. */
export function showPluginNotice(
	plugin: string,
	text: string,
	options: PluginNoticeOptions = {}
): string {
	const ms = options.seconds === undefined ? 4000 : options.seconds * 1000;
	return pushToast(`${plugin}: ${text}`, 'info', ms, noticeHref(options), {
		plugin,
		text,
		icon: options.icon
	});
}

/**
 * BUG-407: 플러그인 실패를 띄운다 — 알림함 줄과 같은 실패 카드로. 알림함에는 코어가 이미 적었다. DEV-478 때는
 * 시끄럽다고 종만 빨갛게 했는데, 그러면 실패한 줄 모르고 지나갔다. 같은 실패가 잇달아 나면 한 카드(×N)로 묶인다.
 */
export function showPluginProblem(text: string): string {
	return pushToast(text, 'error', 8000, undefined, { problem: true });
}

// ── DEV-266: 표시 상한 + 우선순위 ────────────────────────────────────
// 동시 다발 알림이 스택을 무한정 키우지 않게 최대 표시 개수를 두고,
// 넘치면 "+N개 더" 축약 칩으로 접는다.
export const MAX_VISIBLE_NOTIFS = 5;

/**
 * 표시 목록 계산 (호스트/테스트 공용 순수 함수). 반환 배열 = 위→아래(코너).
 *
 * 정렬: persistent(update/schema)는 항상 코너쪽(맨 아래) — 오래 떠 있는
 * 카드가 토스트 출입에 따라 위치가 튀지 않게 고정. 토스트는 도착순(새것이
 * persistent 바로 위).
 *
 * 상한: expanded 가 아니면 MAX_VISIBLE_NOTIFS 개까지만. 초과분은 우선순위
 * 낮은 것부터 숨김 — 오래된 info/success 토스트 순. error 토스트와
 * persistent 는 숨기지 않는다(상한을 넘더라도 유지 — error > warning/
 * persistent > info 정책).
 */
export function computeVisible(
	list: Notif[],
	expanded: boolean
): { visible: Notif[]; hidden: number } {
	const toasts = list.filter((n) => n.kind === 'toast') as ToastNotif[];
	const persistent = list.filter((n) => n.kind !== 'toast');
	const ordered: Notif[] = [...toasts, ...persistent];
	if (expanded || ordered.length <= MAX_VISIBLE_NOTIFS) {
		return { visible: ordered, hidden: 0 };
	}
	const overBy = ordered.length - MAX_VISIBLE_NOTIFS;
	const hideIds = new Set<string>();
	for (const tn of toasts) {
		if (hideIds.size >= overBy) break;
		if (tn.variant !== 'error') hideIds.add(tn.id);
	}
	return { visible: ordered.filter((n) => !hideIds.has(n.id)), hidden: hideIds.size };
}

// ── SchemaAheadBanner(BUG-041/BUG-139) 닫힘 영속화 ──────────────────
// 같은 ahead 셋 + 같은 binary 에 대해 한 번 닫으면 다시 안 뜨게 signature 저장.
const SCHEMA_DISMISS_KEY = 'openguild.schemaAheadBannerDismissed';

export function schemaSig(binaryVersion: string, ahead: number[]): string {
	return `${binaryVersion}|${ahead.join(',')}`;
}
export function isSchemaDismissed(sig: string): boolean {
	try {
		return localStorage.getItem(SCHEMA_DISMISS_KEY) === sig;
	} catch {
		return false;
	}
}
/** 스키마 알림 닫기 — signature 저장 + 스택에서 제거. */
export function dismissSchema(sig: string) {
	try {
		localStorage.setItem(SCHEMA_DISMISS_KEY, sig);
	} catch {
		/* ignore */
	}
	dismissNotif('schema');
}

/** 다른 창에서 난 앱 알림 — `app-notice` 이벤트의 모양. */
interface AppNoticeEvent {
	from: string;
	text: string;
	error: boolean;
	href?: string;
}

/**
 * 앱 알림을 다른 창에도 알린다. 앱 알림은 창마다 메모리에만 있어, 알림함이 없는 자식 창(새 창으로 연 문서)에서 난
 * 저장 실패 같은 알림은 알림함에 안 남았다. 앱이 아니면(웹) 창이 하나라 할 일이 없다.
 */
async function forwardAppNotice(text: string, error: boolean, href?: string): Promise<void> {
	const from = readLabel();
	if (!from) return;
	try {
		const { emit } = await import('@tauri-apps/api/event');
		await emit('app-notice', { from, text, error, href } satisfies AppNoticeEvent);
	} catch {
		/* 알림함은 덤이다. */
	}
}

/** 앱이 보내는 플러그인 알림을 받는다. 모양은 `gui/src/lib.rs` 의 `notice_payload` 와 같다. */
export async function listenPluginNotices(): Promise<() => void> {
	const { listen } = await import('@tauri-apps/api/event');
	type Payload = { plugin: string; text: string; options?: PluginNoticeOptions };
	const stopNotify = await listen<Payload>('plugin-notify', (e) => {
		showPluginNotice(e.payload.plugin, e.payload.text, e.payload.options);
		void refreshInbox();
	});
	// 듣기 전에 난 것 — 앱은 길드를 화면보다 먼저 열고, 시간마다 도는 줄은 그 몇 초 뒤에 돈다. 화면이 늦게 뜨면
	// 그 알림이 버려져 "하루 한 번" 알림이 그날 안 왔다. 앱이 모아 둔 것을 듣기 시작한 뒤에 받아 간다.
	try {
		const { invoke } = await import('@tauri-apps/api/core');
		const early = (await invoke<Payload[]>('plugin_notices_ready')) ?? [];
		for (const p of early) showPluginNotice(p.plugin, p.text, p.options);
		if (early.length > 0) void refreshInbox();
	} catch {
		/* 옛 앱 · 시험 — 모아 둔 것이 없다. */
	}
	// 플러그인이 돌다 실패했다 — 실패 카드를 띄우고(BUG-407) 알림함의 종도 빨개진다.
	const stopProblem = await listen<{ text: string }>('plugin-problem', (e) => {
		showPluginProblem(e.payload.text);
		void refreshInbox();
	});
	// 다른 창의 앱 알림 — 알림함이 있는 창(자식 창이 아닌 창)만 받아 둔다. 토스트는 다시 띄우지 않는다(그 창에서 이미 떴다).
	const stopApp = await listen<AppNoticeEvent>('app-notice', (e) => {
		if (e.payload.from === readLabel() || get(isChildWindow)) return;
		recordAppNotice(e.payload.text, e.payload.error, e.payload.href);
	});
	return () => {
		stopNotify();
		stopProblem();
		stopApp();
	};
}
