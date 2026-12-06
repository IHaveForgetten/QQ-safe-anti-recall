import { Switch } from "./ui/switch";
import { useApp } from "../app/AppContext";
import { DEFAULT_SETTINGS, type RecordTypes } from "../lib/api";

export const TYPE_OPTIONS: { key: keyof RecordTypes; title: string; description: string }[] = [
  { key: "text", title: "文字消息", description: "纯文本与回复内容。" },
  { key: "image", title: "图片", description: "图片消息，并保全原图字节。" },
  { key: "video", title: "视频", description: "视频消息，并保全缓存文件。" },
  { key: "pptx", title: "PPTX / 演示文稿", description: ".ppt、.pptx、.pptm、.pps、.pot 等。" },
  { key: "markdown", title: "Markdown", description: ".md、.markdown、.mdown、.mkd。" },
  { key: "otherFile", title: "其他文件", description: "除演示文稿与 Markdown 以外的附件。" },
  { key: "sticker", title: "表情", description: "商城表情与贴图。" },
  { key: "voice", title: "语音", description: "语音消息。" },
  { key: "other", title: "其他内容", description: "无法归类的内容以及仅有撤回提示的记录。" },
];

/**
 * Which message kinds are archived at all. Every switch that is off means less
 * to read, copy and write on every check, so the fewer kinds are recorded, the
 * shorter a check takes. Shared by the settings page and the wizard.
 */
export function RecordTypesPicker() {
  const { settings, updateSettings } = useApp();
  const types = settings.recordTypes ?? DEFAULT_SETTINGS.recordTypes;
  const enabled = TYPE_OPTIONS.filter((option) => types[option.key]).length;

  const set = (key: keyof RecordTypes, value: boolean) => {
    updateSettings({ recordTypes: { ...types, [key]: value } }).catch((error) => console.error("保存设置失败", error));
  };

  return (
    <div className="divide-y divide-border/70">
      {TYPE_OPTIONS.map((option) => (
        <div key={option.key} className="flex items-center justify-between gap-6 py-3 first:pt-0 last:pb-0">
          <div className="min-w-0">
            <div className="text-sm font-medium">{option.title}</div>
            <div className="mt-0.5 text-xs leading-5 text-muted-foreground">{option.description}</div>
          </div>
          <Switch checked={types[option.key]} onCheckedChange={(v) => set(option.key, v)} aria-label={`记录${option.title}`} />
        </div>
      ))}
      <p className="pt-3 text-xs leading-5 text-muted-foreground">
        已开启 {enabled} / {TYPE_OPTIONS.length} 类。记录得越少，每次检查要读取和保全的内容越少，耗时越短；关掉的类型不会归档、不会保全附件，也不会在撤回时生成记录。
      </p>
    </div>
  );
}
