import type { DictionaryWord } from "./api";

/**
 * One word a line, and what it is often misheard as after a `=`, the same form import reads:
 *
 *     Toshkent
 *     Payme = peymi, peyme
 */
export function exportWords(words: readonly DictionaryWord[]): string {
  return words.map((word) => (word.soundsLike.length > 0 ? `${word.term} = ${word.soundsLike.join(", ")}` : word.term)).join("\n");
}

/** What a new word that does not fit the plan fails with. The same text is in the Tauri side. */
export const DICTIONARY_FULL = "DICTIONARY_FULL";

export function isDictionaryFull(error: unknown): boolean {
  return String(error).includes(DICTIONARY_FULL);
}

/** Whether the plan's limit is reached. No limit is never full. */
export function dictionaryIsFull(count: number, limit: number | null): boolean {
  return limit !== null && count >= limit;
}

/** The count is worth showing once half the plan's limit is used: far below it, it is only noise. */
export function showDictionaryCount(count: number, limit: number | null): limit is number {
  return limit !== null && count * 2 >= limit;
}

export interface ImportedWord {
  term: string;
  soundsLike: string[];
}

export function parseWords(text: string): ImportedWord[] {
  const words: ImportedWord[] = [];
  for (const line of text.split(/\r?\n/)) {
    const [term, forms] = line.split("=", 2);
    const clean = term?.trim();
    if (!clean) continue;
    words.push({ term: clean, soundsLike: forms ? forms.split(",").map((form) => form.trim()).filter(Boolean) : [] });
  }
  return words;
}
