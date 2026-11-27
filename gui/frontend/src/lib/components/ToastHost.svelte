<!--
  DEV-259: 앱 알림 통합 호스트 (layout 에 1회 마운트).
  `notifications` 스토어(도착순)를 우하단 한 컬럼으로 렌더 — 새 알림이 맨
  아래(코너)에, 기존은 위로 밀림. 종류(kind)별로 렌더:
   - toast : 텍스트(자동 소멸). showToast() 로 추가.
   - update: 업데이터 상태 카드.
   - schema: DB schema-ahead 경고 카드.
  DEV-478: 토스트는 알림함과 같은 카드(`NoticeCard`)로 그린다. 종을 누르면(`inboxOpen`) 이 스택이 그대로 알림함이
  된다 — 지금 떠 있는 카드는 제자리에 두고, 그 사이 사라졌던 알림이 시각 순으로 끼어 들어온다. 닫으면 그것들만 빠진다.
  업데이트·스키마 알림의 소스 watcher(주기 체크 / schema 조회 → 스토어
  upsert)도 이 호스트가 내장한다(이전의 UpdateBanner/SchemaAheadBanner
  껍데기 컴포넌트를 흡수·제거).
-->
<script lang="ts">
	// DEV-454: 글자 아이콘 대신 SVG.
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { goto } from '$app/navigation';
	import {
		notifications,
		upsertNotif,
		dismissNotif,
		dismissSchema,
		schemaSig,
		isSchemaDismissed,
		computeVisible,
		MAX_VISIBLE_NOTIFS,
		showToast,
		showUpToDate,
		showUpdateNotice
	} from '$lib/stores/toast';
	import { availableUpdate, updateState, checkForUpdate, dismissUpdate } from '$lib/api/updater';
	// DEV-305: 자동 확인 on/off.
	import { isAutoUpdateCheckEnabled } from '$lib/stores/updateSettings';
	import { detectEnvironment } from '$lib/api/transport';
	import OverlayScrollbar from './OverlayScrollbar.svelte';
	import NoticeCard from './NoticeCard.svelte';
	import { locale, t } from '$lib/stores/locale';
	import { tick } from 'svelte';
	import { cubicOut } from 'svelte/easing';
	import {
		clearAllNotices,
		closeInbox,
		dismissItem,
		inboxItems,
		inboxOpen
	} from '$lib/stores/inbox';
	import { cardOfSchema, stackCards, type NoticeCardData } from '$lib/utils/noticeCard';
	import type { ToastNotif } from '$lib/stores/toast';

	const isTauri = detectEnvironment() === 'tauri';

	// ── DEV-259: 알림 소스 watcher 를 이 호스트로 흡수 ──────────────────
	// 이전엔 UpdateBanner/SchemaAheadBanner 가 아무것도 렌더 안 하면서 로직만
	// 돌리는 껍데기 컴포넌트였음 → 여기로 합쳐 두 컴포넌트를 제거.

	// DEV-083: 주기적 업데이트 재확인 간격(6시간 타협점).
	const PERIODIC_CHECK_MS = 6 * 60 * 60 * 1000;

	// BUG-170: 디버그 훅(`window.__ogNotify`) 노출 조건 = **디버그 빌드**.
	//
	// 이전엔 `import.meta.env.DEV` 로만 게이트했는데 이 값은 프런트 **번들
	// 모드**(vite dev server)라 Rust 빌드 프로파일과 무관하다 — 디버그로
	// 패키징한 앱도 프런트는 production 번들이라 훅이 사라졌다(사용자 보고:
	// "난 디버그 기준으로 말한 건데"). 빌드 프로파일은 Rust 만 아니까
	// `is_debug_build` 로 물어본다. 릴리스 빌드면 false → 훅 없음.
	let debugHooks = $state(import.meta.env.DEV);

	/** DEV-266 의 콘솔 트리거 헬퍼 — 디버그 빌드에서만 window 에 붙인다. */
	function exposeDebugHooks() {
		if (typeof window === 'undefined') return;
		(window as unknown as Record<string, unknown>).__ogNotify = {
			toast: showToast,
			schema: () =>
				upsertNotif({
					id: 'schema',
					kind: 'schema',
					binaryVersion: '0.0.0-dev',
					aheadVersions: [99],
					latestKnown: 1
				}),
			update: (status = 'available') => {
				if (status === 'available')
					availableUpdate.set({ version: '9.9.9-dev', notes: 'dev trigger' });
				updateState.set(
					status === 'available'
						? { status: 'available', version: '9.9.9-dev', notes: 'dev trigger' }
						: ({ status } as never)
				);
			}
		};
	}

	// DEV-486: 업데이터 상태 → 보통 알림. 예전엔 따로 그린 상태 카드라 알림함에 남지 않았다.
	// - 새 버전: 닫을 때까지 남는 알림 + 알림함 — 카드 안에 릴리스 노트 · 설치 단추 · 받는 중 진행률(`NoticeUpdate`).
	// - 최신입니다(직접 확인했을 때) · 실패: 보통 알림(실패는 알림함에 남는다). 띄운 뒤 상태는 idle 로 돌린다.
	// - 확인 중: 알림 없음 — 설정의 단추가 "확인 중…" 으로 보인다.
	// DEV-266 · BUG-170: dev 모드 · 디버그 빌드는 브라우저에서도 허용 — __ogNotify.update() 트리거용.
	$effect(() => {
		if (!isTauri && !debugHooks) return;
		const s = $updateState;
		// 글은 그 순간의 언어로 — 언어를 바꿔도 알림을 다시 띄우지 않게 `$locale` 을 따라가지 않는다.
		const lang = get(locale);
		if (s.status === 'available') {
			showUpdateNotice(
				s.version,
				`${t('update.availablePre', lang)}${s.version}${t('update.availablePost', lang)}`
			);
		} else if (s.status === 'uptodate') {
			showUpToDate(t('update.uptodate', lang));
			dismissUpdate();
		} else if (s.status === 'error') {
			showToast(`${t('update.error', lang)}\n${s.message}`, 'error', 0);
			dismissUpdate();
		}
	});

	// 받을 새 버전이 없어졌으면(다시 확인하니 최신) 떠 있는 새 버전 알림도 거둔다 — 알림함의 줄은 지난 일로 남는다.
	$effect(() => {
		if ($availableUpdate) return;
		for (const n of get(notifications))
			if (n.kind === 'toast' && n.action === 'update') dismissNotif(n.id);
	});

	// BUG-041/BUG-139: DB schema 가 binary 보다 앞서면 'schema' 알림.
	async function checkSchema() {
		if (!isTauri) return;
		try {
			const { invoke } = await import('@tauri-apps/api/core');
			const status = (await invoke('get_db_schema_status')) as {
				is_ahead: boolean;
				ahead_versions: number[];
				binary_version: string;
				latest_known_migration: number | null;
			};
			if (!status.is_ahead) {
				dismissNotif('schema');
				return;
			}
			const ahead = status.ahead_versions ?? [];
			const binaryVersion = status.binary_version ?? '';
			if (isSchemaDismissed(schemaSig(binaryVersion, ahead))) return;
			upsertNotif({
				id: 'schema',
				kind: 'schema',
				binaryVersion,
				aheadVersions: ahead,
				latestKnown: status.latest_known_migration
			});
		} catch {
			// 명령 미존재(구 backend) — 조용히 무시.
		}
	}

	// ── DEV-266: 표시 상한 + "+N개 더" 축약 ─────────────────────────────
	// 동시 다발 알림이 스택을 무한정 키우지 않게 computeVisible 로 접는다.
	// 칩 클릭 시 임시 전체 펼침 — 개수가 상한 아래로 내려가면 자동 복귀.
	let expanded = $state(false);
	const view = $derived(computeVisible($notifications, expanded));
	$effect(() => {
		if ($notifications.length <= MAX_VISIBLE_NOTIFS) expanded = false;
	});

	// ── DEV-478: 알림 카드 · 알림함 ─────────────────────────────────────
	/** 알림함의 틀(위 끝 · 스크롤 칸 · 지나간 카드)이 펼쳐져 있나 — 닫을 때는 옅어지는 동안 조금 더 남는다(아래). */
	let layoutOpen = $state(false);
	const shownToasts = $derived(
		(layoutOpen ? $notifications : view.visible).filter((n) => n.kind === 'toast') as ToastNotif[]
	);
	const persistent = $derived(view.visible.filter((n) => n.kind !== 'toast'));
	// 알림함 줄 → 그 줄이 떴던 토스트의 key. 카드가 같은 알림이면 같은 key 를 쓰게(`stackCards`).
	const seenKeys = new Map<string, string>();
	const cards = $derived(stackCards(shownToasts, $inboxItems, layoutOpen, seenKeys));

	function openCard(card: NoticeCardData) {
		if (card.href) {
			if (card.toast) dismissNotif(card.toast.id);
			closeInbox();
			void goto(card.href);
			return;
		}
		// 갈 곳이 없는 토스트는 눌러서 닫는다(알림함에는 남는다). 알림함의 지나간 줄은 누를 일이 없다.
		// 새 버전 알림은 누른다고 닫지 않는다 — 안의 설치 단추를 쓰는 카드다(× 로 닫는다).
		if (card.toast && !$inboxOpen && card.action !== 'update') dismissNotif(card.toast.id);
	}

	// 지울 때 — 먼저 그 카드만 제자리에서 옆으로 빼 보내고(`.removing`), 다 안 보이게 된 **뒤에** 목록에서 지운다.
	// 그러면 남은 카드와 머리 띠가 지연 없이 함께 자리를 메운다(`glide`). 예전엔 자리 옮김에 지연을 줬는데, 맥 앱
	// (WebKit)은 지연 동안 카드를 옛 자리에 붙들지 않아 위 카드가 먼저 튀었다.
	let removing = $state<Set<string>>(new Set());
	function dismissCard(card: NoticeCardData) {
		if (removing.has(card.key)) return;
		removing = new Set(removing).add(card.key);
		setTimeout(() => {
			quietOut = true;
			if (card.toast) dismissNotif(card.toast.id);
			if (card.item) void dismissItem(card.item);
			void tick().then(() => {
				quietOut = false;
				const next = new Set(removing);
				next.delete(card.key);
				removing = next;
			});
		}, outMs());
	}

	// 모두 지우기 — 닫을 때처럼 머리 띠와 **모든** 카드(떠 있던 알림까지)가 함께 오른쪽으로 빠지고, 다 빠진 뒤에 지운다.
	// 예전엔 먼저 지워 카드들이 따로 빠지는 사이 "비었음" 카드가 들어오다 곧바로 닫혀 어색했다(BUG-406).
	let clearing = $state(false);
	function clearAll() {
		clearing = true;
		closeInbox();
	}

	/** CSS 의 움직임 시간(`--dur-mid`) — '동작 줄이기' 면 0 이다. */
	function cssMs(name: string): number {
		if (typeof window === 'undefined') return 0;
		const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
		const n = parseFloat(v);
		if (!Number.isFinite(n)) return 0;
		return v.endsWith('ms') ? n : n * 1000;
	}

	/** 움직임 시간 — `--dur-mid` 의 1.5 배. '동작 줄이기' 면 0. */
	const motionMs = () => cssMs('--dur-mid') * 1.5;

	/**
	 * 올 때 · 갈 때 — transform · translate · opacity 만 움직인다(높이 · 그림자는 그대로라 매 프레임 레이아웃을 다시 하지
	 * 않는다). 빠지는 카드는 그 자리에 떼어 두고(position: absolute) 오른쪽으로 빠지고, 남은 카드와 머리 띠는 `glide` 로
	 * 자리를 메운다. 예전엔 높이를 접느라 overflow: hidden 이 그림자를 매 프레임 다르게 잘라 끊겨 보였다.
	 */
	// 알림함을 열 때 끼어 드는 카드와 머리 띠도 알림이 올 때처럼 오른쪽에서 미끄러져 들어온다(사용자가 정한 것). 닫을 때는
	// 그 반대로 오른쪽으로 빠진다(`.leaving`).
	function cardIn(_node: HTMLElement) {
		return {
			duration: motionMs(),
			css: (t: number) => {
				const s = cubicOut(t);
				return `opacity: ${s}; translate: ${(1 - s) * 110}% 0;`;
			}
		};
	}
	// 알림함을 닫아 지나간 카드를 거둘 때는 이미 제자리에서 옅어졌으니 움직이지 않는다(`quietOut`).
	let quietOut = false;
	/** 빠지는 카드가 다 안 보이게 될 때까지의 시간 — 옅어짐은 이 안에 끝난다. */
	const outMs = () => cssMs('--dur-mid');
	function cardOut(node: HTMLElement) {
		if (quietOut) return { duration: 0 };
		// 빠지는 동안 그 자리에 떼어 둔다 — 바뀌기 전에 재 둔 자리(`before`)로. 다른 카드가 같은 때 빠져 흐름이 이미
		// 바뀌었어도 제자리다. 움직임은 `glide` 의 transform 과 겹치지 않게 따로인 `translate` 속성으로.
		const at = before.get(node.dataset.key ?? '');
		if (at) {
			node.style.position = 'absolute';
			node.style.top = `${at.offTop}px`;
			node.style.left = `${at.offLeft}px`;
			node.style.width = `${at.width}px`;
		}
		return {
			duration: outMs(),
			css: (t: number) => `opacity: ${t}; translate: ${(1 - cubicOut(t)) * 60}% 0;`
		};
	}

	// ── 자리 옮김(FLIP) ── 카드가 들고 나거나 알림함이 열리고 닫혀 자리가 바뀌면, 남아 있던 카드와 머리 띠는 옛 자리에서
	// 새 자리로 미끄러진다. 예전엔 Svelte `animate:flip` 에 맡겼는데, 알림함을 열 때 새 카드의 옛 자리를 오른쪽에서
	// 들어오는 중인 위치로 재 그 미끄러짐을 지웠고, 떠 있던 카드는 이미 옮겨진 뒤에 재 중간 자리로 툭 튀었다(BUG-403).
	// 그래서 DOM 이 바뀌기 **전**에(`$effect.pre`) 직접 재 두고, 바뀐 **뒤**에(`$effect`) 그 차이만큼 옮긴다.
	const HEAD_KEY = '\u0000head';
	const EASE_OUT_CUBIC = 'cubic-bezier(0.33, 1, 0.68, 1)'; // svelte/easing 의 cubicOut 과 같은 곡선
	/** 자리를 재는 것들 — 카드 자리(.slot)는 그 key 로, 머리 띠는 HEAD_KEY 로. */
	const tracked = new Map<string, HTMLElement>();
	function track(node: HTMLElement, key: string) {
		let k = key;
		node.dataset.key = k;
		tracked.set(k, node);
		return {
			update(next: string) {
				if (tracked.get(k) === node) tracked.delete(k);
				k = next;
				node.dataset.key = k;
				tracked.set(k, node);
			},
			destroy() {
				if (tracked.get(k) === node) tracked.delete(k);
			}
		};
	}
	/** 바뀌기 전의 자리 — 화면 위 끝(움직이는 중이면 지금 보이는 곳)과, 빠질 때 떼어 둘 흐름 속 자리. */
	let before = new Map<string, { top: number; offTop: number; offLeft: number; width: number }>();
	const glides = new Map<HTMLElement, Animation>();
	function snapshot() {
		const m = new Map<string, { top: number; offTop: number; offLeft: number; width: number }>();
		for (const [k, el] of tracked) {
			if (el.inert) continue; // 빠지는 중
			m.set(k, {
				top: el.getBoundingClientRect().top,
				offTop: el.offsetTop,
				offLeft: el.offsetLeft,
				width: el.offsetWidth
			});
		}
		before = m;
	}
	/** 알림함을 열고 닫을 때는 값을 바꾸기 직전에 재 둔다 — 그 값은 다른 효과 안에서 바뀌어, `$effect.pre` 가 돌 때면
	 *  화면이 이미 열린 모양이었다(떠 있던 카드의 옛 자리를 놓쳤다). 재 둔 것을 다음 옮김까지 덮지 않는다. */
	let pinned = false;
	function setLayoutOpen(v: boolean) {
		if (layoutOpen === v) return;
		snapshot();
		pinned = true;
		layoutOpen = v;
	}
	$effect.pre(() => {
		void cards;
		void layoutOpen;
		if (!pinned) snapshot();
	});
	$effect(() => {
		void cards;
		void layoutOpen;
		const ms = motionMs();
		// 알림함이면 먼저 맨 아래에 붙인다 — 새 자리를 붙인 뒤의 자리로 재야 다음 프레임에 스크롤이 또 튀지 않는다.
		if (layoutOpen && scrollEl && following) scrollEl.scrollTop = scrollEl.scrollHeight;
		for (const [k, el] of tracked) {
			const was = before.get(k);
			if (!was || el.inert || typeof el.animate !== 'function') continue;
			// 움직이던 중이면 그 움직임을 걷고 새 자리를 잰다 — 출발은 아까 보이던 곳(`was`)에서.
			glides.get(el)?.cancel();
			const dy = was.top - el.getBoundingClientRect().top;
			if (Math.abs(dy) < 0.5 || ms === 0) continue;
			const a = el.animate([{ transform: `translateY(${dy}px)` }, { transform: 'none' }], {
				duration: ms,
				easing: EASE_OUT_CUBIC
			});
			glides.set(el, a);
			a.onfinish = a.oncancel = () => {
				if (glides.get(el) === a) glides.delete(el);
			};
		}
		before = new Map();
		pinned = false;
	});
	/** 머리 띠 · 덮개 — 옅어지기만. */
	function fadeOnly(_node: Element) {
		return { duration: cssMs('--dur-mid'), css: (t: number) => `opacity: ${t};` };
	}

	// 닫을 때 — 지나간 카드와 머리 띠는 **자리를 둔 채** 오른쪽으로 빠지고(`.leaving`, 열 때의 반대), 다 빠진 뒤에
	// 틀(위 끝 · 스크롤 칸)과 그 카드들을 거둔다. 목록에서 먼저 빼면 높이가 줄어 남은 것들이 튀었고, 틀이 먼저
	// 없어지면 빠지는 카드들이 잘리지 않은 채 화면 위쪽까지 보였다.
	const closing = $derived(layoutOpen && !$inboxOpen);
	$effect(() => {
		if ($inboxOpen) {
			// 다 빠지기 전에 다시 열었으면 지우기를 거둔다.
			clearing = false;
			setLayoutOpen(true);
			return;
		}
		if (!layoutOpen) return;
		const t = setTimeout(() => {
			quietOut = true;
			if (clearing) {
				for (const n of get(notifications)) if (n.kind === 'toast') dismissNotif(n.id);
				void clearAllNotices();
			}
			setLayoutOpen(false);
			void tick().then(() => {
				quietOut = false;
				clearing = false;
			});
		}, motionMs() + 30);
		return () => clearTimeout(t);
	});

	// ── 알림함의 스크롤 칸 ──
	let scrollEl: HTMLDivElement | undefined = $state(undefined);
	let fadeTop = $state(false);
	let fadeBottom = $state(false);
	/** 목록이 칸 안에 다 들어간다 — 그때는 칸이 자르지 않는다(지울 때 위에서 내려오는 카드가 칸 위 끝에 잘렸다). */
	let fits = $state(true);
	/** 열 때 맨 아래(가장 최근)에 붙어 따라간다 — 사용자가 스크롤하면 놓는다. */
	let following = true;

	function updateFade() {
		const el = scrollEl;
		if (!el || !layoutOpen) {
			fadeTop = fadeBottom = false;
			return;
		}
		fadeTop = el.scrollTop > 1;
		fadeBottom = el.scrollTop + el.clientHeight < el.scrollHeight - 1;
		fits = el.scrollHeight <= el.clientHeight + 1;
	}

	// 카드가 바뀌면 흐림 표시를 다시 잰다.
	$effect(() => {
		void cards;
		void tick().then(updateFade);
	});

	// 알림함 — 열면 맨 아래(가장 최근)가 보이게, 밖을 누르거나 Esc 면 닫는다.
	$effect(() => {
		if (!$inboxOpen) {
			updateFade();
			return;
		}
		// 끼어 드는 카드들이 자라는 동안 매 프레임 맨 아래에 붙인다 — 한두 번 뛰어내리면 흔들려 보였다.
		following = true;
		const until = performance.now() + motionMs() + 80;
		let frame = 0;
		const stick = () => {
			if (scrollEl && following) scrollEl.scrollTop = scrollEl.scrollHeight;
			updateFade();
			if (performance.now() < until) frame = requestAnimationFrame(stick);
		};
		frame = requestAnimationFrame(stick);
		// BUG-322 와 같은 이유 — 타이틀바 클릭은 오버레이가 못 받으니 capture 로 받는다.
		const onDown = (e: MouseEvent) => {
			const el = e.target;
			if (el instanceof Element && (el.closest('.notif-stack') || el.closest('.inbox-wrap')))
				return;
			closeInbox();
		};
		const onKey = (e: KeyboardEvent) => {
			if (e.key === 'Escape') closeInbox();
		};
		// 창을 옮기거나 크기를 바꾸면 다시 잰다 — 맨 아래에 붙어 있었으면 그대로 붙인다.
		const onResize = () => {
			if (scrollEl && following) scrollEl.scrollTop = scrollEl.scrollHeight;
			updateFade();
		};
		window.addEventListener('mousedown', onDown, { capture: true });
		window.addEventListener('keydown', onKey);
		window.addEventListener('resize', onResize);
		return () => {
			cancelAnimationFrame(frame);
			window.removeEventListener('mousedown', onDown, { capture: true });
			window.removeEventListener('keydown', onKey);
			window.removeEventListener('resize', onResize);
		};
	});

	onMount(() => {
		checkSchema();
		// DEV-266: dev 전용 알림 트리거 — schema-ahead 는 '구버전 binary + 신버전
		// DB', 업데이트 카드는 실제 릴리즈가 있어야만 떠서 동시 발생 조합을
		// 실기로 재현하기 어렵다. 개발 모드에서만 콘솔 헬퍼를 노출해 임의
		// 조합을 수동 재현할 수 있게 한다. 예:
		//   __ogNotify.toast('hello', 'error'); __ogNotify.schema(); __ogNotify.update('available');
		// BUG-170: dev 서버뿐 아니라 **디버그 빌드로 패키징한 앱**에서도 노출.
		// (import.meta.env.DEV 는 번들 모드라 패키징하면 항상 false — 그래서
		// 디버그 빌드에서도 훅이 없었다. Rust 에 빌드 프로파일을 물어본다.)
		void (async () => {
			if (!debugHooks) {
				try {
					const { invoke } = await import('@tauri-apps/api/core');
					debugHooks = await invoke<boolean>('is_debug_build');
				} catch {
					/* 브라우저 모드 / 구 backend — 훅 없음 */
				}
			}
			if (debugHooks) exposeDebugHooks();
		})();
		if (!isTauri) return; // 브라우저 모드 — 업데이트 개념 없음.
		// DEV-305: 자동 확인이 꺼져 있으면 시동/주기 확인을 건너뛴다.
		// 매 호출 시점에 다시 읽는다 — 설정을 끄면 앱 재시작 없이 즉시 멈춘다.
		// (설정 화면의 '지금 확인'은 이 설정과 무관하게 계속 동작한다.)
		if (!isAutoUpdateCheckEnabled()) return;
		checkForUpdate({ silent: true });
		const handle = setInterval(() => {
			if (!isAutoUpdateCheckEnabled()) return;
			const s = get(updateState).status;
			if (s === 'available' || s === 'downloading' || s === 'ready') return;
			checkForUpdate({ silent: true });
		}, PERIODIC_CHECK_MS);
		return () => clearInterval(handle);
	});
