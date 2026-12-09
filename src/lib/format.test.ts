// Unit tests for the pure helpers the interface leans on. Kept small on
// purpose: these pin the conversions that broke before, not the rendering.
import { describe, expect, it } from "vitest";
import { clock, parseClock, sizeMb } from "./format";
import { gaps, toContent, toPlay, type TimeMap } from "./timemap";

describe("clock", () => {
  it("prints minutes and seconds under an hour", () => {
    expect(clock(0)).toBe("0:00");
    expect(clock(65)).toBe("1:05");
    expect(clock(599)).toBe("9:59");
  });

  it("prints hours once there are any", () => {
    expect(clock(3600)).toBe("1:00:00");
    expect(clock(3725)).toBe("1:02:05");
  });

  it("never goes negative", () => {
    expect(clock(-5)).toBe("0:00");
  });
});

describe("parseClock", () => {
  it("round-trips what clock() prints", () => {
    for (const seconds of [0, 7, 65, 599, 3600, 3725]) expect(parseClock(clock(seconds))).toBe(seconds);
  });

  it("rejects text that is not a timestamp", () => {
    expect(parseClock("")).toBeNull();
    expect(parseClock("12")).toBeNull();
    expect(parseClock("a:b")).toBeNull();
    expect(parseClock("1:2:3:4")).toBeNull();
  });
});

describe("sizeMb", () => {
  it("switches to gigabytes at 1024 MB", () => {
    expect(sizeMb(960)).toBe("960 MB");
    expect(sizeMb(1024)).toBe("1.0 GB");
    expect(sizeMb(1434)).toBe("1.4 GB");
  });
});

describe("timemap", () => {
  // The playing file has a 5 s ad the subtitles never heard (5–10 s of its own
  // clock), so everything after that point is shifted by 5 s.
  const map: TimeMap = {
    playBytes: 1,
    method: "manual",
    pieces: [
      { refStart: 0, refEnd: 5, playStart: 0 },
      { refStart: 5, refEnd: 25, playStart: 10 },
    ],
  };

  it("leaves subtitle time alone inside the first shared stretch", () => {
    expect(toPlay(map, 0)).toBe(0);
    expect(toPlay(map, 4)).toBe(4);
  });

  it("jumps over the ad to where the speech resumes", () => {
    expect(toPlay(map, 5)).toBe(10);
    expect(toPlay(map, 20)).toBe(25);
  });

  it("maps player time back to subtitles", () => {
    expect(toContent(map, 0).at).toBe(0);
    // 5 s into the ad: the last subtitle line holds until speech resumes at 10 s.
    expect(toContent(map, 5).at).toBe(5);
    expect(toContent(map, 15).at).toBe(10);
  });

  it("holds the last line inside an ad and says where speech resumes", () => {
    const held = toContent(map, 7);
    expect(held.at).toBe(5);
    expect(held.gapEnd).toBe(10);
  });

  it("reports the ad as a gap", () => {
    expect(gaps(map)).toEqual([{ start: 5, end: 10 }]);
  });

  it("is the identity when there is no map", () => {
    expect(toPlay(null, 42)).toBe(42);
    expect(toContent(undefined, 42).at).toBe(42);
    expect(gaps(null)).toEqual([]);
  });
});
