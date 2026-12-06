import { useEffect, useState } from "react";
import { AppProvider, useApp } from "./app/AppContext";
import { StatusBar } from "./components/StatusBar";
import { TopNav, type Page } from "./components/TopNav";
import { DiagnosticsPage } from "./pages/Diagnostics";
import { LauncherPage } from "./pages/Launcher";
import { SettingsPage } from "./pages/Settings";
import { TimelinePage } from "./pages/Timeline";
import { ToastPage } from "./pages/Toast";
import { WizardPage } from "./pages/Wizard";
import { cn, windowRole } from "./lib/utils";

const SIDEBAR_KEY = "qq-safe-anti-recall.sidebarCollapsed";
/** The key used before the project was renamed; read once so existing users keep their state. */
const LEGACY_SIDEBAR_KEY = "qqplus.sidebarCollapsed";

function readCollapsed(): boolean {
  try {
    const current = window.localStorage.getItem(SIDEBAR_KEY);
    if (current !== null) return current === "1";
    const legacy = window.localStorage.getItem(LEGACY_SIDEBAR_KEY);
    if (legacy !== null) {
      window.localStorage.setItem(SIDEBAR_KEY, legacy);
      window.localStorage.removeItem(LEGACY_SIDEBAR_KEY);
      return legacy === "1";
    }
    return false;
  } catch {
    return false;
  }
}

function Shell() {
  const [page, setPage] = useState<Page>("timeline");
  const [collapsed, setCollapsed] = useState(readCollapsed);
  const { phase } = useApp();

  const toggleCollapse = () =>
    setCollapsed((previous) => {
      const next = !previous;
      try {
        window.localStorage.setItem(SIDEBAR_KEY, next ? "1" : "0");
      } catch {
        // Private mode: the setting simply is not persisted.
      }
      return next;
    });

  // A clicked reminder asks the main window to show the timeline.
  useEffect(() => {
    const onNavigate = (event: Event) => setPage((event as CustomEvent<Page>).detail);
    window.addEventListener("qq-safe-anti-recall:navigate", onNavigate);
    return () => window.removeEventListener("qq-safe-anti-recall:navigate", onNavigate);
  }, []);

  if (phase === "wizard") return <WizardPage />;

  return (
    <div className="app-backdrop h-screen overflow-hidden">
      <div className={cn("app-shell", collapsed && "is-collapsed")}>
        <TopNav page={page} onNavigate={setPage} collapsed={collapsed} onToggleCollapse={toggleCollapse} />
        <main className="app-content">
          {page === "timeline" && <TimelinePage />}
          {page === "settings" && <SettingsPage />}
          {page === "diagnostics" && <DiagnosticsPage />}
          {page === "launcher" && <LauncherPage />}
        </main>
        <StatusBar />
      </div>
    </div>
  );
}

export default function App() {
  // The reminder card runs in its own tiny window and needs none of the app state.
  if (windowRole() === "toast") return <ToastPage />;
  return (
    <AppProvider>
      <Shell />
    </AppProvider>
  );
}
