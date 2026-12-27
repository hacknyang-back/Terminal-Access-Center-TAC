// Keystrokes leave in the order they were typed. Every write is a separate async call to the core, and two calls
// that are under way at the same time may overtake each other. So only one is sent at a time; what is typed
// meanwhile is collected and goes out as the next one.
export class InputQueue {
  private pending = "";
  private busy = false;

  constructor(private send: (data: string) => Promise<unknown>) {}

  push(data: string) {
    this.pending += data;
    if (!this.busy) void this.drain();
  }

  /** the connection is gone: what was typed for it must not reach the next one */
  clear() {
    this.pending = "";
  }

  private async drain() {
    this.busy = true;
    while (this.pending) {
      const data = this.pending;
      this.pending = "";
      try {
        await this.send(data);
      } catch {
        // Closed meanwhile: the "closed" event tells the user. What was typed after it must not arrive without it: the
        // end of a command alone can be another command.
        this.pending = "";
      }
    }
    this.busy = false;
  }
}
