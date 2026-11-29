// DEV-479: 플러그인 확인 창 — 플러그인이 `ask()` 로 물은 것을 가져오고 답한다. 앱은 로컬 길드의 것을,
// 웹 · 원격은 서버의 것(이 창이 일으킨 일에서 물은 것)을 받는다.
import { api } from './client';
import type { PluginNoticeOptions } from '$lib/stores/toast';

export interface PluginAskOptions {
	yes?: string;
	no?: string;
	danger?: boolean;
}

export interface PluginAsk {
	id: number;
	plugin: string;
	text: string;
	options: PluginAskOptions;
}

/** DEV-490: 서버의 플러그인이 이 창이 일으킨 일에서 보낸 알림. */
export interface PluginAskNotice {
	plugin: string;
	text: string;
	options: PluginNoticeOptions;
}

/** 질문과 알림 — 서버는 `notices=1` 이면 이 모양으로 준다. 로컬 앱 · 옛 서버는 질문 목록만. */
export type PluginAskWait = PluginAsk[] | { asks: PluginAsk[]; notices: PluginAskNotice[] };

export const pluginAsksApi = {
	/** 질문들(과 알림). 이미 보여 주는 것(`known`)과 같고 알림도 없으면 바뀔 때까지(최대 25초) 기다렸다 돌아온다. */
	wait: (known: number[]) =>
		api.get<PluginAskWait>(
			`/api/plugin-asks?known=${encodeURIComponent(known.join(','))}&notices=1`
		),
	answer: (id: number, yes: boolean) => api.post<unknown>(`/api/plugin-asks/${id}`, { yes })
};
