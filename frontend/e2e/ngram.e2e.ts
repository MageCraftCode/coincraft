import { expect, test } from '@playwright/test';
import { ngramMatch, sameName } from '../src/lib/ngram.ts';

test('ngram_match_ignores_case_and_accents_and_tolerates_typos', () => {
	expect(ngramMatch('Zapatería', 'za')).toBe(true);
	expect(ngramMatch('cafe', 'CAFÉ')).toBe(true);
	expect(ngramMatch('casa', 'za')).toBe(false);
	expect(ngramMatch('gasolina', 'gasolna')).toBe(true); // typo keeps enough trigrams
	expect(ngramMatch('gasolina', 'gimnasio')).toBe(false);
	expect(ngramMatch('viaje', '')).toBe(true);
	expect(sameName('Café', ' cafe ')).toBe(true);
});
