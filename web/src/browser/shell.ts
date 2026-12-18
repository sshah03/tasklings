// The desktop shell, when the page runs inside it: Tauri injects `__TAURI__`
// (the shell's `withGlobalTauri`). The shell offers four commands:
// `reconnect` (find the daemon again after it went away), `notify` (tell the
// user something needs them; the shell shows it only when the window isn't
// in front), `attention` (how many things wait, on the Dock icon) and `quit`
// (the answer when the shell asks, through `window.tasklingsQuit`, whether
// to quit).

interface TauriGlobal {
  core: { invoke(command: string, args?: Record<string, unknown>): Promise<unknown> };
}

export interface Shell {
  reconnect(): void;
  notify(title: string, body: string): void;
  attention(count: number): void;
  quit(go: boolean): void;
}

/** The shell, or null in a plain browser. */
export function desktop(): Shell | null {
  const tauri = (window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__;
  if (!tauri) return null;
  return {
    reconnect: () => void tauri.core.invoke("reconnect"),
    notify: (title, body) => void tauri.core.invoke("notify", { title, body }),
    attention: (count) => void tauri.core.invoke("attention", { count }),
    quit: (go) => void tauri.core.invoke("quit", { go }),
  };
}

/** In the shell, a link meant for a new tab (a pull request) goes to the
 * user's browser: the window itself only shows Tasklings, and navigating
 * it elsewhere makes the shell open the link outside. */
export function openLinksOutside(): void {
  if (!desktop()) return;
  document.addEventListener("click", (event) => {
    const link = (event.target as Element | null)?.closest?.("a[target=_blank]");
    if (!(link instanceof HTMLAnchorElement)) return;
    event.preventDefault();
    location.assign(link.href);
  });
}
