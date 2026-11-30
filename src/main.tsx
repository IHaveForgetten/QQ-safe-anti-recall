import React from "react";
import ReactDOM from "react-dom/client";
import "./index.css";
import "./styles/app.css";
import App from "./App";
import { windowRole } from "./lib/utils";

function followSystemTheme(): void {
  const query = window.matchMedia("(prefers-color-scheme: dark)");
  const apply = () => document.documentElement.classList.toggle("dark", query.matches);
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
