import { afterEach, describe, expect, it, vi } from "vitest";
import { parseHiddenRoles, readStoredJson, storedItem } from "./storedjson";
import { parseModels, parsePicks } from "./models";
import { readSizes } from "./fontsize";
import { loadWaitingSeen } from "./waitingseen";
import { savedCredential } from "../remote/channel";

// What a cut-short write, an older build or a hand edit can leave under a key the app reads at startup.
const CORRUPT = ["{", "not json", "null", "42", '"text"', "[1,2]", '{"a":1}', "true"];

describe("startup reads of saved values", () => {
  it("readStoredJson falls back on anything unparsable or of the wrong shape", () => {
    const isList = (v: unknown): v is string[] => Array.isArray(v) && v.every((s) => typeof s === "string");
    expect(readStoredJson('["a"]', isList, [])).toEqual(["a"]);
    for (const raw of [null, ...CORRUPT]) expect(readStoredJson(raw, isList, ["x"])).toEqual(["x"]);
  });

  it("hidden roles (bca.hiddenRoles): keeps known roles, drops the rest, never throws", () => {
    expect([...parseHiddenRoles('["pm","x",3,null]', ["pm", "daily"])]).toEqual(["pm"]);
    for (const raw of [null, ...CORRUPT]) expect([...parseHiddenRoles(raw, ["pm", "daily"])]).toEqual([]);
  });

  it("model lists (bca.models): only lists of models survive", () => {
    const good = { claude: [{ id: "opus", label: "Opus", efforts: ["high"] }] };
    expect(parseModels(JSON.stringify({ ...good, codex: 5, x: [{ id: 1 }], y: "s" }))).toEqual(good);
    for (const raw of [null, ...CORRUPT]) expect(parseModels(raw)).toEqual({});
  });

  it("picks (bca.picks): only a model and effort pair survives", () => {
    const good = { claude: { model: "opus", effort: "" } };
    expect(parsePicks(JSON.stringify({ ...good, codex: { model: 1 }, x: null }))).toEqual(good);
    for (const raw of [null, ...CORRUPT]) expect(parsePicks(raw)).toEqual({});
  });

  it("font sizes and waiting marks keep their defaults", () => {
    const sizes = readSizes(null);
    for (const raw of CORRUPT) expect(readSizes(raw)).toEqual(sizes);
    for (const raw of CORRUPT) expect(loadWaitingSeen({ getItem: () => raw })).toEqual({});
  });

  it("remote device credential (bca-device:<host>): a corrupt one reads as none", () => {
    const credential = { id: "2".repeat(32), key: "3".repeat(64) };
    expect(savedCredential(JSON.stringify(credential))).toEqual(credential);
    for (const raw of [null, ...CORRUPT, '{"id":"x","key":"y"}']) expect(savedCredential(raw)).toBeNull();
    // The hex tests coerce: an array holding the right digits used to pass them and break later.
    expect(savedCredential(JSON.stringify({ id: ["2".repeat(32)], key: "3".repeat(64) }))).toBeNull();
    expect(savedCredential(JSON.stringify({ id: "2".repeat(32), key: ["3".repeat(64)] }))).toBeNull();
  });
});

describe("storage that refuses to be read", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });
  const refusing = { getItem: () => { throw new DOMException("denied", "SecurityError"); } };

  it("storedItem reads as nothing saved", () => {
    vi.stubGlobal("localStorage", refusing);
    expect(storedItem("bca.models")).toBeNull();
  });

  it("the model preferences still load, with defaults", async () => {
    vi.stubGlobal("localStorage", refusing);
    vi.resetModules();
    const models = await import("./models");
    expect(models.modelsOf("claude")).toEqual([]);
    expect(models.pickFor("claude")).toEqual({ model: "", effort: "" });
  });
});
