<!--
  DEV-256: 크로스링크 호버 미리보기 팝업.

  본문에 렌더된 크로스링크(`[[DEV-033]]` 류, MarkdownView 의 a.xlink)에
  마우스를 올리면 검색 팔레트(DEV-255)의 미리보기와 같은 구성(종류 칩 +
  제목 헤더 + MarkdownView 본문 + 새창/페이지이동 버튼)의 팝업을 앵커
  근처에 띄운다. 호버 intent/닫힘 타이머는 호출부(MarkdownView)가 관리 —
  이 컴포넌트는 "떠 있는 동안"의 렌더/위치/자체 hover 유지만 담당.

  순환 참조 주의: 이 컴포넌트는 MarkdownView 를 정적 import 하고(본문
  렌더), MarkdownView 는 이 컴포넌트를 **동적 import** 로만 연다 — 정적
  순환 의존을 만들지 않기 위한 의도적 비대칭. 팝업 안 본문의 크로스링크에
  다시 호버하면 중첩 팝업도 자연히 동작한다(위키피디아 프리뷰 식).
-->
<script lang="ts">
	// DEV-454: 글자 아이콘 대신 SVG.
	import Icon from '$lib/components/Icon.svelte';
	import MarkdownView from './MarkdownView.svelte';
	import { locale, t } from '$lib/stores/locale';
	import { openInWindow, openInPage } from '$lib/utils/open-item';
	import type { Kind } from '$lib/stores/questIndex';
	import { questsApi } from '$lib/api/quests';
	import { campaignsApi } from '$lib/api/campaigns';
	import { rulesApi } from '$lib/api/rules';
	import { campaignCommentsApi, commentsApi as questCommentsApi } from '$lib/api/comments';
	import { libraryApi } from '$lib/api/library';
	// REQ-004: 늦게 온 응답이 최신 화면을 덮지 않도록.
	import { Generation } from '$lib/utils/latest-only';

	let {
		kind,
		id,
		slug,
		title,
		href,
		comment,
		anchorRect,
		onenter,
		onleave,
		onnavigate
	}: {
		kind: Kind;
		/** quest/campaign/book 은 대문자 정규 ID, rule 은 slug 와 동일. */
		id: string;
		/** rule 전용 — 원본 대소문자 slug (API 조회에 필요). */
		slug?: string;
		title: string;
		href: string;
		/** DEV-502: 댓글을 가리키는 링크면 그 번호 — 문서 본문 대신 그 댓글을 보여 준다. */
		comment?: string;
		/** 앵커(크로스링크 요소)의 화면 좌표 — 위치 계산용. */
		anchorRect: { left: number; right: number; top: number; bottom: number };
		/** 팝업 위로 마우스가 들어옴/나감 — 호출부의 닫힘 타이머 제어. */
		onenter: () => void;
		onleave: () => void;
		/** 페이지 이동 등으로 팝업을 정리해야 할 때. */
		onnavigate: () => void;
	} = $props();

	let body = $state('');
	let loading = $state(true);

	function kindLabel(k: Kind): string {
		return t(`kind.${k}`, $locale);
	}

	// 표시 이름 — 검색 팔레트의 displayName 과 동일 규칙(규칙은 slug 만).
	const label = $derived(comment ? `${id}#${comment}` : id);
	const displayName = $derived(
		kind === 'rule' ? (slug ?? id) : title ? `${label} ${title}` : label
	);

	async function load(): Promise<string> {
		if (comment) {
			const api = kind === 'campaign' ? campaignCommentsApi : questCommentsApi;
			const hit = (await api.listComments(id)).entries?.find((e) => e.id === Number(comment));
			return hit ? hit.body : t('comment.previewMissing', $locale);
		}
		switch (kind) {
			case 'quest':
				return (await questsApi.getBySlug(id)).description ?? '';
			case 'campaign':
				return (await campaignsApi.get(id)).description ?? '';
			case 'rule':
				return (await rulesApi.get(slug ?? id)).content ?? '';
			case 'book':
				return (await libraryApi.get(id)).body ?? '';
		}
	}

	// REQ-004: `MarkdownView` 가 이 컴포넌트를 key 없이 렌더하고 hoverTarget 만
	// 재대입하므로, 인접 링크로 마우스를 옮기면 **같은 인스턴스**가 effect 를
	// 다시 돈다. 가드가 없으면 A 응답이 B 보다 늦게 도착했을 때 **헤더는 B,
	// 본문은 A** 가 된다.
	const gen = new Generation();
	$effect(() => {
		// kind/id 가 바뀌면(팝업 재사용) 다시 로드.
		void kind;
		void id;
		void comment;
		const mine = gen.next();
		loading = true;
		body = '';
		load()
			.then((b) => {
				if (!gen.isCurrent(mine)) return;
				body = b.trim() ? b : t('palette.emptyBody', $locale);
			})
			.catch(() => {
				if (!gen.isCurrent(mine)) return;
				body = t('palette.previewLoadFail', $locale);
			})
			.finally(() => {
				if (!gen.isCurrent(mine)) return;
				loading = false;
			});
	});

	// 위치: 앵커 아래(기본) — 화면 하부(60% 이하)면 위로. 가로는 clamp.
	const WIDTH = 400;
	const pos = $derived.by(() => {
		const vw = typeof window === 'undefined' ? 1280 : window.innerWidth;
		const vh = typeof window === 'undefined' ? 800 : window.innerHeight;
		const left = Math.max(8, Math.min(anchorRect.left, vw - WIDTH - 8));
		const below = anchorRect.bottom <= vh * 0.6;
		return below
			? { left, top: anchorRect.bottom + 6, bottom: null as number | null }
			: { left, top: null as number | null, bottom: vh - anchorRect.top + 6 };
	});

	// BUG-297: **주소를 먼저 붙든 다음** 팝업을 닫는다. 호출부는 `{...hoverTarget}` 으로
	// 스프레드해 넘기므로, `onnavigate()` 가 `hoverTarget = null` 로 만드는 순간 이 컴포넌트의
	// `href` 도 `undefined` 가 된다(Svelte 5 의 props 는 호출부 상태를 그때그때 읽는다).
	// 그래서 예전에는 `/quests/undefined` 로 가서 404 가 났다.
	function goPage() {
		const target = href;
		onnavigate();
		openInPage(target);
	}
	function goWindow() {
		const target = href;
		const name = displayName;
		void openInWindow(target, name);
	}
