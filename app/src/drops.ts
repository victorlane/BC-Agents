
/** Same cap as the native `drop_save` (files.rs MAX_DROP), checked here so an oversized file is never read into
 *  the webview or sent over IPC. */
export const MAX_DROP = 100 * 1024 * 1024;

/** Copies of dropped files, by the paths `save` returns. Every size is checked before any file is read. */
export async function saveDroppedFiles(files: File[], save: (name: string, bytes: ArrayBuffer) => Promise<string>): Promise<string[]> {
  const big = files.find((f) => f.size > MAX_DROP);
  if (big) {
    const mb = Math.floor(big.size / 1024 / 1024);
    throw new Error(`The dropped file ${big.name} is ${mb} MB, over the 100 MB limit`);
  }
  return Promise.all(files.map(async (f) => save(f.name, await f.arrayBuffer())));
}
