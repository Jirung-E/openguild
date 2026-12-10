// BUG-412: 겹친 형광펜 합치기.
import { describe, it, expect } from 'vitest';
import { planAdd, coverage, marksAt, type Placed } from './highlight-plan';

const text = '가나다라마바사 아자차카타파하';
const at = (w: string, id: string): Placed => {
	const s = text.indexOf(w);
	return { id, s, e: s + w.length };
};
const span = (w: string): [number, number] => {
	const s = text.indexOf(w);
	return [s, s + w.length];
};

describe('BUG-412 planAdd', () => {
	const marks = [at('나다라', 'a'), at('마바', 'b'), at('카타', 'c')];

	it('겹치거나 맞닿은 것을 모두 하나로 — 넓어져 새로 닿는 것까지', () => {
		const p = planAdd(text, ...span('라마'), marks)!;
		expect(p.remove.sort()).toEqual(['a', 'b']);
		expect(p.add.map((q) => q.exact)).toEqual(['나다라마바']);
		expect(p.add[0].prefix).toBe('가');
	});

	it('맞닿기만 해도 잇는다', () => {
		const p = planAdd(text, ...span('사'), [marks[1]])!;
		expect(p.add[0].exact).toBe('마바사');
		expect(p.remove).toEqual(['b']);
	});

	it('칠한 곳 하나 안이면 바꿀 것이 없다', () => {
		expect(planAdd(text, ...span('다'), [marks[0]])).toBeNull();
		expect(planAdd(text, ...span('나다라'), [marks[0]])).toBeNull();
	});

	it('예전에 겹쳐 둔 둘 안을 칠하면 하나로 정리한다', () => {
		const dup = [at('나다라', 'a'), at('다라', 'a2')];
		const p = planAdd(text, ...span('다'), dup)!;
		expect(p.remove.sort()).toEqual(['a', 'a2']);
		expect(p.add[0].exact).toBe('나다라');
	});

	it('떨어진 곳은 그대로 새로 칠한다', () => {
		const p = planAdd(text, ...span('아자'), marks)!;
		expect(p.remove).toEqual([]);
		expect(p.add[0].exact).toBe('아자');
	});
});

describe('BUG-412 coverage · marksAt', () => {
	const marks = [at('나다', 'a'), at('다라', 'b')];
	it('칠한 글자 · 안 칠한 글자가 있는지 — 공백은 세지 않는다', () => {
		expect(coverage(text, ...span('나다라'), marks)).toEqual({ painted: true, unpainted: false });
		expect(coverage(text, ...span('가나'), marks)).toEqual({ painted: true, unpainted: true });
		expect(coverage(text, ...span('사 아'), marks)).toEqual({ painted: false, unpainted: true });
		expect(coverage(text, ...span(' '), marks)).toEqual({ painted: false, unpainted: false });
	});
	it('누른 자리의 형광펜은 겹친 것까지 모두', () => {
		expect(marksAt(text.indexOf('다'), marks).sort()).toEqual(['a', 'b']);
		expect(marksAt(text.indexOf('가'), marks)).toEqual([]);
	});
});
