import { createRoot } from "react-dom/client";
import "@xterm/xterm/css/xterm.css";
import "./styles.css";
import { App } from "./App";
import { refuseForeignDrops } from "./drops";

refuseForeignDrops(window);

createRoot(document.getElementById("root")!).render(<App />);
