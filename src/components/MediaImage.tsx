import { useEffect, useMemo, useState } from "react";
import { X } from "lucide-react";
import { getBackend } from "../lib/bridge";

/**
 * A preserved image: thumbnail in the card, full-size view on click.
 * The backend only serves files from its own media directory.
 */
export function MediaImage({ path, alt }: { path: string; alt: string }) {
  const backend = useMemo(() => getBackend(), []);
  const [url, setUrl] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const [zoomed, setZoomed] = useState(false);

  useEffect(() => {
    let active = true;
    setUrl(null);
    setFailed(false);
    backend
      .mediaData(path)
      .then((data) => {
        if (active && data) setUrl(data);
        else if (active) setFailed(true);
      })
      .catch(() => active && setFailed(true));
    return () => {
      active = false;
    };
  }, [backend, path]);

  if (failed) {
    return <p className="mt-2 text-xs text-muted-foreground">原图副本已丢失，只剩文件名。</p>;
  }
  if (!url) {
    return <div className="mt-2 h-24 w-40 animate-pulse border border-border bg-muted" aria-label="图片加载中" />;
  }

  return (
    <>
      <button
        type="button"
        onClick={() => setZoomed(true)}
        title="点击查看原图"
        className="mt-2 block cursor-pointer border border-border bg-muted p-1 transition-colors hover:border-recall focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <img src={url} alt={alt} className="max-h-40 max-w-full object-contain" />
        <span className="mt-1 block text-left text-[10px] font-semibold uppercase tracking-[0.1em] text-muted-foreground">
          图片已保全 · 点击查看原图
        </span>
      </button>

      {zoomed && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/90 p-8"
          role="dialog"
          aria-modal="true"
          aria-label={alt}
          onClick={() => setZoomed(false)}
          onKeyDown={(event) => event.key === "Escape" && setZoomed(false)}
        >
          <img src={url} alt={alt} className="max-h-full max-w-full object-contain" />
          <button
            type="button"
            aria-label="关闭原图"
            onClick={() => setZoomed(false)}
            className="absolute right-5 top-5 flex h-9 w-9 cursor-pointer items-center justify-center border border-white/40 text-white hover:bg-white/15"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      )}
    </>
  );
}
