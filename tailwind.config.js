/** @type {import('tailwindcss').Config} */

// Colours are HSL channels stored in CSS variables so light and dark themes
// swap without recompiling, and `bg-primary/20` style opacity still works.
const hsl = (variable) => `hsl(var(${variable}) / <alpha-value>)`;

export default {
  darkMode: ["class"],
  content: ["./index.html", "./src/**/*.{ts,tsx}"],
  theme: {
    extend: {
      colors: {
        border: hsl("--border"),
        input: hsl("--input"),
        ring: hsl("--ring"),
        background: hsl("--background"),
        foreground: hsl("--foreground"),
        primary: { DEFAULT: hsl("--primary"), foreground: hsl("--primary-foreground") },
        secondary: { DEFAULT: hsl("--secondary"), foreground: hsl("--secondary-foreground") },
        destructive: { DEFAULT: hsl("--destructive"), foreground: hsl("--destructive-foreground") },
        muted: { DEFAULT: hsl("--muted"), foreground: hsl("--muted-foreground") },
        accent: { DEFAULT: hsl("--accent"), foreground: hsl("--accent-foreground") },
        popover: { DEFAULT: hsl("--popover"), foreground: hsl("--popover-foreground") },
        card: { DEFAULT: hsl("--card"), foreground: hsl("--card-foreground") },
        // Amber: reserved for revoked content, the one thing worth noticing.
        recall: { DEFAULT: hsl("--recall"), foreground: hsl("--recall-foreground") },
        success: { DEFAULT: hsl("--success"), foreground: "hsl(0 0% 100%)" },
        info: { DEFAULT: hsl("--info"), foreground: "hsl(0 0% 100%)" },
        warning: { DEFAULT: hsl("--warning"), foreground: "hsl(0 0% 100%)" },
      },
      borderRadius: {
        lg: "var(--radius)",
        md: "calc(var(--radius) - 2px)",
        sm: "calc(var(--radius) - 4px)",
      },
      fontFamily: {
        sans: [
          "Noto Sans",
          '"Noto Sans SC"',
          '"Microsoft YaHei UI"',
          '"Microsoft YaHei"',
          '"PingFang SC"',
          "system-ui",
          "-apple-system",
          '"Segoe UI"',
          "sans-serif",
        ],
        mono: ['"Cascadia Mono"', '"JetBrains Mono"', "Consolas", '"SFMono-Regular"', "monospace"],
      },
      fontSize: {
        heading: ["20px", { lineHeight: "28px", letterSpacing: "-0.01em", fontWeight: "600" }],
        subheading: ["15px", { lineHeight: "22px", fontWeight: "500" }],
        body: ["14px", { lineHeight: "22px" }],
      },
      keyframes: {
        "recall-in": {
          from: { opacity: "0", transform: "translateY(8px) scale(0.985)" },
          to: { opacity: "1", transform: "translateY(0) scale(1)" },
        },
        "toast-in": {
          from: { opacity: "0", transform: "translateY(14px)" },
          to: { opacity: "1", transform: "translateY(0)" },
        },
        "pulse-soft": {
          "0%, 100%": { opacity: "1" },
          "50%": { opacity: "0.45" },
        },
      },
      animation: {
        "recall-in": "recall-in 320ms cubic-bezier(0.22, 1, 0.36, 1) both",
        "toast-in": "toast-in 260ms cubic-bezier(0.22, 1, 0.36, 1) both",
        "pulse-soft": "pulse-soft 2.2s ease-in-out infinite",
      },
    },
  },
  plugins: [require("tailwindcss-animate")],
};
