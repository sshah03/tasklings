// One attached terminal: xterm.js over /pty/<session>. Only the visible
// terminal is attached, so hidden ones don't fight over the size.

import { Terminal } from "/vendor/xterm.mjs";
import { FitAddon } from "/vendor/addon-fit.mjs";
import { openTerminal, resizeTerminal } from "../rpc.js";

export class Attached {
  private term: Terminal;
  private fit = new FitAddon();
  private socket: WebSocket;
  /** Refits whenever its box changes size: the window, and a card opening
   * or closing above it. */
  private resized = new ResizeObserver(() => this.fit.fit());

  constructor(
    readonly session: string,
    container: HTMLElement,
    token: string,
  ) {
    this.term = new Terminal({
      fontFamily: '"SF Mono", ui-monospace, Menlo, monospace',
      fontSize: 13,
      cursorBlink: true,
      // tmux takes the mouse (to scroll its history); Option-drag still
      // selects here.
      macOptionClickForcesSelection: true,
      theme: { background: "#161616", foreground: "#E4E4E1", cursor: "#E4E4E1" },
    });
    this.term.loadAddon(this.fit);
    this.term.open(container);
    this.fit.fit();
    this.socket = openTerminal(session, token, () => ({ cols: this.term.cols, rows: this.term.rows }));
    const encoder = new TextEncoder();
    this.socket.addEventListener("message", (event) => {
      if (event.data instanceof ArrayBuffer) this.term.write(new Uint8Array(event.data));
    });
    this.socket.addEventListener("close", () => this.term.write("\r\n[detached]\r\n"));
    this.term.onData((data) => {
      if (this.socket.readyState === WebSocket.OPEN) this.socket.send(encoder.encode(data));
    });
    this.term.onResize(({ cols, rows }) => resizeTerminal(this.socket, cols, rows));
    this.resized.observe(container);
    this.term.focus();
  }

  dispose(): void {
    this.resized.disconnect();
    this.socket.close();
    this.term.dispose();
  }
}
