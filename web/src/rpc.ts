// Every call to the daemon goes through here (rule 14).

import { PROTOCOL } from "./common/protocol.js";
import type { HelloResult, Methods, Notifications, RpcError } from "./common/protocol.js";

type Pending = { resolve: (value: unknown) => void; reject: (error: Error) => void };

/** An error the daemon answered with: its message, and the code callers branch on. */
export class DaemonError extends Error {
  constructor(readonly code: number, message: string) {
    super(message);
  }
}

function failure(error: RpcError): DaemonError {
  return new DaemonError(error.code, error.message);
}

export class Daemon {
  private next = 1;
  private pending = new Map<number, Pending>();
  private gone = false;
  /** Called once if the daemon goes away (stopped, restarted, crashed). */
  onClose: () => void = () => {};
  private listeners = new Map<string, Set<(params: unknown) => void>>();

  private constructor(
    private socket: WebSocket,
    readonly hello: HelloResult,
  ) {}

  /** Opens /rpc and authenticates; the token is only ever sent in this first frame. */
  static connect(token: string): Promise<Daemon> {
    return new Promise((resolve, reject) => {
      const socket = new WebSocket(`ws://${location.host}/rpc`);
      socket.onerror = () => reject(new Error("couldn't reach the daemon"));
      socket.onclose = () => reject(new Error("the daemon closed the connection"));
      socket.onopen = () => {
        socket.send(JSON.stringify({ jsonrpc: "2.0", id: 0, method: "hello", params: { protocol: PROTOCOL, token, events: true } }));
      };
      socket.onmessage = (event) => {
        const message = JSON.parse(String(event.data));
        if (message.id !== 0) return;
        if (message.error) {
          reject(failure(message.error as RpcError));
          return;
        }
        const daemon = new Daemon(socket, message.result as HelloResult);
        socket.onmessage = (e) => daemon.receive(String(e.data));
        socket.onclose = () => daemon.closed();
        resolve(daemon);
      };
    });
  }

  call<M extends keyof Methods>(method: M, params: Methods[M]["params"]): Promise<Methods[M]["result"]> {
    if (this.gone) return Promise.reject(new Error("the connection to Tasklings closed"));
    const id = this.next++;
    this.socket.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (value: unknown) => void, reject });
    });
  }

  on<N extends keyof Notifications>(event: N, listener: (params: Notifications[N]) => void): void {
    const set = this.listeners.get(event) ?? new Set();
    set.add(listener as (params: unknown) => void);
    this.listeners.set(event, set);
  }

  private receive(text: string): void {
    const message = JSON.parse(text);
    if (message.id === undefined) {
      for (const listener of this.listeners.get(message.method) ?? []) listener(message.params);
      return;
    }
    const pending = this.pending.get(message.id);
    if (!pending) return;
    this.pending.delete(message.id);
    if (message.error) pending.reject(failure(message.error as RpcError));
    else pending.resolve(message.result);
  }

  private closed(): void {
    this.gone = true;
    for (const pending of this.pending.values()) pending.reject(new Error("the daemon closed the connection"));
    this.pending.clear();
    this.onClose();
  }
}

/**
 * Opens /pty/<session>: the first frame carries the token and the size, read
 * once connected (it may have changed since the call); then binary frames are
 * terminal bytes both ways and a text frame resizes.
 */
export function openTerminal(session: string, token: string, size: () => { cols: number; rows: number }): WebSocket {
  const socket = new WebSocket(`ws://${location.host}/pty/${encodeURIComponent(session)}`);
  socket.binaryType = "arraybuffer";
  socket.addEventListener("open", () => socket.send(JSON.stringify({ token, ...size() })));
  return socket;
}

export function resizeTerminal(socket: WebSocket, cols: number, rows: number): void {
  if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ resize: [cols, rows] }));
}
