// The cat in the toolbar. It lives by itself: nothing in TAC starts it, and it says nothing about TAC.
// It draws one picture every 0.1 s while it walks. While it sits there is a single timer, or none at all.
import type { CSSProperties } from "react";

/** One picture holds all poses, 8 in a row. public/cat.webp, twice as big as on the screen */
const NAMES = [
  "roam0", "roam1", "roam2", "roam3", "roam4", "roam5", "roam6", "roam7",
  "stand", "look", "nap0", "nap1", "sit2", "walk0", "walk1", "walk2",
  "walk3", "walk4", "walk5", "walk6", "walk7", "wait", "done0", "done1",
  "sit", "box",
];
export const CELL = 38;
const STEP = 3;
const shift = (name: string) => {
  const i = NAMES.indexOf(name);
  return `${-(i % 8) * CELL}px ${-(i >> 3) * CELL}px`;
};
export const BOX_STYLE: CSSProperties = { backgroundPosition: shift("box") };

/** Where the cat may be, in px from the left of the toolbar. `free` to `right`: nothing is there. `left` to `free`: only to walk through */
export interface Places {
  left: number;
  free: number;
  right: number;
}

const STOP = Symbol("stop");
const between = (a: number, b: number) => a + Math.random() * (b - a);
const clamp = (v: number, a: number, b: number) => Math.min(Math.max(a, b), Math.max(a, v));
/** from the cat to a box right in front of it */
const REACH = CELL * 0.52;

export class RoamingCat {
  private places: Places = { left: 0, free: 0, right: 0 };
  private x = Number.NaN;
  private dir = 1;
  private frame = 0;
  private box = 0;
  private held = false;
  private round = 0;
  private timer: number | undefined;
  private cancel: (() => void) | undefined;
  private cat: HTMLElement;
  private drop: HTMLElement;
  private zzz: HTMLElement;
  /** how many pictures were drawn, for the tests and for measuring */
  drawn = 0;

  constructor(private layer: HTMLElement) {
    [this.cat, this.drop, this.zzz] = [...layer.children] as HTMLElement[];
  }

  private sleep(ms: number) {
    return new Promise<void>((ok, no) => {
      this.cancel = () => no(STOP);
      this.timer = window.setTimeout(ok, ms);
    });
  }
  private halt() {
    window.clearTimeout(this.timer);
    this.cancel?.();
    this.cancel = undefined;
  }
  private draw(pose: string) {
    this.drawn++;
    this.layer.dataset.pose = pose;
    this.cat.style.backgroundPosition = shift(pose);
    this.cat.style.transform = `translateX(${Math.round(this.x)}px) scaleX(${this.dir})`;
  }
  private showBox() {
    this.drop.style.visibility = this.held ? "hidden" : "visible";
    this.drop.style.transform = `translateX(${Math.round(this.box)}px)`;
  }
  private nap(on: boolean) {
    this.zzz.style.visibility = on ? "visible" : "hidden";
    this.zzz.style.transform = `translateX(${Math.round(this.x)}px)`;
  }

  /** Walks to where `to` says. The place can move on the way, when the window gets smaller or someone types */
  private async walk(to: () => number, pose: "roam" | "walk", pace = STEP) {
    for (;;) {
      const far = to() - this.x;
      if (Math.abs(far) < pace) {
        this.x = to();
        return;
      }
      this.dir = Math.sign(far);
      this.x += this.dir * pace;
      this.draw(pose + (this.frame++ % 8));
      await this.sleep(100);
    }
  }

  /** Fetches the box, puts it down far away and is happy. Only a game: it has nothing to do with file transfers */
  private async errand() {
    const p = () => this.places;
    if (p().right - p().free < CELL * 2) return this.stroll();
    let side = Math.sign(this.box - this.x) || 1;
    const beside = () => this.box - side * REACH;
    if (beside() < p().free) side = -1;
    else if (beside() > p().right) side = 1;
    await this.walk(beside, "roam");
    this.dir = side;
    this.draw("stand");
    await this.sleep(500);
    this.held = true;
    this.showBox();
    this.draw("wait");
    await this.sleep(500);
    const share = (this.x - p().free) / (p().right - p().free) < 0.5 ? between(0.72, 1) : between(0, 0.28);
    await this.walk(() => p().free + REACH + (p().right - p().free - 2 * REACH) * share, "walk");
    this.draw("wait");
    await this.sleep(400);
    this.held = false;
    this.box = this.x + this.dir * REACH;
    this.showBox();
    for (let i = 0; i < 8; i++) {
      this.draw("done" + (i % 2));
      await this.sleep(200);
    }
  }

  private async stroll() {
    const at = Math.random();
    await this.walk(() => this.places.left + (this.places.right - this.places.left) * at, "roam");
    for (const [pose, a, b] of [["stand", 900, 1600], ["look", 900, 1600], ["stand", 500, 500]] as const) {
      this.draw(pose);
      await this.sleep(between(a, b));
    }
  }

  /** Sits, and sometimes sleeps, where nothing is. Over the box for typing it only walks */
  private async rest(doze: boolean, long: number) {
    const at = between(0.05, 0.95);
    if (this.x < this.places.free) await this.walk(() => this.places.free + (this.places.right - this.places.free) * at, "roam");
    this.draw("sit");
    await this.sleep(between(3000, 5000) * long);
    this.draw("sit2");
    await this.sleep(between(1500, 2500));
    this.draw("sit");
    await this.sleep(between(3000, 5000) * long);
    if (!doze) return;
    this.nap(true);
    for (let i = 0; i < 6 * long; i++) {
      this.draw("nap" + (i % 2));
      await this.sleep(1500);
    }
    this.nap(false);
    this.draw("sit");
    await this.sleep(900);
  }

  private async life(first?: () => Promise<void>) {
    try {
      await first?.();
      for (; ; this.round++) {
        const long = this.round ? 3 : 1; // the first round is short, so that people see it
        await this.errand();
        await this.rest(false, long);
        await this.stroll();
        await this.rest(this.round % 2 === 0, long);
      }
    } catch (e) {
      if (e !== STOP) throw e;
    }
  }

  start() {
    this.halt();
    void this.life(this.round ? () => this.rest(false, 1) : undefined);
  }

  /** Sits down where it is and does nothing until `start` */
  stay() {
    this.halt();
    this.nap(false);
    if (this.held) {
      this.held = false;
      this.box = clamp(this.x + this.dir * REACH, this.places.free, this.places.right);
    }
    this.x = clamp(this.x, this.places.free, this.places.right);
    this.showBox();
    this.draw("sit");
  }

  /** The places changed. A cat that is in the way goes to the free part first */
  fit(places: Places) {
    this.places = places;
    this.layer.hidden = places.right - places.free < 20;
    if (Number.isNaN(this.x)) {
      this.x = Math.max(places.left, places.free - 150);
      this.box = places.free + (places.right - places.free) * 0.12;
    }
    this.box = clamp(this.box, places.free, places.right);
    const x = Math.min(this.x, Math.max(places.free, places.right));
    if (x !== this.x) {
      this.x = x;
      if (this.layer.dataset.pose) this.draw(this.layer.dataset.pose);
    }
    this.showBox();
  }
  get inTheWay() {
    return this.x < this.places.left;
  }
  makeRoom() {
    this.halt();
    this.nap(false);
    this.held = false;
    this.showBox();
    void this.life(async () => {
      await this.walk(() => this.places.left + 14, "roam", STEP * 3);
      await this.rest(false, 1);
    });
  }

  end() {
    this.halt();
  }
}
