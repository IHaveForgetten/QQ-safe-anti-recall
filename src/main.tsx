import React from "react";
import ReactDOM from "react-dom/client";
import "./index.css";
import "./styles/app.css";
import App from "./App";
import { getBackend } from "./lib/bridge";
import { windowRole } from "./lib/utils";

function followSystemTheme(): void {
  const query = window.matchMedia("(prefers-color-scheme: dark)");
  const apply = () => {
    document.documentElement.classList.toggle("dark", query.matches);
    // The sidebar mark changes colour with the theme, so the title bar and the
    // taskbar icon have to follow it as well.
    void getBackend()
      .setWindowIcon(query.matches)
      .catch((error) => console.error("无法更新窗口图标", error));
  };
  apply();
  query.addEventListener("change", apply);
}

followSystemTheme();
document.documentElement.classList.toggle("role-toast", windowRole() === "toast");

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
