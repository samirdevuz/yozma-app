import { describe, expect, it } from "vitest";
import { asFail, clock, extensionOf, failMessage, minutes } from "./files";
import { translator } from "./i18n";

const t = translator("en");

describe("files", () => {
  it("shows how far the reading is like a player does", () => {
    expect(clock(0)).toBe("0:00");
    expect(clock(75)).toBe("1:15");
    expect(clock(3725)).toBe("1:02:05");
  });

  it("rounds minutes up, so a few seconds never read as none", () => {
    expect(minutes(1)).toBe(1);
    expect(minutes(120)).toBe(2);
    expect(minutes(121)).toBe(3);
  });

  it("knows the extensions the computer reads, whatever their case", () => {
    expect(extensionOf("audio_2026-12-18.OGG")).toBe("ogg");
    expect(extensionOf("Meeting.m4a")).toBe("m4a");
    expect(extensionOf("notes.txt")).toBe("");
    expect(extensionOf("no-dot")).toBe("");
  });

  it("says nothing about a stop the person asked for", () => {
    expect(failMessage({ code: "cancelled", text: "so far", seconds: 0, left: 0 }, t)).toBeNull();
  });

  it("says how long the file is and how much is left", () => {
    expect(failMessage({ code: "too_long", text: "", seconds: 3601, left: 1800 }, t)).toBe(
      "The file is 61 min, and 30 min are left this month.",
    );
  });

  it("turns anything unexpected into a plain failure", () => {
    expect(asFail(new Error("boom")).code).toBe("failed");
    expect(asFail({ code: "plan", text: "" }).code).toBe("plan");
  });
});