</script>

<div
	class="popup lp"
	style:left="{pos.left}px"
	style:top={pos.top !== null ? `${pos.top}px` : undefined}
	style:bottom={pos.bottom !== null ? `${pos.bottom}px` : undefined}
	onmouseenter={onenter}
	onmouseleave={onleave}
	role="tooltip"
>
	<div class="lp-head">
		<span class="lp-kind {kind}">{kindLabel(kind)}</span>
		<span class="lp-title" title={displayName}>{displayName}</span>
	</div>
	<div class="lp-body">
		{#if loading}
			<div class="lp-loading">{t('palette.loading', $locale)}</div>
		{:else}
			<!-- BUG-338: 미리보기 안에서 또 미리보기를 띄우지 않는다. -->
			<MarkdownView source={body} linkPreview={false} here={`${kind}:${id}`} />
		{/if}
	</div>
	<div class="lp-foot">
		<button class="lp-btn" onclick={goWindow}>{t('palette.openWindow', $locale)}</button>
		<button class="lp-btn primary" onclick={goPage}
			>{t('palette.goPageArrow', $locale)} <Icon name="arrow-right" size="1em" /></button
		>
	</div>
</div>

<style>
	.lp {
		position: fixed;
		/* BUG-253: rem 이라 UI 배율을 따라간다(BUG-252 와 같은 부류 — 상자만
		   고정이면 안의 글자가 커질 때 본문이 잘린다). 25rem = 기본 배율에서
		   400px. 90vw 상한은 그대로. */
		width: min(25rem, 90vw);
		z-index: 1300; /* 검색 팔레트(1200)보다 위 — 팔레트 미리보기 안에서도 뜸. */
		background: var(--bg-elevated);
		overflow: hidden;
		display: flex;
		flex-direction: column;
	}
	.lp-head {
		display: flex;
		align-items: center;
		gap: var(--sp-8);
		padding: var(--sp-8) var(--sp-12);
		border-bottom: var(--bw) solid var(--border);
	}
	.lp-kind {
		flex: none;
		font-size: var(--fs-xs);
		font-weight: var(--fw-semibold);
		border-radius: var(--r-sm);
		padding: 0.08rem var(--sp-6);
		color: var(--accent);
		background: color-mix(in srgb, var(--accent) 14%, transparent);
	}
	/* 종류별 색 — SearchPalette .ptype 과 동일 톤. */
	.lp-kind.campaign {
		color: var(--hl-pre);
		background: color-mix(in srgb, var(--hl-pre) 14%, transparent);
	}
	.lp-kind.rule {
		color: var(--success);
		background: color-mix(in srgb, var(--success) 14%, transparent);
	}
	.lp-kind.book {
		color: var(--warning);
		background: color-mix(in srgb, var(--warning) 14%, transparent);
	}
	.lp-title {
		flex: 1;
		font-size: var(--fs-sm);
		font-weight: var(--fw-semibold);
		color: var(--text-strong);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.lp-body {
		max-height: 16.25rem;
		overflow-y: auto;
		padding: var(--sp-6) var(--sp-8);
	}
	.lp-loading {
		padding: var(--sp-12);
		text-align: center;
		font-size: var(--fs-sm);
		color: var(--text-faint);
	}
	.lp-foot {
		display: flex;
		justify-content: flex-end;
		gap: var(--sp-6);
		padding: var(--sp-6) var(--sp-8);
		border-top: var(--bw) solid var(--border);
	}
	.lp-btn {
		font-size: var(--fs-xs);
		padding: var(--sp-4) var(--sp-8);
		border-radius: var(--r-sm);
		border: var(--bw) solid var(--border);
		background: transparent;
		color: var(--text);
		cursor: pointer;
	}
	.lp-btn:hover {
		background: var(--nav-hover-bg);
	}
	.lp-btn.primary {
		background: var(--btn-primary-bg);
		border-color: transparent;
		color: var(--btn-primary-text);
	}
</style>
