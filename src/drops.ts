/**
 * A file or link dropped anywhere on the window would be opened in place of TAC. TAC's own drops (tabs, sessions, files
 * between the panels) are handled before the event gets here; every other one ends here. Text may go into input fields.
 */
export function refuseForeignDrops(w: Window) {
  const stop = (e: DragEvent) => {
    const field = (e.target as Element | null)?.tagName === "INPUT" && !e.dataTransfer?.types.includes("Files");
    if (e.defaultPrevented || field) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = "none";
  };
  w.addEventListener("dragover", stop);
  w.addEventListener("drop", stop);
}