</script>

<!-- DEV-478: 알림함을 열면 상단 바 아래를 옅게 덮는다(모달의 막과 같은 색). 누르면 닫힌다(밖 누르기). -->
{#if $inboxOpen}
	<div class="ib-backdrop" transition:fadeOnly aria-hidden="true"></div>
{/if}
<div class="notif-stack" class:open={layoutOpen} role="status" aria-live="polite">
	<!-- DEV-478: 알림함 머리 — 열 때 펼쳐지고, 카드와 달리 스크롤되지 않는다. -->
	{#if layoutOpen}
		<div
			class="ib-head"
			class:shadowed={fadeTop}
			class:leaving={closing}
			use:track={HEAD_KEY}
			in:cardIn
		>
			<span class="ib-title">{t('inbox.title', $locale)}</span>
			<button class="btn btn-sm" onclick={clearAll} disabled={cards.length === 0 || clearing}
				>{t('inbox.clearAll', $locale)}</button
			>
		</div>
	{/if}
	<!-- 카드들. 알림함이면 이 안에서 스크롤한다. -->
	<div
		class="ib-scroll"
		class:fade-top={fadeTop}
		class:fade-bottom={fadeBottom}
		class:fits
		bind:this={scrollEl}
		onscroll={updateFade}
		onwheel={() => (following = false)}
	>
		<!-- 비었을 때 — 머리 띠 · 카드와 같이 오른쪽에서 들어오고 닫을 때 오른쪽으로 빠진다. -->
		{#if layoutOpen && cards.length === 0}
			<div class="slot" class:leaving={closing} in:cardIn>
				<p class="card ib-empty">{t('inbox.empty', $locale)}</p>
			</div>
		{/if}
		<!-- DEV-266: 상한 초과분 축약 칩 — 클릭 시 전체 펼침. 스택 맨 위(코너
		     반대쪽)에 둬 최신/지속 알림을 가리지 않는다. -->
		{#if view.hidden > 0 && !$inboxOpen}
			<button class="card more-chip" onclick={() => (expanded = true)}>
				{t('notif.more', $locale).replace('{n}', String(view.hidden))}
			</button>
		{/if}
		{#each cards as card (card.key)}
			<div
				class="slot"
				class:leaving={closing && (clearing || !card.toast)}
				class:removing={removing.has(card.key)}
				in:cardIn
				out:cardOut
				use:track={card.key}
			>
				<NoticeCard {card} onopen={openCard} ondismiss={dismissCard} />
			</div>
		{/each}
	</div>
	{#if layoutOpen && scrollEl}
		<OverlayScrollbar target={scrollEl} />
	{/if}
	{#each persistent as n (n.id)}
		{#if n.kind === 'schema'}
			<!-- 길드 DB 가 앱보다 새로움 — 다른 알림과 같은 카드(안에 "최신 버전 받기"). 닫으면 같은 버전 동안 다시 안 뜬다. -->
			<div class="slot" role="alert">
				<NoticeCard
					card={cardOfSchema(n)}
					onopen={() => {}}
					ondismiss={() => dismissSchema(schemaSig(n.binaryVersion, n.aheadVersions))}
				/>
			</div>
		{/if}
	{/each}
</div>

<style>
	/* DEV-259: 우하단 단일 스택. bottom 고정 + column → 새 항목이 코너에,
	   기존은 위로 밀림. */
	.notif-stack {
		/* DEV-478: 카드 모서리에 걸친 × · 점과 그림자 번짐(--shadow-md)이 잘리지 않게 안쪽 여백을 두고, 그만큼
		   바깥으로 낸다. 여백은 비어 있어 눌림을 받지 않는다. */
		--edge-x: 1.5rem; /* token-ok: 그림자 번짐이 들어갈 자리 — 화면 오른쪽 여백과 같아 스택이 오른쪽 끝에 붙는다 */
		--edge-y: 1.75rem; /* token-ok: 그림자 번짐(아래로 더 퍼진다)이 들어갈 자리 */
		position: fixed;
		right: calc(1.5rem - var(--edge-x));
		bottom: calc(1.5rem - var(--edge-y));
		z-index: 2000;
		display: flex;
		flex-direction: column;
		align-items: stretch;
		box-sizing: content-box;
		padding: 0 var(--edge-x) var(--edge-y);
		width: calc(26.25rem * var(--popup-scale, 1)); /* BUG-064 */
		max-width: calc(100vw - 3rem);
		pointer-events: none;
	}
	/* 알림함 — 배경은 없고(카드마다의 그림자로 가른다). 위 끝은 타이틀바 · 상단 바 아래, 머리는 고정하고
	   카드 칸만 스크롤한다. */
	.notif-stack.open {
		top: calc(var(--titlebar-h, 0px) + var(--nav-h, 3.25rem));
		justify-content: flex-end;
	}
	.ib-scroll {
		/* 빠지는 카드를 제자리에 떼어 둘 기준(cardOut) */
		position: relative;
		display: flex;
		flex-direction: column;
		pointer-events: none;
	}
	.notif-stack.open .ib-scroll {
		flex: 0 1 auto;
		min-height: 0;
		/* 그림자 · 모서리 표시가 스크롤 칸에 잘리지 않게 여백을 안에 두고 그만큼 바깥으로 */
		margin: 0 calc(-1 * var(--edge-x)) calc(-1 * var(--edge-y));
		padding: 0 var(--edge-x) var(--edge-y);
		overflow-y: auto;
		overscroll-behavior: contain;
		scrollbar-width: none;
		pointer-events: auto;
	}
	.notif-stack.open .ib-scroll.fits {
		overflow: visible;
	}
	.notif-stack.open .ib-scroll::-webkit-scrollbar {
		display: none;
	}
	/* 간격은 위 여백으로 — 빈 알림함 글 · "+N개 더" 칩도 카드 자리(.slot)와 같은 간격으로 쌓인다. */
	.ib-scroll > .card {
		margin-top: var(--sp-12);
	}
	.card {
		position: relative;
		text-align: left;
		border-radius: var(--r-lg);
		border: var(--bw) solid var(--border);
		background: var(--bg-elevated);
		box-shadow: var(--shadow-md);
		color: var(--text);
		font-size: var(--fs-md);
		pointer-events: auto;
		animation: notif-in var(--dur-mid) ease-out;
	}
	@keyframes notif-in {
		from {
			opacity: 0;
			transform: translateY(8px);
		}
		to {
			opacity: 1;
			transform: translateY(0);
		}
	}

	/* ── DEV-478: 알림 카드 자리 · 알림함 ── */
	/* 카드 사이 간격은 자리의 위 여백으로 — 들고 날 때 높이와 함께 접혀 튀지 않는다. */
	.slot {
		padding-top: var(--sp-12);
		pointer-events: none;
	}
	.slot > :global(*) {
		pointer-events: auto;
	}
	/* 머리 띠 — 불투명. 위에 가려진 카드가 있으면 그림자가 짙어진다. */
	.ib-head {
		position: relative;
		z-index: 1;
		display: flex;
		flex: none;
		align-items: center;
		justify-content: space-between;
		gap: var(--sp-8);
		margin-top: var(--sp-12);
		padding: var(--sp-6) var(--sp-8) var(--sp-6) var(--sp-12);
		background: var(--bg-elevated);
		border: var(--bw) solid var(--border);
		border-radius: var(--r-lg);
		box-shadow: var(--shadow-sm);
		pointer-events: auto;
		transition: box-shadow var(--dur-fast);
	}
	/* 닫는 중 — 지나간 카드와 머리 띠는 자리를 둔 채 오른쪽으로 빠진다(열 때 들어온 움직임의 반대, 같은 시간 · 곡선). */
	.slot.leaving,
	.ib-head.leaving {
		opacity: 0;
		translate: 110% 0;
		transition:
			opacity calc(var(--dur-mid) * 1.5) cubic-bezier(0.33, 1, 0.68, 1),
			translate calc(var(--dur-mid) * 1.5) cubic-bezier(0.33, 1, 0.68, 1);
	}
	/* 지우는 중 — 그 카드만 제자리에서 옆으로 빠지며 옅어진다(그 뒤 목록에서 지운다). */
	.slot.removing {
		opacity: 0;
		translate: 60% 0;
		pointer-events: none;
		transition:
			opacity var(--dur-mid) linear,
			translate var(--dur-mid) cubic-bezier(0.33, 1, 0.68, 1);
	}
	.ib-head.shadowed {
		box-shadow: var(--shadow-md);
	}
	.ib-backdrop {
		position: fixed;
		top: calc(var(--titlebar-h, 0px) + var(--nav-h, 3.25rem));
		right: 0;
		bottom: 0;
		left: 0;
		z-index: 1999;
		background: var(--backdrop);
	}
	/* 스크롤로 가려진 카드가 있는 쪽 끝은 덮개 속으로 녹아들게 — 칼로 자른 듯한 끝을 없앤다. 뒤는 덮개라 페이지가
	   비치지 않는다. 마스크는 알파만 보므로 불투명한 아무 색(currentColor)이면 된다. */
	.notif-stack.open .ib-scroll.fade-top {
		mask-image: linear-gradient(to bottom, transparent, currentColor calc(var(--sp-24) * 2));
	}
	.notif-stack.open .ib-scroll.fade-bottom {
		mask-image: linear-gradient(to top, transparent, currentColor calc(var(--sp-24) * 2));
	}
	.notif-stack.open .ib-scroll.fade-top.fade-bottom {
		mask-image: linear-gradient(
			to bottom,
			transparent,
			currentColor calc(var(--sp-24) * 2),
			currentColor calc(100% - calc(var(--sp-24) * 2)),
			transparent
		);
	}
	.ib-title {
		font-size: var(--fs-sm);
		font-weight: var(--fw-semibold);
		color: var(--text);
	}
	.ib-empty {
		margin: 0;
		padding: var(--sp-12) var(--sp-16);
		font-size: var(--fs-sm);
		color: var(--text-muted);
		text-align: center;
	}
	/* DEV-266: "+N개 더" 축약 칩. */
	.more-chip {
		align-self: flex-end;
		padding: var(--sp-4) var(--sp-12);
		font-size: var(--fs-xs);
		color: var(--text-muted);
		cursor: pointer;
	}
	.more-chip:hover {
		color: var(--text);
	}
</style>
