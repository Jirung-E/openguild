<!--
  BUG-318: **손가락으로 입력칸 크기를 바꾼다.**

  지금까지는 CSS `resize: vertical` 하나에 기댔다. 그건 브라우저가 오른쪽 아래 구석에
  그려 주는 손잡이인데, **모바일에서는 사실상 못 쓴다** — iOS 사파리는 `resize` 를 아예
  무시하고, 안드로이드 크롬은 그리기는 해도 손가락으로 끌리지 않는다. 그래서 휴대폰에서는
  입력칸 높이를 바꿀 방법이 없었다(admin).

  마우스와 손가락을 함께 받는 손잡이를 직접 둔다(포인터 이벤트 하나로 둘 다 받는다).
  데스크톱의 기존 손잡이는 그대로 둔다 — 익숙한 자리를 뺏을 이유가 없다.

  키보드로도 바꿀 수 있어야 한다(위/아래 화살표). 그래서 버튼이다.
-->
<script lang="ts">
	import { getContext } from 'svelte';
	import { locale, t } from '$lib/stores/locale';
	import { COMPOSE_DOCK, type ComposeDockContext } from '$lib/utils/compose-dock-context';

	/**
	 * 한계값의 단위는 **rem 이다**(BUG-321, admin: "사이즈 조절 핸들은 ui 크기에 따라
	 * 달라져야한다"). 이 앱은 UI 크기를 루트 글꼴로 조절한다([[uiScale]]) — px 로 못 박으면
	 * 크게 쓰는 사람에게는 최소 높이가 상대적으로 쪼그라들고, 화살표 한 칸도 너무 잘다.
	 * 모양(CSS)은 이미 rem 이라 따라간다.
	 *
	 * 화면 높이 한계만 예외다 — 화면은 UI 크기와 무관하게 그만큼이다.
	 */
	let {
		/** 높이를 바꿀 대상. 없으면 아무 일도 안 한다(아직 안 그려진 경우). */
		target,
		/** 이보다 작아지지 않는다(rem). */
		min = 4,
		/** 이보다 커지지 않는다(rem). 0 이면 화면 높이의 90%. */
		max = 0,
		/** 화살표 한 번에 움직이는 크기(rem). */
		step = 1.5
	}: { target?: HTMLElement; min?: number; max?: number; step?: number } = $props();

	/** 지금 1rem 이 몇 px 인가 — UI 크기를 바꾸면 이 값이 바뀐다. */
	function rem(): number {
		const px = parseFloat(getComputedStyle(document.documentElement).fontSize);
		return Number.isFinite(px) && px > 0 ? px : 16;
	}

	let root: HTMLButtonElement | undefined = $state(undefined);

	/**
	 * BUG-323: **팝업일 때는 위쪽에 붙는다**(admin: "아래쪽에 붙이니까 확장시키는게 불편함").
	 *
	 * 팝업은 화면 바닥에 붙어 있다. 그러니 아래 손잡이를 내려 끌어도 상자는 **위로** 자란다 —
	 * 손이 가는 방향과 자라는 방향이 반대다. 위쪽에 두고 위로 끌면 손 가는 대로 커진다.
	 *
	 * 팝업 밖(제자리·작업 기록·메모 상자)에서는 그대로 아래다.
	 */
	const dock = getContext<ComposeDockContext | undefined>(COMPOSE_DOCK);
	const atTop = $derived(dock?.docked() ?? false);

	/** 위아래로 남길 틈(rem). 2px 어치다. */
	const SNUG = 0.125;

	/**
	 * **위아래 간격을 같게 맞춘다**(admin).
	 *
	 * 손잡이가 붙는 자리는 곳마다 다르다 — 줄 간격이 0.4rem 인 곳, 0.35rem 인 곳, 아예
	 * 없는 곳(작업 기록)이 있고, 바로 아래 오는 [보내기] 줄은 제 위쪽 여백을 한 번 더
	 * 얹는다. 그래서 여백을 CSS 에 못 박으면 어디선가는 겹치고 어디선가는 벌어진다.
	 * 실제로 그랬다 — 한 곳을 2px 로 맞추니 작업 기록에서는 4.4px 을 파고들었다.
	 *
	 * 그래서 **붙고 나서 제자리를 보고** 정한다. 늘어선 방식(flex/grid)에서는 줄 간격과
	 * 아래 것의 위쪽 여백을 빼면 정확히 맞는다. 평범한 블록에서는 여백이 서로 합쳐지므로
	 * (margin collapsing) 빼지 않고 원하는 만큼만 둔다 — 겹치는 일이 없다.
	 */
	function snug() {
		const el = root;
		const parent = el?.parentElement;
		if (!el || !parent) return;
		const want = SNUG * rem();
		const ps = getComputedStyle(parent);
		const lanes = ps.display.includes('flex') || ps.display.includes('grid');
		if (!lanes) {
			el.style.marginTop = `${want}px`;
			el.style.marginBottom = `${want}px`;
			return;
		}
		const gap = parseFloat(ps.rowGap) || 0;
		if (atTop) {
			// 위로 올라가면(`order`) **맨 앞**이 된다 — 위에는 줄 간격이 없다. 그런데도 빼면
			// 그만큼 위로 파고들어 머리줄(버튼)에 닿는다. 아래쪽에만 줄 간격이 있다.
			el.style.marginTop = `${want}px`;
			el.style.marginBottom = `${want - gap}px`;
			return;
		}
		const next = el.nextElementSibling;
		const nextMt =
			next instanceof HTMLElement ? parseFloat(getComputedStyle(next).marginTop) || 0 : 0;
		el.style.marginTop = `${want - gap}px`;
		el.style.marginBottom = `${want - gap - nextMt}px`;
	}

	$effect(() => {
		if (!root) return;
		void atTop; // 위아래가 바뀌면 여백도 다시 맞춘다.
		snug();
		// UI 크기를 바꾸면 이 버튼의 높이(rem)가 바뀐다 — 그걸 신호로 다시 맞춘다.
		const ro = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(() => snug());
		ro?.observe(root);
		return () => ro?.disconnect();
	});

	let dragging = $state(false);
	/** 지난번 포인터 위치와 그때까지 정한 높이 — 움직인 만큼씩 더한다(DEV-460). */
	let lastY = 0;
	let curH = 0;

	/**
	 * DEV-460(admin): 손잡이가 화면 아래쪽에 있으면 마우스가 더 못 내려가 원하는 만큼 못 키운다. 손잡이 자리는
	 * 그대로 두고 **Shift 를 누르고 끌면 2배로** 움직인다.
	 *
	 * 시작점과의 차이에 곱하면 끄는 도중 Shift 를 누르거나 뗄 때 크기가 툭 튄다 — 그래서 움직일 때마다 그 사이의
	 * 거리만 곱해 더한다.
	 */
	const SHIFT_GAIN = 2;

	function limit(h: number): number {
		const r = rem();
		// 화면보다 커질 수는 없다 — 이쪽은 UI 크기와 무관하다.
		const screen = Math.round(window.innerHeight * 0.9);
		const top = Math.min(max ? max * r : screen, screen);
		return Math.min(top, Math.max(min * r, h));
	}

	function apply(h: number) {
		if (!target) return;
		const px = limit(h);
		target.style.height = `${px}px`;
		// BUG-319: 붙은 입력창(ComposeDock)은 입력칸에 높이 상한을 걸어 둔다. 그걸 안 풀면
		// 손잡이로 정한 높이가 그냥 덮어써져 끌어도 안 움직인다. 상한을 **여기서 정해 준다** —
		// 변수는 물려받으므로 편집기 안쪽까지 같이 따라간다. 상한을 안 거는 곳에서는
		// 아무 일도 안 일어난다.
		//
		// BUG-360 다시 고침: **팝업에 붙어 있을 때만** 정한다. 제자리에서 끈 높이까지 적으면 그 값이 팝업 상한이 되어,
		// 팝업이 제 최대 높이(넓게 40vh · 좁게 4.5rem)를 넘어 제자리 높이 그대로 떴다.
		if (atTop) target.style.setProperty('--compose-cap', `${px}px`);
	}

	/**
	 * DEV-487(admin): **화면 바닥에 닿으면 위로 늘린다.** 손잡이를 위아래 둘 다 두니 어색했다 — 아래 하나만 두고,
	 * 더 내릴 자리가 없을 때 이어서 키운다.
	 *
	 * 끄는 중에 포인터가 스크롤되는 영역의 바닥 근처(`EDGE_ZONE`)에 들어가면, 손을 멈추고 있어도 상자를 계속
	 * 키우고 **키운 만큼 그 영역을 스크롤한다** — 상자 아래 끝은 화면 바닥에 붙어 있고 위 끝이 올라간다. 바닥에
	 * 깊이 들어갈수록 빠르고, 창 밖으로 나가면 가장 빠르다(포인터를 붙잡아 두어 창 밖에서도 신호가 온다).
	 * 최대 높이에 닿거나, 구역을 벗어나거나, 손을 떼면 멈춘다.
	 *
	 * 줄일 때(위 가장자리)는 하지 않는다 — 최소 높이에서 끝나니 필요 없고 화면만 움직여 헷갈린다. 팝업에서도
	 * 하지 않는다 — 이미 화면 바닥에 붙어 위로 자란다.
	 */
	const EDGE_ZONE = 24;
	/** 1초에 몇 px 키우나 — 구역에 막 들어왔을 때와 끝까지 갔을 때. */
	const EDGE_SLOW = 240;
	const EDGE_FAST = 1200;

	/** 끄는 동안 쓸 스크롤 영역 — 대상에서 위로 올라가며 처음 만나는 스크롤 가능한 상자, 없으면 문서. */
	let scroller: Element | null = null;
	let edgeRaf = 0;
	let edgeLast = 0;

	function scrollParent(el: HTMLElement): Element | null {
		for (let p = el.parentElement; p; p = p.parentElement) {
			const oy = getComputedStyle(p).overflowY;
			if (oy === 'auto' || oy === 'scroll' || oy === 'overlay') return p;
		}
		return document.scrollingElement;
	}

	/** 스크롤 영역의 바닥이 화면에서 어디인가 — 창보다 아래로 내려가 있으면 창 바닥. */
	function edgeBottom(): number {
		const doc = document.scrollingElement;
		if (!scroller || scroller === doc || scroller === document.body) return window.innerHeight;
		return Math.min(scroller.getBoundingClientRect().bottom, window.innerHeight);
	}

	/** 바닥 구역에 얼마나 들어갔나(0~1). 0 이면 구역 밖. */
	function edgeDepth(): number {
		const into = lastY - (edgeBottom() - EDGE_ZONE);
		return into <= 0 ? 0 : Math.min(1, into / EDGE_ZONE);
	}

	function stopEdge() {
		if (edgeRaf) cancelAnimationFrame(edgeRaf);
		edgeRaf = 0;
	}

	function edgeTick(now: number) {
		edgeRaf = 0;
		const depth = edgeDepth();
		if (!dragging || atTop || !target || depth <= 0) return;
		const dt = Math.min(0.05, Math.max(0, (now - edgeLast) / 1000));
		edgeLast = now;
		const before = curH;
		curH = limit(curH + (EDGE_SLOW + (EDGE_FAST - EDGE_SLOW) * depth) * dt);
		const grown = curH - before;
		// 최대에 닿으면 끝 — 더 돌 이유가 없다.
		if (grown <= 0 && dt > 0) return;
		apply(curH);
		if (scroller) scroller.scrollTop += grown;
		edgeRaf = requestAnimationFrame(edgeTick);
	}

	function startEdge() {
		if (edgeRaf || atTop || edgeDepth() <= 0) return;
		edgeLast = performance.now();
		edgeRaf = requestAnimationFrame(edgeTick);
	}

	$effect(() => stopEdge);

	function down(e: PointerEvent) {
		if (!target) return;
		lastY = e.clientY;
		curH = target.getBoundingClientRect().height;
		scroller = scrollParent(target);
		dragging = true;
		// 손가락이 떠나도 이 손잡이가 계속 받는다 — 빠르게 끌면 손가락이 손잡이 밖으로 나간다.
		(e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
		// 손가락이면 이걸 안 막을 때 화면이 같이 스크롤된다.
		e.preventDefault();
	}

	function move(e: PointerEvent) {
		if (!dragging) return;
		const dy = (e.clientY - lastY) * (e.shiftKey ? SHIFT_GAIN : 1);
		lastY = e.clientY;
		// 위쪽 손잡이는 올릴수록 커진다. 한계에 걸리면 그 값에서 다시 시작한다 — 넘친 만큼 쌓아 두면 되돌릴 때
		// 한참 끌어야 줄기 시작한다.
		curH = limit(curH + (atTop ? -dy : dy));
		apply(curH);
		startEdge();
	}

	function up(e: PointerEvent) {
		if (!dragging) return;
		dragging = false;
		stopEdge();
		(e.currentTarget as HTMLElement).releasePointerCapture?.(e.pointerId);
	}

	function key(e: KeyboardEvent) {
		if (!target) return;
		const d = e.key === 'ArrowDown' ? step : e.key === 'ArrowUp' ? -step : 0;
		if (!d) return;
		e.preventDefault();
		// 손잡이가 위에 있으면 ↑ 가 키우는 쪽이다 — 손잡이가 가는 방향과 같다.
		apply(target.getBoundingClientRect().height + (atTop ? -d : d) * rem());
	}
</script>

<button
	bind:this={root}
	class="size-grip"
	class:dragging
	type="button"
	aria-label={t('common.resizeBox', $locale)}
	title={t('common.resizeBox', $locale)}
	onpointerdown={down}
	onpointermove={move}
	onpointerup={up}
	onpointercancel={up}
	onkeydown={key}
>
	<span class="grip-bar"></span>
</button>

<style>
	.size-grip {
		display: flex;
		align-items: center;
		justify-content: center;
		width: 100%;
		/* BUG-321: **자리는 적게, 집히기는 넉넉하게**(admin: 너무 많은 높이를 차지한다).
		   자리는 0.75rem 만 먹고, 실제로 집히는 영역은 아래 `::after` 가 위아래로 더 넓힌다.
		   위 상자와의 간격도 조금 당겨 붙인다 — 손잡이는 그 상자에 딸린 것처럼 보여야 한다. */
		position: relative;
		/* admin: 위아래 간격을 같게, 높이 8 — 100% 배율에서 2 + 8 + 2 = 12px 이다.
		   위아래 여백은 **붙는 자리를 보고 script 가 정한다**(아래 `snug`) — 부르는 곳마다
		   줄 간격이 달라서 여기에 못 박으면 어디선가는 겹치고 어디선가는 벌어진다. */
		height: 0.5rem;
		padding: 0;
		border: none;
		background: transparent;
		cursor: ns-resize;
		/* 이게 없으면 끌 때 브라우저가 스크롤로 가져간다. */
		touch-action: none;
	}
	/* 눈에는 안 보이지만 손가락은 여기까지 집을 수 있다. 버튼 안이라 눌림도 버튼으로 간다. */
	.size-grip::after {
		content: '';
		position: absolute;
		left: 0;
		right: 0;
		top: -0.4375rem;
		bottom: -0.4375rem;
	}
	.grip-bar {
		width: 2.5rem;
		height: 0.1875rem;
		border-radius: var(--r-pill);
		background: var(--border);
	}
	.size-grip:hover .grip-bar,
	.size-grip.dragging .grip-bar,
	.size-grip:focus-visible .grip-bar {
		background: var(--text-faint);
	}
</style>
