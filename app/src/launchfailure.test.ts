import { describe, expect, it, vi } from "vitest";

vi.mock("./api", () => ({}));
vi.mock("./store", () => ({ reportError: () => undefined }));

import { bannerView } from "./launchfailure";

describe("bannerView", () => {
  it("is the plain exited banner with resume when the agent did not end at launch", () => {
    expect(bannerView(null)).toEqual({ message: "Exited", action: "resume", actionLabel: "Resume", command: null, url: null, output: [] });
  });

  it("explains a launch failure and offers its command and a fresh retry", () => {
    const view = bannerView({
      reason: "not_found",
      message: "The codex command was not found; Codex may not be installed yet. Run the command below in a terminal, then click Retry.",
      command: "npm install -g @openai/codex",
      install_url: "https://github.com/openai/codex",
      output: ["zsh:1: command not found: codex"],
    });
    expect(view.action).toBe("retry");
    expect(view.actionLabel).toBe("Retry");
    expect(view.command).toBe("npm install -g @openai/codex");
    expect(view.url).toBe("https://github.com/openai/codex");
    expect(view.output).toEqual(["zsh:1: command not found: codex"]);
  });
});
