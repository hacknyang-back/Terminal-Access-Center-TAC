import { useEffect, useRef, useSyncExternalStore } from "react";
import { BOX_STYLE, CELL, RoamingCat, type Places } from "./roamingCat";
import { catHasToSit, onTransfers } from "./transfers";

/** Lies over the toolbar and lets every click through. `tabId`: the tab in front */
export function CatLayer({ tabId }: { tabId: string | null }) {
  const layer = useRef<HTMLDivElement>(null);
  const sit = useSyncExternalStore(onTransfers, () => catHasToSit(tabId));
  const sitRef = useRef(sit);
  sitRef.current = sit;
  const settle = useRef(() => {});

  useEffect(() => {
    const el = layer.current!;
    const bar = el.parentElement!;
    const quick = bar.querySelector<HTMLElement>(".quick")!;
    const input = quick.querySelector("input")!;
    const gap = bar.querySelector<HTMLElement>(".tb-gap")!;
    const cat = new RoamingCat(el);
    const motion = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    const still = () => sitRef.current || el.hidden || document.hidden || motion?.matches || !document.hasFocus();
    const measure = (): Places => {
      const free = gap.offsetLeft;
      const typing = input.value !== "" || document.activeElement === input;
      return { left: typing ? free : quick.offsetLeft, free, right: free + gap.offsetWidth - CELL };
    };
    const fit = () => {
      const was = el.hidden;
      cat.fit(measure());
      if (still()) cat.stay();
      else if (was) cat.start();
      else cat.makeRoom();
    };
    settle.current = () => (still() ? cat.stay() : cat.start());
    const onWindow = () => settle.current();

    cat.fit(measure());
    settle.current();
    const watch = new ResizeObserver(fit);
    watch.observe(gap);
    watch.observe(quick);
    for (const e of ["focus", "blur", "input"]) input.addEventListener(e, fit);
    window.addEventListener("focus", onWindow);
    window.addEventListener("blur", onWindow);
    document.addEventListener("visibilitychange", onWindow);
    motion?.addEventListener?.("change", onWindow);
    return () => {
      cat.end();
      watch.disconnect();
      for (const e of ["focus", "blur", "input"]) input.removeEventListener(e, fit);
      window.removeEventListener("focus", onWindow);
      window.removeEventListener("blur", onWindow);
      document.removeEventListener("visibilitychange", onWindow);
      motion?.removeEventListener?.("change", onWindow);
    };
  }, []);

  const first = useRef(true);
  useEffect(() => {
    if (first.current) first.current = false;
    else settle.current();
  }, [sit]);

  return (
    <div className="cat-layer" aria-hidden="true" ref={layer}>
      <i className="cat" />
      <i className="cat" style={BOX_STYLE} />
      <i className="cat-z">z</i>
    </div>
  );
}
