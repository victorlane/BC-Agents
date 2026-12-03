/** Right-click items shared by the tab and the sidebar: Mark as Unread and Pin. */
import type { AgentView } from "./format";
import type { MenuItem } from "./menu";
import { getPinnedTasks, markUnread, setTaskPinned } from "./store";

/** Mark as Unread: a reply already looked at counts as new again, back in Waiting for you. */
export function unreadItem(agent: AgentView | undefined): MenuItem[] {
  return agent?.status === "needs_reply" && agent.mark === "parked" ? [{ label: "Mark as Unread", run: () => markUnread(agent.name) }] : [];
}

/** Pin keeps the task first in its project. */
export function pinItem(taskId: string | undefined): MenuItem[] {
  if (!taskId) return [];
  const pinned = getPinnedTasks().has(taskId);
  return [{ label: pinned ? "Unpin" : "Pin", run: () => setTaskPinned(taskId, !pinned) }];
}
