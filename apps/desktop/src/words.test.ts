import { describe, expect, it } from "vitest";
import type { DictionaryWord } from "./api";
import { showDictionaryCount, dictionaryIsFull, exportWords, isDictionaryFull, parseWords } from "./words";

const word = (term: string, soundsLike: string[] = []): DictionaryWord => ({ term, soundsLike, source: "user" });

describe("a word list", () => {
  it("is written one word a line, with what it sounds like after an equals sign", () => {
    expect(exportWords([word("Toshkent"), word("Payme", ["peymi", "peyme"])])).toBe("Toshkent\nPayme = peymi, peyme");
  });

  it("reads back what it wrote", () => {
    const list = [word("Toshkent"), word("Payme", ["peymi", "peyme"])];
    expect(parseWords(exportWords(list))).toEqual(list.map(({ term, soundsLike }) => ({ term, soundsLike })));
  });

  it("forgives blank lines, stray spaces and Windows line ends", () => {
    expect(parseWords("  Uzum  \r\n\r\n = nothing\r\nHumo=humo ,  xumo,\n")).toEqual([
      { term: "Uzum", soundsLike: [] },
      { term: "Humo", soundsLike: ["humo", "xumo"] },
    ]);
  });
});

describe("the dictionary limit", () => {
  it("is full only when a limit is set and reached", () => {
    expect(dictionaryIsFull(49, 50)).toBe(false);
    expect(dictionaryIsFull(50, 50)).toBe(true);
    expect(dictionaryIsFull(80, 50)).toBe(true);
    expect(dictionaryIsFull(5_000, null)).toBe(false);
  });

  it("shows the count only past half the limit", () => {
    expect(showDictionaryCount(10, 5_000)).toBe(false);
    expect(showDictionaryCount(25, 50)).toBe(true);
    expect(showDictionaryCount(4_000, null)).toBe(false);
  });

  it("tells a full dictionary apart from a bad word", () => {
    expect(isDictionaryFull("DICTIONARY_FULL")).toBe(true);
    expect(isDictionaryFull(new Error("DICTIONARY_FULL"))).toBe(true);
    expect(isDictionaryFull("invalid dictionary term")).toBe(false);
  });
});
