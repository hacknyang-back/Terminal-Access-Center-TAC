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

/** Where the cat may be, in px from the left of the toolbar. `free` to `right`: nothing is there. `left` to `free`: only to walk over */
export interface Places {
  left: number;
  free: number;
  right: number;
}

const between = (a: number, b: number) => a + Math.random() * (b - a);
const clamp = (v: number, a: number, b: number) => Math.min(Math.max(a, b), Math.max(a, v));
/** from the cat to a box right in front of it */
const REACH = CELL * 0.52;

/** What the cat does, as the waits in between (ms). Nothing runs on its own: without the timer there is no next step */
type Acts = Generator<number, void>;

export class RoamingCat {
  private places: Places = { left: 0, free: 0, right: 0 };
  private x = Number.NaN;
  private dir = 1;
  private frame = 0;
  private box = 0;
  private held = false;
  private round = 0;
  private sat = false;
  private leaving = false;
  private timer: number | undefined;
  private cat: HTMLElement;
  private drop: HTMLElement;
  private zzz: HTMLElement;

  constructor(private layer: HTMLElement) {
    [this.cat, this.drop, this.zzz] = [...layer.children] as HTMLElement[];
  }

  private play(acts: Acts) {
    const step = () => {
      const r = acts.next();
      if (!r.done) this.timer = window.setTimeout(step, r.value);
    };
    step();
  }
  private draw(pose: string) {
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
  private *walk(to: () => number, pose: "roam" | "walk", pace = STEP, least = () => this.places.free): Acts {
    for (;;) {
      const goal = clamp(to(), least(), this.places.right);
      const far = goal - this.x;
      if (Math.abs(far) < pace) {
        this.x = goal;
        return;
      }
      this.dir = Math.sign(far);
      this.x += this.dir * pace;
      this.draw(pose + (this.frame++ % 8));
      yield 100;
    }
  }

  /** Fetches the box, puts it down far away and is happy. Only a game: it has nothing to do with file transfers */
  private *errand(): Acts {
    const p = () => this.places;
    if (p().right - p().free < CELL * 2) return yield* this.stroll();
    let side = Math.sign(this.box - this.x) || 1;
    const beside = () => this.box - side * REACH;
    if (beside() < p().free) side = -1;
    else if (beside() > p().right) side = 1;
    yield* this.walk(beside, "roam");
    this.dir = side;
    this.draw("stand");
    yield 500;
    this.held = true;
    this.showBox();
    this.draw("wait");
    yield 500;
    const share = (this.x - p().free) / (p().right - p().free) < 0.5 ? between(0.72, 1) : between(0, 0.28);
    yield* this.walk(() => p().free + REACH + (p().right - p().free - 2 * REACH) * share, "walk");
    this.draw("wait");
    yield 400;
    this.putDown();
    for (let i = 0; i < 8; i++) {
      this.draw("done" + (i % 2));
      yield 200;
    }
  }
  private putDown() {
    if (this.held) this.box = clamp(this.x + this.dir * REACH, this.places.free, this.places.right);
    this.held = false;
    this.showBox();
  }

  /** Walks anywhere, also over the box for typing. It stops only where nothing is */
  private *stroll(): Acts {
    const at = Math.random();
    yield* this.walk(() => this.places.left + (this.places.right - this.places.left) * at, "roam", STEP, () => this.places.left);
    yield* this.walk(() => this.x, "roam");
    for (const [pose, a, b] of [["stand", 900, 1600], ["look", 900, 1600], ["stand", 500, 500]] as const) {
      this.draw(pose);
      yield between(a, b);
    }
  }

  private *rest(doze: boolean, long: number): Acts {
    this.draw("sit");
    yield between(3000, 5000) * long;
    this.draw("sit2");
    yield between(1500, 2500);
    this.draw("sit");
    yield between(3000, 5000) * long;
    if (!doze) return;
    this.nap(true);
    for (let i = 0; i < 6 * long; i++) {
      this.draw("nap" + (i % 2));
      yield 1500;
    }
    this.nap(false);
    this.draw("sit");
    yield 900;
  }

  private *life(first?: Acts): Acts {
    if (first) yield* first;
    for (; ; this.round++) {
      const long = this.round ? 3 : 1; // the first round is short, so that people see it
      yield* this.errand();
      yield* this.rest(false, long);
      yield* this.stroll();
      yield* this.rest(this.round % 2 === 0, long);
    }
  }

  start() {
    this.end();
    this.play(this.life(this.sat ? this.back() : undefined));
  }
  /** After a pause it does not begin with the box: a cheer right after a real transfer would look like its result */
  private *back(): Acts {
    yield* this.stroll();
    yield* this.rest(false, 1);
  }

  /** Sits down where it is and does nothing until `start` */
  stay() {
    this.end();
    this.sat = true;
    this.x = clamp(this.x, this.places.free, this.places.right);
    this.draw("sit");
  }

  /** The places changed */
  fit(places: Places) {
    this.places = places;
    this.layer.hidden = places.right - places.free < 20;
    if (Number.isNaN(this.x)) {
      this.x = Math.max(places.left, places.free - 150);
      this.box = places.free + (places.right - places.free) * 0.12;
    }
    this.box = clamp(this.box, places.free, places.right);
    const pose = this.layer.dataset.pose;
    // over the box for typing it may only be on its way
    const x = clamp(this.x, !pose || pose.startsWith("roam") ? Math.min(this.x, places.free) : places.free, places.right);
    if (x !== this.x) {
      this.x = x;
      if (pose) this.draw(pose);
    }
    this.showBox();
  }

  /** Someone wants to type where it walks: it goes to the free part, faster than usual */
  makeRoom() {
    if (this.leaving || this.x >= this.places.left) return;
    this.end();
    this.leaving = true;
    this.play(this.life(this.leave()));
  }
  private *leave(): Acts {
    yield* this.walk(() => this.places.left + 14, "roam", STEP * 3);
    this.leaving = false;
    yield* this.rest(false, 1);
  }

  /** No timer is left */
  end() {
    window.clearTimeout(this.timer);
    this.leaving = false;
    this.nap(false);
    this.putDown();
  }
}
