import { describe, expect, it } from "vitest";
import { claimed, homeRoom } from "../src/home";

describe("names of account servers", () => {
  it("takes plain names only", () => {
    expect(homeRoom("riverside")).toBe("home:riverside");
    expect(homeRoom("the-4-us")).toBe("home:the-4-us");
    for (const bad of ["", "ab", "-abc", "abc-", "a--b", "Abc", "a.bc", "a_bc", "x".repeat(31), "secpar", "claims:1"]) expect(homeRoom(bad)).toBeNull();
  });
  it("gives one address five names a day", () => {
    let at: number[] = [];
    for (let i = 0; i < 5; i++) at = claimed(at, 1000 + i)!;
    expect(claimed(at, 1010)).toBeNull();
    expect(claimed(at, 1000 + 86400)).toHaveLength(5);
  });
});
