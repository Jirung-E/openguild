// DEV-440 후속: 모달 틀 — 막 · Esc · X 로 닫고, 일하는 중에는 안 닫히고, 첫 포커스가 X 로 가지 않는다.

import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, cleanup } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import Modal from './Modal.svelte';

afterEach(() => {
	cleanup();
	document.body.innerHTML = '';
});

const body = createRawSnippet(() => ({ render: () => '<input aria-label="이름" />' }));

describe('DEV-440 Modal', () => {
	it('제목을 그리고, 첫 포커스는 X 가 아니라 내용으로 간다', () => {
		render(Modal, { props: { title: '새 타입', onclose: () => {}, children: body } });
		expect(screen.getByText('새 타입')).toBeTruthy();
		expect(document.activeElement).toBe(screen.getByLabelText('이름'));
	});

	it('Esc · X · 막으로 닫는다', async () => {
		const onclose = vi.fn();
		render(Modal, { props: { title: '창', onclose, children: body } });
		await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
		await fireEvent.click(screen.getByLabelText('닫기'));
		await pressBackdrop();
		expect(onclose).toHaveBeenCalledTimes(3);
	});

	it('일하는 중에는 닫히지 않는다', async () => {
		const onclose = vi.fn();
		render(Modal, { props: { title: '창', busy: true, onclose, children: body } });
		await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
		await pressBackdrop();
		expect(onclose).not.toHaveBeenCalled();
	});

	// admin: 창 안에서 글을 고르거나 손잡이를 끌다가 막 위에서 떼면 창이 닫혀 쓰던 글이 날아갔다. 브라우저는 그
	// click 을 누른 곳 · 뗀 곳을 함께 감싸는 막에 보낸다 — 누를 때도 막이었을 때만 닫는다.
	it('창 안에서 누르고 막 위에서 떼면 닫히지 않는다', async () => {
		const onclose = vi.fn();
		render(Modal, { props: { title: '창', onclose, children: body } });
		const ov = document.querySelector('.modal-ov')!;
		await fireEvent.pointerDown(screen.getByLabelText('이름'));
		await fireEvent.click(ov);
		expect(onclose).not.toHaveBeenCalled();
		// 그다음 막을 제대로 누르면 닫힌다 — 지난 누름이 남아 있지 않다.
		await pressBackdrop();
		expect(onclose).toHaveBeenCalledTimes(1);
	});

	it('막에서 누른 뒤 click 이 한 번 지나가면 다음 click 만으로는 닫히지 않는다', async () => {
		const onclose = vi.fn();
		render(Modal, { props: { title: '창', onclose, children: body } });
		await pressBackdrop();
		await fireEvent.click(document.querySelector('.modal-ov')!);
		expect(onclose).toHaveBeenCalledTimes(1);
	});
});

// admin: 쓰던 내용이 있으면 뒤로 가기 경고와 같은 창으로 먼저 묻는다.
describe('BUG-409 쓰던 내용이 있으면 닫기 전에 묻는다', () => {
	const ask = () => screen.queryByText('버리고 닫기');

	it('막 · Esc · X 모두 묻고, 남겨 두기를 고르면 그대로다', async () => {
		const onclose = vi.fn();
		render(Modal, { props: { title: '창', dirty: true, onclose, children: body } });
		const dialog = screen.getByRole('dialog');
		await pressBackdrop();
		expect(ask()).not.toBeNull();
		await fireEvent.click(screen.getByText('취소'));
		expect(ask()).toBeNull();
		await fireEvent.keyDown(dialog, { key: 'Escape' });
		expect(ask()).not.toBeNull();
		await fireEvent.click(screen.getByText('취소'));
		await fireEvent.click(screen.getByLabelText('닫기'));
		expect(ask()).not.toBeNull();
		await fireEvent.click(screen.getByText('취소'));
		expect(onclose).not.toHaveBeenCalled();
	});

	it('버리고 닫기를 고르면 닫는다', async () => {
		const onclose = vi.fn();
		render(Modal, { props: { title: '창', dirty: true, onclose, children: body } });
		await pressBackdrop();
		await fireEvent.click(ask()!);
		expect(onclose).toHaveBeenCalledTimes(1);
	});

	// admin: 창 안 [취소] 도 글이 날아가긴 마찬가지 — 호출자가 requestClose() 로 닫으면 같이 묻는다.
	it('requestClose() 도 쓰던 내용이 있으면 묻고, 없으면 바로 닫는다', async () => {
		const onclose = vi.fn();
		const { component, rerender } = render(Modal, {
			props: { title: '창', dirty: true, onclose, children: body }
		});
		component.requestClose();
		await tick();
		expect(ask()).not.toBeNull();
		expect(onclose).not.toHaveBeenCalled();
		await fireEvent.click(ask()!);
		expect(onclose).toHaveBeenCalledTimes(1);
		await rerender({ dirty: false });
		component.requestClose();
		await tick();
		expect(ask()).toBeNull();
		expect(onclose).toHaveBeenCalledTimes(2);
	});

	it('쓰던 내용이 없으면 묻지 않고 닫는다', async () => {
		const onclose = vi.fn();
		render(Modal, { props: { title: '창', dirty: false, onclose, children: body } });
		await pressBackdrop();
		expect(ask()).toBeNull();
		expect(onclose).toHaveBeenCalledTimes(1);
	});
});

/** 막을 눌렀다 뗀다 — 누름 · 뗌 둘 다 막 위. */
async function pressBackdrop() {
	const ov = document.querySelector('.modal-ov')!;
	await fireEvent.pointerDown(ov);
	await fireEvent.click(ov);
}
