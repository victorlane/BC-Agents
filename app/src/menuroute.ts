/** Where a native menu item goes. App-wide preferences (BC Agents → Language) first: they belong to no workspace, so the
 *  remote controller, which keeps the menu's workspace shortcuts away from the hidden local workspace while it is
 *  in front (remotecontrol.ts), must not swallow them. Then the remote controller, then the local workspace. */
export function routeMenu(
  payload: string,
  to: { app: (payload: string) => boolean; remote: (payload: string) => boolean; workspace: (payload: string) => void },
): void {
  if (to.app(payload) || to.remote(payload)) return;
  to.workspace(payload);
}
