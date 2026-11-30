import { useEffect, useState } from "react";
import { Search, X } from "lucide-react";
import { AppProvider, useApp } from "./app/AppContext";
import { StatusBar } from "./components/StatusBar";
import { TopNav, type Page } from "./components/TopNav";
import { Input } from "./components/ui/input";
import { DiagnosticsPage } from "./pages/Diagnostics";
import { SettingsPage } from "./pages/Settings";
import { TimelinePage } from "./pages/Timeline";
import { ToastPage } from "./pages/Toast";
import { WizardPage } from "./pages/Wizard";
import { windowRole } from "./lib/utils";

function Shell() {
  const [page, setPage] = useState<Page>("timeline");
  const [search, setSearch] = useState("");
  const { phase } = useApp();

  // A clicked reminder asks the main window to show the timeline.
  useEffect(() => {
    const onNavigate = (event: Event) => setPage((event as CustomEvent<Page>).detail);
    window.addEventListener("qqplus:navigate", onNavigate);
    return () => window.removeEventListener("qqplus:navigate", onNavigate);
  }, []);

  if (phase === "wizard") return <WizardPage />;

  return (
    <div className="app-backdrop h-screen overflow-hidden">
      <TopNav page={page} onNavigate={setPage}>
        {page === "timeline" && (
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="搜索原文、会话或发送者"
              aria-label="搜索撤回记录"
              className="h-8 w-60 rounded-full border-border/80 bg-muted/60 pl-8 pr-8 text-sm shadow-none placeholder:text-muted-foreground/80 focus-visible:bg-card"
            />
            {search && (
              <button
                type="button"
                onClick={() => setSearch("")}
                aria-label="清空搜索"
                className="absolute right-2 top-1/2 flex h-5 w-5 -translate-y-1/2 cursor-pointer items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
        )}
      </TopNav>

      <main className="h-full overflow-y-auto pt-14 pb-8">
        {page === "timeline" && <TimelinePage query={search.trim()} />}
        {page === "settings" && <SettingsPage />}
        {page === "diagnostics" && <DiagnosticsPage />}
      </main>

      <StatusBar />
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
