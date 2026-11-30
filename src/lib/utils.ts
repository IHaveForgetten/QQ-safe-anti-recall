import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";

/** Merge Tailwind class names, letting later ones win over earlier conflicts. */
export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

/** Is the page running inside the Tauri webview (as opposed to a plain browser)? */
export function isTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Which window is this page rendered in; decided by the `?window=` query parameter. */
export function windowRole(): "main" | "toast" {
  const role = new URLSearchParams(window.location.search).get("window");
  return role === "toast" ? "toast" : "main";
}

/** A short unique id, for React keys and request correlation. */
export function uid(): string {
  return Math.random().toString(36).slice(2, 10);
}
