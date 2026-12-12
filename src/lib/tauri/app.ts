import { invoke } from "@tauri-apps/api/core";

/** Write pending localStorage changes to the settings file (see
 *  src-tauri/src/persist.rs). Never rejects and never waits more than 1s, so a
 *  broken save can't stop the app from quitting. */
export async function flushStore(): Promise<void> {
  const flush = (window as any).__mdhero_flush_store as (() => Promise<void>) | undefined;
  if (!flush) return;
  await Promise.race([
    flush().catch(() => {}),
    new Promise<void>((resolve) => setTimeout(resolve, 1000)),
  ]);
}

/** Hard-exit the app, after the last settings change is on disk. */
export async function quitApp(): Promise<void> {
  await flushStore();
  await invoke("quit_app").catch(() => {});
}
