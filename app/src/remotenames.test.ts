import { describe, it, expect } from "vitest";
import { pairingName } from "./remotenames";

const relay = "https://relay.example";
const mac = (name: string, host: string) => ({name, relay, host});

describe("names of paired remote Macs", () => {
  it("gives a second unnamed Mac its own default name", () => {
    const saved = [mac("Remote Mac", "a".repeat(32))];
    expect(pairingName("", "Remote Mac", [], {relay, host: "a".repeat(32)})).toBe("Remote Mac");
    expect(pairingName("", "Remote Mac", saved, {relay, host: "b".repeat(32)})).toBe("Remote Mac 2");
    expect(pairingName("  ", "Remote Mac", [...saved, mac("Remote Mac 2", "b".repeat(32))], {relay, host: "c".repeat(32)})).toBe("Remote Mac 3");
  });

  it("does not let a typed name duplicate another Mac's", () => {
    expect(pairingName("Office", "Remote Mac", [mac("Office", "a".repeat(32))], {relay, host: "b".repeat(32)})).toBe("Office 2");
  });

  it("keeps the name of the same Mac paired again", () => {
    const saved = [mac("Office", "a".repeat(32)), mac("Remote Mac", "b".repeat(32))];
    expect(pairingName("", "Remote Mac", saved, {relay, host: "a".repeat(32)})).toBe("Office");
    expect(pairingName("", "Remote Mac", saved, {relay, host: "b".repeat(32)})).toBe("Remote Mac");
  });

  it("stays within the stored length", () => {
    const long = "x".repeat(80);
    const name = pairingName(long, "Remote Mac", [mac(long, "a".repeat(32))], {relay, host: "b".repeat(32)});
    expect(Array.from(name).length).toBe(80);
    expect(name.endsWith(" 2")).toBe(true);
  });
});
